//! Shows plugins the user's messages before Discord sends them.

use super::*;

const LISTENERS: &str = "__sunrise_send_listeners";
const OUT_OF_REACH: &str = "Sunrise cannot change messages in this version of Discord yet";
/// A listener answers with the new text, `false` to stop the message, or anything else to leave
/// it as it is. It can also promise to do so.
const SCRIPT: &str = r#"
globalThis.__sunrise_send_listeners = Object.create(null);
globalThis.__sunrise_check_message = function(listener, message, question) {
    var answer = __sunrise_host.messages.answerSend;
    new Promise(function(resolve) {
        resolve(__sunrise_send_listeners[listener](message));
    }).then(function(content) {
        if (typeof content === "string") answer(question, "change", content);
        else answer(question, content === false ? "stop" : "keep", "");
    }, function(err) {
        answer(question, "fail", String(err && err.message || err));
    });
};
"#;

/// What a plugin wants to happen to a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageVerdict {
    Keep,
    Change(String),
    Stop,
    Fail(String),
    /// The plugin was turned off before it answered.
    Gone,
}

pub type OnVerdict = Box<dyn FnOnce(MessageVerdict) + Send>;

/// Always gets one answer, even if the plugin never gives one.
struct Question(Option<OnVerdict>);

impl Question {
    fn answer(mut self, verdict: MessageVerdict) {
        if let Some(on_verdict) = self.0.take() {
            on_verdict(verdict);
        }
    }
}

impl Drop for Question {
    fn drop(&mut self) {
        if let Some(on_verdict) = self.0.take() {
            on_verdict(MessageVerdict::Gone);
        }
    }
}

/// What one plugin has to do with messages.
#[derive(Default)]
pub(super) struct MessageListeners {
    ids: Mutex<Vec<u32>>,
    questions: Mutex<FxHashMap<u32, Question>>,
    /// Set if messages leave without coming through here.
    are_out_of_reach: Arc<AtomicBool>,
}

impl MessageListeners {
    pub(super) fn new(are_out_of_reach: Arc<AtomicBool>) -> Self {
        Self {
            are_out_of_reach,
            ..Self::default()
        }
    }
    /// A question that was answered already, or that nobody asked, is ignored.
    fn answer(&self, question: u32, verdict: MessageVerdict) {
        let question = self.questions.lock().remove(&question);
        if let Some(question) = question {
            question.answer(verdict);
        }
    }

    pub(super) fn clear(&self) {
        self.ids.lock().clear();
        let questions = std::mem::take(&mut *self.questions.lock());
        drop(questions);
    }
}

impl JsPluginRef {
    fn check_message(&self, listener: u32, message: &str, question: u32) -> Result<(), RuntimeError> {
        let Some(_running) = RunningContext::enter(&self.context) else {
            return Err(RuntimeError::InvalidArgument("the plugin is busy".to_owned()));
        };
        self.context.with(|ctx| {
            let _deadline = self.watchdog.arm(self.timeout_ms);
            let check = ctx.globals().get::<_, Function>("__sunrise_check_message");
            let outcome = check
                .and_then(|check| check.call::<_, ()>((listener, message, question)))
                .map_err(|e| map_qjs_error(ctx.clone(), e, &self.watchdog, 0, self.timeout_ms));
            promises::run_jobs(&ctx, &self.watchdog);
            match self.watchdog.is_tripped() {
                true => Err(RuntimeError::Timeout {
                    timeout_ms: self.timeout_ms,
                }),
                false => outcome,
            }
        })
    }
}

impl JsHost {
    /// Say so if Discord was not built as expected. A plugin that wants to change messages is told
    /// then, instead of never being asked.
    pub fn set_messages_in_reach(&self, are_in_reach: bool) {
        self.messages_out_of_reach.store(!are_in_reach, Ordering::Release);
    }

    /// Quick enough to ask for every message.
    pub fn wants_messages(&self) -> bool {
        let plugins = self.plugins.lock();
        plugins.values().any(|plugin| !plugin.host_state.outgoing.ids.lock().is_empty())
    }

    /// Plugin and id of each listener, in the order they get a message.
    pub fn message_listeners(&self) -> Vec<(String, u32)> {
        let plugins = self.plugins.lock();
        let mut listeners: Vec<_> = plugins
            .iter()
            .flat_map(|(plugin_id, plugin)| {
                let ids = plugin.host_state.outgoing.ids.lock().clone();
                ids.into_iter().map(move |id| (plugin_id.clone(), id))
            })
            .collect();
        listeners.sort();
        listeners
    }

    /// `on_verdict` is called exactly once, from any thread, maybe before this returns.
    pub fn check_message(
        &self,
        plugin_id: &str,
        listener: u32,
        message_json: &str,
        on_verdict: OnVerdict,
    ) {
        let question = Question(Some(on_verdict));
        let plugin = {
            let plugins = self.plugins.lock();
            plugins
                .get(plugin_id)
                .map(|plugin| (plugin.as_ref_handle(), plugin.host_state.clone()))
        };
        let Some((handle, state)) = plugin else {
            return;
        };
        let id = state.alloc_listener_id();
        state.outgoing.questions.lock().insert(id, question);
        if let Err(err) = handle.check_message(listener, message_json, id) {
            state.outgoing.answer(id, MessageVerdict::Fail(err.to_string()));
        }
    }
}

pub(super) fn add_to<'js>(
    ctx: &Ctx<'js>,
    messages: &Object<'js>,
    state: Arc<PluginHostState>,
) -> Result<(), RuntimeError> {
    add_functions(ctx, messages, state).map_err(|e| RuntimeError::QuickJs(e.to_string()))
}

fn add_functions<'js>(
    ctx: &Ctx<'js>,
    messages: &Object<'js>,
    state: Arc<PluginHostState>,
) -> rquickjs::Result<()> {
    ctx.eval::<(), _>(SCRIPT)?;
    let st = state.clone();
    let on_send = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, listener: Function<'js>| -> rquickjs::Result<u32> {
            st.broker
                .require(PluginPermission::MESSAGE_SEND, "messages.onSend")
                .map_err(|e| throw_js(&ctx, e))?;
            if st.outgoing.are_out_of_reach.load(Ordering::Acquire) {
                return Err(Exception::throw_message(&ctx, OUT_OF_REACH));
            }
            let id = st.alloc_listener_id();
            let listeners: Object = ctx.globals().get(LISTENERS)?;
            listeners.set(id.to_string(), listener)?;
            st.outgoing.ids.lock().push(id);
            Ok(id)
        },
    )?;
    messages.set("onSend", on_send)?;
    let st = state.clone();
    let off_send = Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32| -> rquickjs::Result<()> {
        st.outgoing.ids.lock().retain(|listener| *listener != id);
        let listeners: Object = ctx.globals().get(LISTENERS)?;
        listeners.remove(id.to_string())
    })?;
    messages.set("offSend", off_send)?;
    let answer = Function::new(ctx.clone(), move |question: u32, kind: String, text: String| {
        let verdict = match kind.as_str() {
            "keep" => MessageVerdict::Keep,
            "change" => MessageVerdict::Change(text),
            "stop" => MessageVerdict::Stop,
            _ => MessageVerdict::Fail(text),
        };
        state.outgoing.answer(question, verdict);
    })?;
    messages.set("answerSend", answer)
}
