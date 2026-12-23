use super::*;

const SHORTEST_INTERVAL: Duration = Duration::from_millis(250);
const SHORTEST_DELAY: Duration = Duration::from_millis(50);
const LONGEST_WAIT: Duration = Duration::from_millis(i32::MAX as u64);
const MAX_TIMERS: usize = 32;
/// Not too few, because a busy PC can make a good timer slow for a while.
const MAX_TIMEOUTS: u8 = 10;
/// Where a plugin's context keeps the functions of its timers, by timer id.
const CALLBACKS: &str = "__sunrise_timers";

struct Timer {
    id: u32,
    due: Instant,
    every: Option<Duration>,
    /// How many times in a row its function took too long.
    timeouts: u8,
    is_failing: bool,
}

/// Tells whoever runs the timers when the next one is due.
#[derive(Default)]
pub(super) struct TimerAlarm(RwLock<Option<Arc<dyn Fn(Instant) + Send + Sync>>>);

impl TimerAlarm {
    pub(super) fn ring_at(&self, due: Instant) {
        let alarm = self.0.read().clone();
        if let Some(alarm) = alarm {
            alarm(due);
        }
    }
}

/// The timers of one plugin.
pub(super) struct PluginTimers {
    timers: Mutex<Vec<Timer>>,
    alarm: Arc<TimerAlarm>,
}

impl PluginTimers {
    pub(super) fn new(alarm: Arc<TimerAlarm>) -> Self {
        Self {
            timers: Mutex::new(Vec::new()),
            alarm,
        }
    }

    fn start(&self, id: u32, ms: f64, repeats: bool) -> Result<(), RuntimeError> {
        let shortest = if repeats { SHORTEST_INTERVAL } else { SHORTEST_DELAY };
        let wait = Duration::from_millis(ms as u64).clamp(shortest, LONGEST_WAIT);
        let due = Instant::now() + wait;
        {
            let mut timers = self.timers.lock();
            if timers.len() >= MAX_TIMERS {
                return Err(RuntimeError::InvalidArgument(format!(
                    "a plugin can have {MAX_TIMERS} timers at a time"
                )));
            }
            timers.push(Timer {
                id,
                due,
                every: repeats.then_some(wait),
                timeouts: 0,
                is_failing: false,
            });
        }
        self.alarm.ring_at(due);
        Ok(())
    }

    fn clear(&self, id: u32) {
        self.timers.lock().retain(|timer| timer.id != id);
    }

    pub(super) fn clear_all(&self) {
        self.timers.lock().clear();
    }

    fn next_due(&self) -> Option<Instant> {
        self.timers.lock().iter().map(|timer| timer.due).min()
    }

    /// Whether the timer still exists, and if so, whether it repeats. One that does not is over
    /// with this turn.
    fn take_turn(&self, id: u32) -> Option<bool> {
        let mut timers = self.timers.lock();
        let at = timers.iter().position(|timer| timer.id == id)?;
        let repeats = timers[at].every.is_some();
        if !repeats {
            timers.remove(at);
        }
        Some(repeats)
    }

    /// Plans the next turn, without the ones that were missed. Returns what went wrong, but only
    /// once if it goes wrong every time.
    fn finish_turn(&self, id: u32, outcome: Result<(), RuntimeError>, now: Instant) -> Option<String> {
        let timed_out = matches!(outcome, Err(RuntimeError::Timeout { .. }));
        let problem = outcome.err().map(|err| err.to_string());
        let mut timers = self.timers.lock();
        let Some(at) = timers.iter().position(|timer| timer.id == id) else {
            return problem;
        };
        let timer = &mut timers[at];
        let was_failing = std::mem::replace(&mut timer.is_failing, problem.is_some());
        timer.timeouts = if timed_out { timer.timeouts + 1 } else { 0 };
        if timer.timeouts >= MAX_TIMEOUTS {
            timers.remove(at);
            return Some(format!("a timer took too long {MAX_TIMEOUTS} times in a row and was stopped"));
        }
        let every = timer.every.unwrap_or(SHORTEST_DELAY);
        let missed = now.saturating_duration_since(timer.due).as_nanos() / every.as_nanos();
        timer.due += every * (missed.min(u128::from(u32::MAX - 1)) as u32 + 1);
        problem.filter(|_| !was_failing)
    }
}

impl JsPluginRef {
    fn run_timer(&self, timers: &PluginTimers, id: u32) -> Result<(), RuntimeError> {
        let Some(_running) = RunningContext::enter(&self.context) else {
            return Ok(());
        };
        self.context.with(|ctx| {
            let _deadline = self.watchdog.arm(self.timeout_ms);
            // Only now nothing else can stop the plugin or this timer.
            let Some(repeats) = timers.take_turn(id) else {
                return Ok(());
            };
            let call = || -> rquickjs::Result<()> {
                let callbacks: Object = ctx.globals().get(CALLBACKS)?;
                let run: Function = callbacks.get(id.to_string())?;
                if !repeats {
                    callbacks.remove(id.to_string())?;
                }
                run.call::<_, Value>(())?;
                Ok(())
            };
            let outcome = call()
                .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms));
            super::promises::run_jobs(&ctx, &self.watchdog);
            outcome
        })
    }
}

impl JsHost {
    /// `alarm` gets the time when the next timer is due. It may be called from any thread.
    pub fn set_timer_alarm(&self, alarm: impl Fn(Instant) + Send + Sync + 'static) {
        *self.timer_alarm.0.write() = Some(Arc::new(alarm));
        self.ring_timer_alarm();
    }

    pub fn ring_timer_alarm(&self) {
        if let Some(due) = self.next_timer_at() {
            self.timer_alarm.ring_at(due);
        }
    }

    pub fn next_timer_at(&self) -> Option<Instant> {
        let plugins = self.plugins.lock();
        plugins
            .values()
            .filter_map(|plugin| plugin.host_state.timers.next_due())
            .min()
    }

    /// Plugin and id of each timer that is due at `now`.
    pub fn due_timers(&self, now: Instant) -> Vec<(String, u32)> {
        let mut due = Vec::new();
        for (plugin_id, plugin) in self.plugins.lock().iter() {
            for timer in plugin.host_state.timers.timers.lock().iter() {
                if timer.due <= now {
                    due.push((timer.due, plugin_id.clone(), timer.id));
                }
            }
        }
        due.sort();
        due.into_iter().map(|(_, plugin_id, id)| (plugin_id, id)).collect()
    }

    pub fn run_timer(&self, plugin_id: &str, timer_id: u32) {
        let plugin = {
            let plugins = self.plugins.lock();
            plugins
                .get(plugin_id)
                .map(|plugin| (plugin.as_ref_handle(), plugin.host_state.clone()))
        };
        let Some((handle, state)) = plugin else {
            return;
        };
        let outcome = handle.run_timer(&state.timers, timer_id);
        if let Some(problem) = state.timers.finish_turn(timer_id, outcome, Instant::now()) {
            self.bridge.log_plugin(plugin_id, "error", &problem);
            if let Some(plugin) = self.plugins.lock().get_mut(plugin_id) {
                plugin.last_error = Some(problem);
            }
        }
    }
}

pub(super) fn build<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    build_object(ctx, state).map_err(|e| RuntimeError::QuickJs(e.to_string()))
}

fn build_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> rquickjs::Result<Object<'js>> {
    ctx.globals().set(CALLBACKS, Object::new(ctx.clone())?)?;
    let timers = Object::new(ctx.clone())?;
    for (name, repeats) in [("every", true), ("after", false)] {
        let st = state.clone();
        let start = Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, ms: f64, run: Function<'js>| -> rquickjs::Result<u32> {
                let id = st.alloc_listener_id();
                let callbacks: Object = ctx.globals().get(CALLBACKS)?;
                st.timers
                    .start(id, ms, repeats)
                    .map_err(|e| throw_js(&ctx, e))?;
                callbacks.set(id.to_string(), run)?;
                Ok(id)
            },
        )?;
        timers.set(name, start)?;
    }
    let clear = Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32| -> rquickjs::Result<()> {
        state.timers.clear(id);
        let callbacks: Object = ctx.globals().get(CALLBACKS)?;
        callbacks.remove(id.to_string())
    })?;
    timers.set("clear", clear)?;
    Ok(timers)
}
