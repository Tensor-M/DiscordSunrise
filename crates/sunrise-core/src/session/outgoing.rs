//! Asks the plugins about a message before Discord sends it, one after the other.
//!
//! The message stays in the message box all the time. It leaves it once, when every plugin has
//! answered. If anything goes wrong it stays there, and the user is told why.

use super::*;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_runtime::MessageVerdict;

/// A little longer than one web request may take, and shorter than the time after which pressing
/// Enter starts over.
const TIME_LIMIT: Duration = Duration::from_secs(12);

struct Run {
    message: TypedCommand,
    content: String,
    listeners: VecDeque<(String, u32)>,
    /// Who was asked last.
    asked: String,
    /// How many were asked. Answers to an earlier question no longer count.
    turn: usize,
}

#[derive(Default)]
pub(super) struct OutgoingMessages {
    runs: Mutex<BTreeMap<u64, Run>>,
    session: OnceLock<Weak<SunriseCoreSession>>,
    asked_count: AtomicU64,
}

impl OutgoingMessages {
    pub(super) fn set_session(&self, session: Weak<SunriseCoreSession>) {
        let _ = self.session.set(session);
    }
}

/// What the notice says about a message that did not leave.
fn unsent(message: &TypedCommand, why: &str) -> String {
    let why = why.trim_end_matches('.');
    match message.edited {
        Some(_) => format!("{why}. Your edit was not saved and is still open."),
        None => format!("{why}. Your message was not sent and is still in the message box."),
    }
}

impl SunriseCoreSession {
    /// The plugins that see messages before they are sent, and how often one was asked.
    pub fn message_listeners(&self) -> (Vec<String>, u64) {
        let listeners = self.runtime.js_host().message_listeners();
        let plugin_ids = listeners.into_iter().map(|(plugin_id, _)| plugin_id).collect();
        (plugin_ids, self.outgoing.asked_count.load(Ordering::Relaxed))
    }

    pub(crate) fn check_message(&self, message: &TypedCommand) {
        let is_unchanged_edit = message.edited.is_some_and(|id| {
            let known = self.bridge.shadow_store().get_message(id);
            known.is_some_and(|known| known.content == message.text)
        });
        let listeners = match is_unchanged_edit {
            true => VecDeque::new(),
            false => self.runtime.js_host().message_listeners().into(),
        };
        let run = message.run();
        if let (true, Some((plugin_id, _))) = (message.is_correction, listeners.front()) {
            let name = self.plugin_name(plugin_id);
            let why = format!("{name} cannot change corrections like s/old/new, so edit the message");
            finish_command(message, AfterCommand::Keep, || {});
            return self.show_unsent(plugin_id, unsent(message, &why));
        }
        self.outgoing.runs.lock().insert(
            run,
            Run {
                content: message.text.clone(),
                message: message.clone(),
                listeners,
                asked: String::new(),
                turn: 0,
            },
        );
        if let Some(session) = self.outgoing.session.get().cloned() {
            self.tokio_rt.spawn(async move {
                tokio::time::sleep(TIME_LIMIT).await;
                if let Some(session) = session.upgrade() {
                    session.queue_ui_job(UiJob::MessageTimeout(run));
                }
            });
        }
        self.ask_next(run);
    }

    fn ask_next(&self, run: u64) {
        let next = {
            let mut runs = self.outgoing.runs.lock();
            let Some(state) = runs.get_mut(&run) else {
                return;
            };
            state.listeners.pop_front().map(|(plugin_id, listener)| {
                state.asked = plugin_id.clone();
                state.turn += 1;
                let message = serde_json::json!({
                    "content": state.content,
                    "channelId": state.message.channel_id.to_string(),
                    "guildId": self.guild_of(state.message.channel_id).map(|id| id.to_string()),
                    "editedId": state.message.edited.map(|id| id.to_string()),
                });
                (plugin_id, listener, state.turn, message.to_string())
            })
        };
        let Some((plugin_id, listener, turn, message)) = next else {
            return self.release_message(run);
        };
        self.outgoing.asked_count.fetch_add(1, Ordering::Relaxed);
        let session = self.outgoing.session.get().cloned().unwrap_or_default();
        let on_verdict = move |verdict| {
            if let Some(session) = session.upgrade() {
                session.queue_ui_job(UiJob::MessageVerdict { run, turn, verdict });
            }
        };
        self.runtime
            .js_host()
            .check_message(&plugin_id, listener, &message, Box::new(on_verdict));
    }

    pub(crate) fn take_verdict(&self, run: u64, turn: usize, verdict: &MessageVerdict) {
        let asked = {
            let mut runs = self.outgoing.runs.lock();
            let Some(state) = runs.get_mut(&run).filter(|state| state.turn == turn) else {
                return;
            };
            if let MessageVerdict::Change(content) = verdict {
                state.content = content.clone();
            }
            state.asked.clone()
        };
        let name = self.plugin_name(&asked);
        match verdict {
            MessageVerdict::Change(content) if content.trim().is_empty() => {
                self.keep_message(run, Some(&format!("{name} left nothing of the text")));
            }
            MessageVerdict::Keep | MessageVerdict::Change(_) => self.ask_next(run),
            MessageVerdict::Stop => self.keep_message(run, None),
            MessageVerdict::Fail(why) => self.keep_message(run, Some(&format!("{name}: {why}"))),
            MessageVerdict::Gone => {
                self.keep_message(run, Some(&format!("{name} was turned off")));
            }
        }
    }

    pub(crate) fn end_message_time(&self, run: u64) {
        let asked = self.outgoing.runs.lock().get(&run).map(|state| state.asked.clone());
        if let Some(asked) = asked {
            let why = format!("{} took too long", self.plugin_name(&asked));
            self.keep_message(run, Some(&why));
        }
    }

    /// Without a reason, the plugin itself says why.
    fn keep_message(&self, run: u64, why: Option<&str>) {
        let Some(state) = self.outgoing.runs.lock().remove(&run) else {
            return;
        };
        finish_command(&state.message, AfterCommand::Keep, || {});
        if let Some(why) = why {
            self.show_unsent(&state.asked, unsent(&state.message, why));
        }
    }

    fn release_message(&self, run: u64) {
        let Some(state) = self.outgoing.runs.lock().remove(&run) else {
            return;
        };
        let session = self.outgoing.session.get().cloned().unwrap_or_default();
        let notice = unsent(&state.message, "The text or the chat changed in the meantime");
        finish_command(&state.message, AfterCommand::Send(state.content), move || {
            if let Some(session) = session.upgrade() {
                session.show_unsent(&state.asked, notice);
            }
        });
    }

    fn show_unsent(&self, plugin_id: &str, message: String) {
        self.bridge.show_notice(NoticeRequest {
            plugin_id: plugin_id.to_owned(),
            level: NoticeLevel::Error,
            duration_ms: reading_time_ms(&message),
            message,
        });
    }

    fn guild_of(&self, channel_id: Snowflake) -> Option<Snowflake> {
        self.bridge.shadow_store().get_channel(channel_id)?.guild_id
    }

    fn plugin_name(&self, plugin_id: &str) -> String {
        let manifests = self.loaded_manifests.read();
        let manifest = manifests.iter().find(|manifest| manifest.id == plugin_id);
        manifest.map_or_else(|| plugin_id.to_owned(), |manifest| manifest.name.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sunrise_abi::StorageProvider;

    const CHANNEL: Snowflake = 200;

    /// Without the worker, so that everything has happened when a call returns.
    fn session(dir: &tempfile::TempDir) -> Arc<SunriseCoreSession> {
        SunriseCoreSession::new(SunriseSessionConfig::headless(dir.path())).unwrap()
    }

    fn manifest(id: &str) -> PluginManifest {
        PluginManifest {
            id: id.to_owned(),
            name: id.to_uppercase(),
            version: "1.0.0".to_owned(),
            description: "Sees messages".to_owned(),
            authors: Vec::new(),
            entry: "plugin.js".to_owned(),
            builtin: false,
            is_wasm: false,
            permissions: PluginPermission::MESSAGE_SEND | PluginPermission::STORAGE_KV,
            subscribed_events: Vec::new(),
        }
    }

    fn load(session: &SunriseCoreSession, id: &str, listener: &str) {
        let scopes = ["message:send", "storage:kv"];
        let manifest = manifest(id);
        let source = format!(
            r#"globalThis.__sunrise_register({{ start(ctx) {{
                ctx.messages.onSend((json) => {{
                    const message = JSON.parse(json);
                    ctx.storage.set("saw", message.content);
                    ctx.storage.set("json", json);
                    {listener}
                }});
            }} }});"#
        );
        let broker = PermissionBroker::from_scopes(id, &scopes).unwrap();
        session
            .runtime
            .load_js_plugin_with_broker(manifest.clone(), broker, &source, "plugin.js")
            .unwrap();
        session.loaded_manifests.write().push(manifest);
    }

    fn read(session: &SunriseCoreSession, id: &str, key: &str) -> Option<String> {
        session.bridge.storage().kv_get(id, key).unwrap()
    }

    fn notices(session: &SunriseCoreSession) -> Vec<String> {
        session.bridge.notices().into_iter().map(|notice| notice.message).collect()
    }

    fn check(session: &SunriseCoreSession, text: &str) -> TypedCommand {
        let message = TypedCommand::new(text, CHANNEL);
        session.check_message(&message);
        message
    }

    /// Nobody typed these messages, so Discord cannot be asked to send them, and says so.
    const RELEASED: &str = "The text or the chat changed in the meantime. Your message was not \
                            sent and is still in the message box.";

    #[test]
    fn plugins_change_a_message_one_after_the_other() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(&dir);
        load(&session, "a", "return message.content.toUpperCase();");
        load(&session, "b", "return Promise.resolve().then(() => message.content + '!');");
        load(&session, "c", "return null;");
        load(&session, "d", "return undefined;");
        assert!(session.runtime.js_host().wants_messages());
        check(&session, "hi");
        let saw = ["a", "b", "c", "d"].map(|id| read(&session, id, "saw").unwrap());
        assert_eq!(saw, ["hi", "HI", "HI!", "HI!"]);
        assert_eq!(notices(&session), [RELEASED]);
        assert!(session.outgoing.runs.lock().is_empty());
        let json: serde_json::Value =
            serde_json::from_str(&read(&session, "a", "json").unwrap()).unwrap();
        let expected = serde_json::json!({
            "content": "hi", "channelId": "200", "guildId": null, "editedId": null,
        });
        assert_eq!(json, expected);
    }

    #[test]
    fn a_message_stays_if_a_plugin_stops_it_or_fails() {
        for (listener, why) in [
            ("return false;", None),
            ("throw new Error('No key.');", Some("A: No key")),
            ("return Promise.reject(new Error('no network'));", Some("A: no network")),
            ("return '  ';", Some("A left nothing of the text")),
            ("for (;;) {}", Some("A: ")),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let session = session(&dir);
            load(&session, "a", listener);
            load(&session, "b", "return null;");
            check(&session, "hi");
            assert_eq!(read(&session, "b", "saw"), None, "{listener}");
            let notices = notices(&session);
            assert_eq!(notices.len(), usize::from(why.is_some()), "{listener}: {notices:?}");
            if let Some(why) = why {
                assert!(notices[0].starts_with(why), "{notices:?}");
                let rest = ". Your message was not sent and is still in the message box.";
                assert!(notices[0].ends_with(rest), "{notices:?}");
            }
            assert!(session.outgoing.runs.lock().is_empty());
        }
    }

    const WAITS: &str = "return new Promise((resolve) => { globalThis.answer = resolve; });";

    fn answer_late(session: &SunriseCoreSession, text: &str) {
        let script = format!("globalThis.answer({text:?})");
        session.runtime.js_host().eval_plugin_script("a", &script).unwrap();
        // The next call runs what waited for the answer.
        let _ = session.runtime.js_host().notify_setting_change("a", "x", "1");
    }

    #[test]
    fn a_plugin_that_takes_its_time_is_waited_for_but_not_forever() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(&dir);
        load(&session, "a", WAITS);
        load(&session, "b", "return null;");
        let slow = check(&session, "one");
        assert_eq!(notices(&session), Vec::<String>::new());
        answer_late(&session, "eins");
        assert_eq!(read(&session, "b", "saw").as_deref(), Some("eins"));
        assert_eq!(notices(&session), [RELEASED]);
        session.end_message_time(slow.run());
        assert_eq!(notices(&session).len(), 1, "it was done in time");

        let too_slow = check(&session, "two");
        session.end_message_time(too_slow.run());
        assert!(notices(&session)[1].starts_with("A took too long. Your message was not sent"));
        answer_late(&session, "zwei");
        assert_eq!(read(&session, "b", "saw").as_deref(), Some("eins"), "the answer came too late");
        assert_eq!(notices(&session).len(), 2);
    }

    #[test]
    fn a_message_stays_if_its_plugin_is_turned_off() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(&dir);
        load(&session, "a", WAITS);
        check(&session, "hi");
        session.runtime.unload_plugin("a").unwrap();
        assert!(notices(&session)[0].starts_with("A was turned off. Your message was not sent"));
        assert!(session.outgoing.runs.lock().is_empty());
        assert!(!session.runtime.js_host().wants_messages());

        load(&session, "b", WAITS);
        check(&session, "hi");
        let bridge = session.bridge.clone();
        drop(session);
        assert_eq!(bridge.notices().len(), 1, "nothing happens any more when Discord closes");
    }

    #[test]
    fn a_correction_is_not_a_text_that_plugins_can_change() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(&dir);
        load(&session, "a", "return 'changed';");
        let mut correction = TypedCommand::new("s/old/new", CHANNEL);
        correction.is_correction = true;
        session.check_message(&correction);
        assert_eq!(read(&session, "a", "saw"), None);
        let expected = "A cannot change corrections like s/old/new, so edit the message. Your \
                        message was not sent and is still in the message box.";
        assert_eq!(notices(&session), [expected]);
        assert_eq!(session.message_listeners(), (vec!["a".to_owned()], 0));
        check(&session, "hi");
        assert_eq!(session.message_listeners().1, 1);
    }

    #[test]
    fn a_plugin_is_told_if_messages_are_out_of_reach() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(&dir);
        session.runtime.js_host().set_messages_in_reach(false);
        let source = r#"globalThis.__sunrise_register({ start(ctx) {
            try { ctx.messages.onSend(() => null); }
            catch (err) { ctx.storage.set("why", err.message); }
        } });"#;
        let broker = PermissionBroker::from_scopes("a", &["message:send", "storage:kv"]).unwrap();
        let manifest = manifest("a");
        session.runtime.load_js_plugin_with_broker(manifest, broker, source, "plugin.js").unwrap();
        assert!(!session.runtime.js_host().wants_messages());
        let why = read(&session, "a", "why").unwrap();
        assert_eq!(why, "Sunrise cannot change messages in this version of Discord yet");
    }

    #[test]
    fn an_edit_without_a_change_does_not_go_to_plugins() {
        let dir = tempfile::tempdir().unwrap();
        let session = session(&dir);
        load(&session, "a", "return 'changed';");
        session.process_gateway_event(&GatewayEvent {
            name: "MESSAGE_CREATE".to_owned(),
            domain_id: 0,
            payload_json: serde_json::json!({
                "id": "300", "channel_id": "200", "content": "as it was",
                "author": { "id": "1", "username": "made-up" },
            })
            .to_string(),
            seq: Some(1),
            synthetic: false,
        });
        for (text, saw) in [("as it was", None), ("new", Some("new"))] {
            let mut edit = TypedCommand::new(text, CHANNEL);
            edit.edited = Some(300);
            session.check_message(&edit);
            assert_eq!(read(&session, "a", "saw").as_deref(), saw);
        }
        let last = notices(&session).pop().unwrap();
        assert!(last.ends_with("Your edit was not saved and is still open."), "{last}");
    }
}
