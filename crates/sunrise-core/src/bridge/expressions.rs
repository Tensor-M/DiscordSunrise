use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use sunrise_abi::{
    AddExpression, BridgeError, Expression, ExpressionKind, ExpressionMenuItem, ExpressionServer,
    Expressions, HandlerId, Snowflake, UiEvent,
};
use sunrise_data::download;
use sunrise_gpui::expression_menu::{
    hide_expression_menu_item, is_expression_menu_installed, show_expression_menu_item,
};
use sunrise_gpui::expression_upload::{
    NewExpression, UploadError, can_upload_expressions, upload_expression,
};
use sunrise_gpui::interaction::emit_owned_ui_event;
use sunrise_gpui::pictures::{add_icon, add_moving_picture};

use super::SunriseHostBridge;

const CREATE_EXPRESSIONS: u64 = 1 << 43;
const MANAGE_EXPRESSIONS: u64 = 1 << 30;
const MAX_EMOJI_BYTES: usize = 256 * 1024;
const MAX_STICKER_BYTES: usize = 512 * 1024;
const MAX_ICON_BYTES: usize = 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15);
const ICON_THREADS: usize = 6;
const ICONS_PER_ANSWER: usize = 8;
const KEPT_FILES: usize = 4;
const STICKER_TAG: &str = "smile";

struct LoadedFile {
    expression: Expression,
    mime: &'static str,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct IconCache {
    loaded: HashMap<(Snowflake, String), Option<String>>,
    in_flight: HashSet<(Snowflake, String)>,
    pending_delta: HashMap<String, String>,
    completed_since_flush: usize,
    listeners: Vec<(String, HandlerId)>,
}

#[derive(Default)]
pub(super) struct ExpressionFiles {
    files: Arc<Mutex<VecDeque<Arc<LoadedFile>>>>,
    icons: Arc<Mutex<IconCache>>,
}

impl ExpressionFiles {
    fn find(&self, expression: Expression) -> Option<Arc<LoadedFile>> {
        let files = self.files.lock();
        files.iter().find(|file| file.expression == expression).cloned()
    }

    fn load_icons_with<F, E>(
        &self,
        candidates: Vec<(Snowflake, String)>,
        plugin_id: &str,
        handler_id: HandlerId,
        fetch: Arc<F>,
        emit: Arc<E>,
    ) -> usize
    where
        F: Fn(Snowflake, &str) -> Option<String> + Send + Sync + 'static,
        E: Fn(&str, HandlerId, Value) + Send + Sync + 'static,
    {
        let missing: VecDeque<(Snowflake, String)> = {
            let mut cache = self.icons.lock();
            let mut missing = VecDeque::new();
            let mut any_in_flight = false;
            for icon in candidates {
                if cache.loaded.contains_key(&icon) {
                    continue;
                }
                if cache.in_flight.contains(&icon) {
                    any_in_flight = true;
                    continue;
                }
                cache.in_flight.insert(icon.clone());
                missing.push_back(icon);
                any_in_flight = true;
            }
            if !any_in_flight {
                return 0;
            }
            let listener = (plugin_id.to_owned(), handler_id);
            if !cache.listeners.contains(&listener) {
                cache.listeners.push(listener);
            }
            missing
        };
        if missing.is_empty() {
            return 0;
        }
        let threads = missing.len().min(ICON_THREADS);
        let left = Arc::new(Mutex::new(missing));
        for _ in 0..threads {
            let (left, icons, fetch, emit) =
                (left.clone(), self.icons.clone(), fetch.clone(), emit.clone());
            std::thread::spawn(move || {
                loop {
                    let Some(icon) = left.lock().pop_front() else {
                        break;
                    };
                    let picture = fetch(icon.0, &icon.1);
                    let batch = {
                        let mut cache = icons.lock();
                        cache.in_flight.remove(&icon);
                        if let Some(path) = picture.as_ref() {
                            cache.pending_delta.insert(icon.0.to_string(), path.clone());
                        }
                        cache.loaded.insert(icon, picture);
                        cache.completed_since_flush += 1;
                        if cache.in_flight.is_empty() {
                            let delta = std::mem::take(&mut cache.pending_delta);
                            cache.completed_since_flush = 0;
                            let listeners = std::mem::take(&mut cache.listeners);
                            Some((listeners, true, delta))
                        } else if cache.completed_since_flush >= ICONS_PER_ANSWER {
                            let delta = std::mem::take(&mut cache.pending_delta);
                            cache.completed_since_flush = 0;
                            let listeners = cache.listeners.clone();
                            Some((listeners, false, delta))
                        } else {
                            None
                        }
                    };
                    if let Some((listeners, done, delta)) = batch {
                        let payload = json!({ "done": done, "icons": delta });
                        for (pid, hid) in listeners {
                            emit(&pid, hid, payload.clone());
                        }
                    }
                }
            });
        }
        threads
    }
}

fn unavailable() -> BridgeError {
    BridgeError::Unavailable("this version of Discord cannot copy emojis and stickers".to_owned())
}

fn answer(plugin_id: &str, handler_id: HandlerId, json: &Value) {
    let event = UiEvent::Input(json.to_string());
    emit_owned_ui_event(Some(plugin_id), handler_id, None, None, event);
}

impl Expressions for SunriseHostBridge {
    fn show_expression_menu_item(&self, item: ExpressionMenuItem) -> Result<(), BridgeError> {
        if !is_expression_menu_installed() || !can_upload_expressions() {
            tracing::warn!(plugin = %item.plugin_id, "cannot copy emojis in this version of Discord");
        }
        show_expression_menu_item(item);
        Ok(())
    }

    fn hide_expression_menu_item(&self, plugin_id: &str) {
        hide_expression_menu_item(plugin_id);
    }

    fn expression_servers(&self) -> Vec<ExpressionServer> {
        let store = self.shadow_store();
        let allowed = store.allowed_server_summaries(CREATE_EXPRESSIONS | MANAGE_EXPRESSIONS);
        let icons = self.expressions.icons.lock();
        let mut servers: Vec<ExpressionServer> = allowed
            .into_iter()
            .map(|server| {
                let icon = server
                    .icon
                    .and_then(|hash| icons.loaded.get(&(server.id, hash)).cloned().flatten());
                ExpressionServer {
                    id: server.id,
                    name: server.name,
                    icon,
                }
            })
            .collect();
        drop(icons);
        servers.sort_by_cached_key(|server| (server.name.to_lowercase(), server.id));
        servers
    }

    fn load_server_icons(&self, plugin_id: &str, handler_id: HandlerId) {
        let candidates: Vec<(Snowflake, String)> = self
            .shadow_store()
            .allowed_server_summaries(CREATE_EXPRESSIONS | MANAGE_EXPRESSIONS)
            .into_iter()
            .filter_map(|server| Some((server.id, server.icon?)))
            .collect();
        self.expressions.load_icons_with(
            candidates,
            plugin_id,
            handler_id,
            Arc::new(|server, hash| {
                let url = icon_url(server, hash);
                download(&url, MAX_ICON_BYTES, DOWNLOAD_TIMEOUT)
                    .ok()
                    .and_then(|file| add_icon(&file))
            }),
            Arc::new(|pid, hid, payload| answer(pid, hid, &payload)),
        );
    }

    fn load_expression(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        expression: Expression,
    ) -> Result<(), BridgeError> {
        let store = self.shadow_store().clone();
        let files = self.expressions.files.clone();
        let plugin_id = plugin_id.to_owned();
        std::thread::spawn(move || {
            let name = store.expression_name(expression.id);
            let file = file_urls(expression).into_iter().find_map(|url| {
                let bytes = download(&url, max_bytes(expression.kind), DOWNLOAD_TIMEOUT)
                    .inspect_err(|err| tracing::warn!(error = %err, "could not load a picture"))
                    .ok()?;
                let mime = mime_of(&bytes)?;
                Some(LoadedFile { expression, mime, bytes })
            });
            let Some(file) = file else {
                return answer(&plugin_id, handler_id, &json!({ "name": name, "picture": null }));
            };
            let picture = add_moving_picture(&file.bytes);
            {
                let mut files = files.lock();
                files.retain(|other| other.expression != expression);
                files.push_front(Arc::new(file));
                files.truncate(KEPT_FILES);
            }
            answer(&plugin_id, handler_id, &json!({ "name": name, "picture": picture }));
        });
        Ok(())
    }

    fn add_expression(&self, request: AddExpression) -> Result<(), BridgeError> {
        if !self.expression_servers().iter().any(|server| server.id == request.server) {
            return Err(BridgeError::PermissionDenied(
                "you cannot add emojis and stickers to this server".to_owned(),
            ));
        }
        let file = self
            .expressions
            .find(request.expression)
            .ok_or_else(|| BridgeError::NotFound("load the picture first".to_owned()))?;
        let new = new_expression(&file, &request.name);
        let AddExpression { plugin_id, handler_id, server, .. } = request;
        let is_sent = upload_expression(server, new, move |result| {
            answer(&plugin_id, handler_id, &result_json(result));
        });
        if is_sent { Ok(()) } else { Err(unavailable()) }
    }
}

fn icon_url(server: Snowflake, hash: &str) -> String {
    format!("https://cdn.discordapp.com/icons/{server}/{hash}.png?size=64")
}

fn max_bytes(kind: ExpressionKind) -> usize {
    match kind {
        ExpressionKind::Emoji => MAX_EMOJI_BYTES,
        ExpressionKind::Sticker => MAX_STICKER_BYTES,
    }
}

/// The best one first. Discord cannot turn every animated picture into a GIF.
fn file_urls(expression: Expression) -> [String; 2] {
    let id = expression.id;
    match (expression.kind, expression.is_animated) {
        (ExpressionKind::Emoji, true) => ["gif", "webp?animated=true"]
            .map(|end| format!("https://cdn.discordapp.com/emojis/{id}.{end}")),
        (ExpressionKind::Emoji, false) => {
            ["png", "webp"].map(|end| format!("https://cdn.discordapp.com/emojis/{id}.{end}"))
        }
        (ExpressionKind::Sticker, true) => [
            format!("https://media.discordapp.net/stickers/{id}.gif"),
            format!("https://cdn.discordapp.com/stickers/{id}.png"),
        ],
        (ExpressionKind::Sticker, false) => [
            format!("https://cdn.discordapp.com/stickers/{id}.png"),
            format!("https://media.discordapp.net/stickers/{id}.png"),
        ],
    }
}

fn mime_of(file: &[u8]) -> Option<&'static str> {
    match file {
        [0x89, b'P', b'N', b'G', ..] => Some("image/png"),
        [b'G', b'I', b'F', b'8', ..] => Some("image/gif"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        _ => None,
    }
}

fn new_expression(file: &LoadedFile, name: &str) -> NewExpression {
    let hash = Md5::digest(&file.bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    match file.expression.kind {
        ExpressionKind::Emoji => NewExpression::Emoji {
            name: name.to_owned(),
            image: format!("data:{};base64,{}", file.mime, STANDARD.encode(&file.bytes)),
            hash,
        },
        ExpressionKind::Sticker => NewExpression::Sticker {
            name: name.to_owned(),
            tags: STICKER_TAG.to_owned(),
            description: String::new(),
            file_name: format!("sticker.{}", file.mime.trim_start_matches("image/")),
            mime: file.mime.to_owned(),
            file: file.bytes.clone(),
            hash,
        },
    }
}

fn result_json(result: Result<(), UploadError>) -> Value {
    match result {
        Ok(()) => json!({ "ok": true }),
        Err(UploadError::Discord { code, message }) => {
            json!({ "ok": false, "code": code, "message": message })
        }
        Err(UploadError::TimedOut) => json!({ "ok": false, "message": "Discord did not answer" }),
        Err(UploadError::Unavailable | UploadError::Failed) => json!({ "ok": false }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(kind: ExpressionKind, bytes: &[u8]) -> LoadedFile {
        LoadedFile {
            expression: Expression { kind, id: 7, is_animated: false },
            mime: mime_of(bytes).unwrap(),
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn files_are_sent_with_their_type_and_hash() {
        let gif = b"GIF89a";
        assert_eq!(
            new_expression(&file(ExpressionKind::Emoji, gif), "wave"),
            NewExpression::Emoji {
                name: "wave".to_owned(),
                image: "data:image/gif;base64,R0lGODlh".to_owned(),
                hash: "1ac2109d47dbc72551f71df89d01ed18".to_owned(),
            }
        );
        let sticker = new_expression(&file(ExpressionKind::Sticker, gif), "Wave");
        let NewExpression::Sticker { file_name, mime, file, tags, .. } = sticker else {
            panic!("not a sticker");
        };
        assert_eq!((file_name.as_str(), mime.as_str()), ("sticker.gif", "image/gif"));
        assert_eq!((file.as_slice(), tags.as_str()), (&gif[..], STICKER_TAG));
        assert_eq!(mime_of(b"<html>"), None);
        assert_eq!(mime_of(b"RIFF\0\0\0\0WEBPVP8 "), Some("image/webp"));
    }

    #[test]
    fn animated_pictures_are_loaded_as_such() {
        let urls = |kind, is_animated| file_urls(Expression { kind, id: 7, is_animated });
        assert!(urls(ExpressionKind::Emoji, true)[0].ends_with("/emojis/7.gif"));
        assert!(urls(ExpressionKind::Emoji, false)[0].ends_with("/emojis/7.png"));
        assert!(urls(ExpressionKind::Sticker, true)[0].ends_with("/stickers/7.gif"));
        assert!(urls(ExpressionKind::Sticker, false)[0].ends_with("/stickers/7.png"));
    }

    #[test]
    fn a_plugin_hears_what_discord_said() {
        let message = "Maximum number of emojis reached (50)".to_owned();
        let full = Err(UploadError::Discord { code: Some(30008), message: message.clone() });
        assert_eq!(result_json(Ok(())), json!({ "ok": true }));
        assert_eq!(result_json(full), json!({ "ok": false, "code": 30008, "message": message }));
        assert_eq!(result_json(Err(UploadError::Failed)), json!({ "ok": false }));
    }

    #[test]
    fn load_icons_deduplicates_in_flight_and_streams_delta_batches() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Barrier, Condvar, Mutex as StdMutex};

        let files = ExpressionFiles::default();
        let candidates: Vec<(Snowflake, String)> =
            (1..=10).map(|id| (id, format!("hash_{id}"))).collect();

        let fetch_count = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(Barrier::new(2));
        let gate = Arc::new((StdMutex::new(false), Condvar::new()));
        let done_signal = Arc::new((StdMutex::new(false), Condvar::new()));
        let events: Arc<Mutex<Vec<(String, HandlerId, Value)>>> = Arc::new(Mutex::new(Vec::new()));

        let fetch = {
            let fetch_count = fetch_count.clone();
            let started = started.clone();
            let gate = gate.clone();
            Arc::new(move |server: Snowflake, hash: &str| {
                if fetch_count.fetch_add(1, Ordering::SeqCst) == 0 {
                    started.wait();
                }
                let (lock, cvar) = &*gate;
                let mut released = lock.lock().unwrap();
                while !*released {
                    released = cvar.wait(released).unwrap();
                }
                drop(released);
                Some(format!("sunrise/pictures/{server}-{hash}.png"))
            })
        };

        let emit = {
            let events = events.clone();
            let done_signal = done_signal.clone();
            Arc::new(move |pid: &str, hid: HandlerId, payload: Value| {
                let is_done = payload.get("done").and_then(Value::as_bool) == Some(true);
                events.lock().push((pid.to_owned(), hid, payload));
                if is_done {
                    let (lock, cvar) = &*done_signal;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
            })
        };

        let first_threads = files.load_icons_with(
            candidates.clone(),
            "emoji-cloner",
            1,
            fetch.clone(),
            emit.clone(),
        );
        assert_eq!(first_threads, ICON_THREADS);

        // Wait until at least one worker has started, then reopen while all icons are in-flight.
        started.wait();
        let second_threads = files.load_icons_with(
            candidates.clone(),
            "emoji-cloner",
            2,
            fetch.clone(),
            emit.clone(),
        );
        assert_eq!(second_threads, 0, "reopen while in-flight must spawn zero duplicate threads");

        // Release all workers.
        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        // Wait until done event is emitted.
        {
            let (lock, cvar) = &*done_signal;
            let mut finished = lock.lock().unwrap();
            while !*finished {
                finished = cvar.wait(finished).unwrap();
            }
        }

        assert_eq!(fetch_count.load(Ordering::SeqCst), 10, "each icon fetched exactly once");

        let recorded = events.lock();
        let h2_events: Vec<&Value> = recorded
            .iter()
            .filter(|(_, hid, _)| *hid == 2)
            .map(|(_, _, payload)| payload)
            .collect();
        assert_eq!(h2_events.len(), 2, "10 icons should emit 1 batch of 8 + 1 final batch of 2");
        assert_eq!(h2_events[0]["done"], json!(false));
        assert_eq!(h2_events[0]["icons"].as_object().unwrap().len(), ICONS_PER_ANSWER);
        assert_eq!(h2_events[1]["done"], json!(true));
        assert_eq!(h2_events[1]["icons"].as_object().unwrap().len(), 2);

        let mut all_ids: Vec<String> = h2_events
            .iter()
            .flat_map(|e| e["icons"].as_object().unwrap().keys().cloned())
            .collect();
        all_ids.sort();
        let mut expected_ids: Vec<String> = (1..=10).map(|id| id.to_string()).collect();
        expected_ids.sort();
        assert_eq!(all_ids, expected_ids);

        // Subsequent call after all icons are cached spawns zero threads and fetches nothing.
        let third_threads = files.load_icons_with(candidates, "emoji-cloner", 3, fetch, emit);
        assert_eq!(third_threads, 0);
        assert_eq!(fetch_count.load(Ordering::SeqCst), 10);
    }
}
