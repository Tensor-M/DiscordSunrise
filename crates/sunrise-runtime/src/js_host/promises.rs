//! Lets plugins wait. What stands after an `await` runs with the call that made it possible, and
//! promises can be answered from other threads.

use super::timers::TimerAlarm;
use super::*;
use rquickjs::Promise;

/// Where a plugin's context keeps how to answer its promises, by id.
const WAITING: &str = "__sunrise_waiting";
const SCRIPT: &str = r#"
globalThis.__sunrise_waiting = Object.create(null);
(function() {
    var rejected = new Map();
    globalThis.__sunrise_track_rejection = function(promise, reason, isHandled) {
        if (isHandled) rejected.delete(promise);
        else rejected.set(promise, reason);
    };
    globalThis.__sunrise_report_rejections = function() {
        rejected.forEach(function(reason) {
            __sunrise_host.log("error", "nobody caught: " + (reason && reason.message || reason));
        });
        rejected.clear();
    };
})();
"#;

type Answer = Result<String, String>;

/// Answers for the promises of one plugin, until whoever runs its timers hands them over.
pub(super) struct PluginPromises {
    answers: Mutex<Vec<(u32, Answer)>>,
    alarm: Arc<TimerAlarm>,
}

impl PluginPromises {
    pub(super) fn new(alarm: Arc<TimerAlarm>) -> Arc<Self> {
        Arc::new(Self {
            answers: Mutex::default(),
            alarm,
        })
    }

    /// A promise that waits for `answer` with the same id.
    pub(super) fn start<'js>(ctx: &Ctx<'js>, id: u32) -> rquickjs::Result<Promise<'js>> {
        let (promise, resolve, reject) = ctx.promise()?;
        let waiting: Object = ctx.globals().get(WAITING)?;
        waiting.set(id.to_string(), vec![resolve, reject])?;
        Ok(promise)
    }

    /// Can be called from any thread, also while the plugin runs.
    pub(super) fn answer(&self, id: u32, answer: Answer) {
        self.answers.lock().push((id, answer));
        self.alarm.ring_at(Instant::now());
    }

    pub(super) fn has_answers(&self) -> bool {
        !self.answers.lock().is_empty()
    }
}

pub(super) fn prepare(ctx: &Ctx<'_>) -> rquickjs::Result<()> {
    ctx.eval(SCRIPT)
}

pub(super) fn track_rejection<'js>(
    ctx: Ctx<'js>,
    promise: Value<'js>,
    reason: Value<'js>,
    is_handled: bool,
) {
    let track = ctx.globals().get::<_, Function>("__sunrise_track_rejection");
    if track.and_then(|track| track.call::<_, ()>((promise, reason, is_handled))).is_err() {
        ctx.catch();
    }
}

/// Runs what waited for something that has happened by now. Call this at the end of every call
/// into a plugin, before its time limit ends.
pub(super) fn run_jobs(ctx: &Ctx<'_>, watchdog: &WatchdogState) {
    while !watchdog.should_interrupt() && ctx.execute_pending_job() {}
    if watchdog.is_tripped() {
        ctx.catch();
        return;
    }
    let report = ctx.globals().get::<_, Function>("__sunrise_report_rejections");
    if report.and_then(|report| report.call::<_, ()>(())).is_err() {
        ctx.catch();
    }
}

impl JsPluginRef {
    fn answer_promise(&self, id: u32, answer: Answer) -> Result<(), RuntimeError> {
        let Some(_running) = RunningContext::enter(&self.context) else {
            return Ok(());
        };
        self.context.with(|ctx| {
            let _deadline = self.watchdog.arm(self.timeout_ms);
            let call = || -> rquickjs::Result<()> {
                let waiting: Object = ctx.globals().get(WAITING)?;
                let settle: Option<Vec<Function>> = waiting.get(id.to_string())?;
                waiting.remove(id.to_string())?;
                let Some([resolve, reject]) = settle.as_deref() else {
                    return Ok(());
                };
                match answer {
                    Ok(value) => resolve.call::<_, ()>((value,)),
                    Err(message) => {
                        reject.call::<_, ()>((Exception::from_message(ctx.clone(), &message)?,))
                    }
                }
            };
            let outcome = call();
            run_jobs(&ctx, &self.watchdog);
            match self.watchdog.is_tripped() {
                true => Err(RuntimeError::Timeout {
                    timeout_ms: self.timeout_ms,
                }),
                false => outcome
                    .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms)),
            }
        })
    }
}

impl JsHost {
    /// Plugins that wait for an answer which is there now.
    pub fn plugins_with_answers(&self) -> Vec<String> {
        let plugins = self.plugins.lock();
        let answered = plugins.iter().filter(|(_, plugin)| plugin.host_state.promises.has_answers());
        answered.map(|(id, _)| id.clone()).collect()
    }

    pub fn answer_promises(&self, plugin_id: &str) {
        let plugin = {
            let plugins = self.plugins.lock();
            plugins
                .get(plugin_id)
                .map(|plugin| (plugin.as_ref_handle(), plugin.host_state.clone()))
        };
        let Some((handle, state)) = plugin else {
            return;
        };
        let answers = std::mem::take(&mut *state.promises.answers.lock());
        for (id, answer) in answers {
            if let Err(err) = handle.answer_promise(id, answer) {
                let problem = err.to_string();
                self.bridge.log_plugin(plugin_id, "error", &problem);
                if let Some(plugin) = self.plugins.lock().get_mut(plugin_id) {
                    plugin.last_error = Some(problem);
                }
            }
        }
    }
}
