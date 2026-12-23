use super::*;

const LISTENERS: &str = "__sunrise_send_listeners";
const OUT_OF_REACH: &str = "Sunrise cannot change messages in this version of Discord yet";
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MessageVerdict {
    Keep,
    Change(String),
    Stop,
    Fail(String),
    Gone,
}

pub type OnVerdict = Box<dyn FnOnce(MessageVerdict) + Send>;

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

#[derive(Default)]
pub(super) struct MessageListeners {
    ids: Mutex<Vec<u32>>,
    questions: Mutex<FxHashMap<u32, Question>>,
    are_out_of_reach: Arc<AtomicBool>,
}

impl MessageListeners {
    pub(super) fn new(are_out_of_reach: Arc<AtomicBool>) -> Self {
        Self {
            are_out_of_reach,
            ..Self::default()
        }
    }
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
    pub fn set_messages_in_reach(&self, are_in_reach: bool) {
        self.messages_out_of_reach.store(!are_in_reach, Ordering::Release);
    }

    pub fn wants_messages(&self) -> bool {
        let plugins = self.plugins.lock();
        plugins.values().any(|plugin| !plugin.host_state.outgoing.ids.lock().is_empty())
    }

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
