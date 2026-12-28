use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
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
const MAX_EXPRESSION_THREADS: usize = 4;
const ICONS_PER_ANSWER: usize = 8;
const KEPT_FILES: usize = 4;
const STICKER_TAG: &str = "smile";

type IconKey = (Snowflake, String);

struct LoadedFile {
    expression: Expression,
    mime: &'static str,
    bytes: Vec<u8>,
}

struct WorkerSlot {
    active: Arc<AtomicUsize>,
}

impl WorkerSlot {
    fn try_acquire(active: &Arc<AtomicUsize>, limit: usize) -> Option<Self> {
        let mut current = active.load(Ordering::Acquire);
        loop {
            if current >= limit {
                return None;
            }
            match active.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Some(Self { active: Arc::clone(active) }),
                Err(observed) => current = observed,
            }
        }
    }
}

impl Drop for WorkerSlot {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::AcqRel);
    }
}

struct InFlightIconGuard {
    in_flight: Arc<Mutex<HashSet<IconKey>>>,
    icon: Option<IconKey>,
}

impl InFlightIconGuard {
    fn new(in_flight: Arc<Mutex<HashSet<IconKey>>>, icon: IconKey) -> Self {
        Self { in_flight, icon: Some(icon) }
    }
}

impl Drop for InFlightIconGuard {
    fn drop(&mut self) {
        if let Some(icon) = self.icon.take() {
            self.in_flight.lock().remove(&icon);
        }
    }
}

struct IconBatch {
    queue: Mutex<(VecDeque<IconKey>, usize)>,
    in_flight: Arc<Mutex<HashSet<IconKey>>>,
}

impl IconBatch {
    fn new(missing: VecDeque<IconKey>, in_flight: Arc<Mutex<HashSet<IconKey>>>) -> Self {
        Self { queue: Mutex::new((missing, 0)), in_flight }
    }

    fn pop_next(&self) -> Option<IconKey> {
        self.queue.lock().0.pop_front()
    }

    fn record_loaded(&self) -> bool {
        let mut guard = self.queue.lock();
        guard.1 += 1;
        guard.1.is_multiple_of(ICONS_PER_ANSWER)
    }
}

impl Drop for IconBatch {
    fn drop(&mut self) {
        let remaining = std::mem::take(&mut self.queue.get_mut().0);
        if !remaining.is_empty() {
            let mut in_flight = self.in_flight.lock();
            for icon in remaining {
                in_flight.remove(&icon);
            }
        }
    }
}

fn panic_message(payload: Box<dyn Any + Send>) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        (*msg).to_owned()
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

fn spawn_named_thread<F>(name: &str, f: F) -> std::io::Result<()>
where
    F: FnOnce() + Send + 'static,
{
    std::thread::Builder::new().name(name.to_owned()).spawn(f).map(|_| ())
}

#[derive(Default)]
pub(super) struct ExpressionFiles {
    files: Arc<Mutex<VecDeque<Arc<LoadedFile>>>>,
    icons: Arc<Mutex<HashMap<IconKey, Option<String>>>>,
    in_flight_icons: Arc<Mutex<HashSet<IconKey>>>,
    icon_workers: Arc<AtomicUsize>,
    expression_workers: Arc<AtomicUsize>,
}

impl ExpressionFiles {
    fn find(&self, expression: Expression) -> Option<Arc<LoadedFile>> {
        let files = self.files.lock();
        files.iter().find(|file| file.expression == expression).cloned()
    }

    fn icon(&self, server: Snowflake, hash: Option<&String>) -> Option<String> {
        self.icons.lock().get(&(server, hash?.clone())).cloned().flatten()
    }

    fn claim_missing_icons<I>(&self, candidates: I) -> VecDeque<IconKey>
    where
        I: IntoIterator<Item = IconKey>,
    {
        let known = self.icons.lock();
        let mut in_flight = self.in_flight_icons.lock();
        let mut missing = VecDeque::new();
        for icon in candidates {
            if !known.contains_key(&icon) && in_flight.insert(icon.clone()) {
                missing.push_back(icon);
            }
        }
        missing
    }

    fn spawn_icon_workers<L, N, S>(&self, missing: VecDeque<IconKey>, load_icon: L, notify: N, mut spawn: S) -> usize
    where
        L: Fn(&IconKey) -> Option<String> + Send + Sync + 'static,
        N: Fn(Value) + Send + Sync + 'static,
        S: FnMut(&str, Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>,
    {
        if missing.is_empty() {
            return 0;
        }
        let target_threads = missing.len().min(ICON_THREADS);
        let batch = Arc::new(IconBatch::new(missing, Arc::clone(&self.in_flight_icons)));
        let load_icon = Arc::new(load_icon);
        let notify = Arc::new(notify);
        let mut spawned = 0usize;

        for _ in 0..target_threads {
            let Some(slot) = WorkerSlot::try_acquire(&self.icon_workers, ICON_THREADS) else {
                break;
            };
            let batch = Arc::clone(&batch);
            let known = Arc::clone(&self.icons);
            let in_flight = Arc::clone(&self.in_flight_icons);
            let load_icon = Arc::clone(&load_icon);
            let notify = Arc::clone(&notify);
            let worker = Box::new(move || {
                let slot = slot;
                if let Err(payload) = catch_unwind(AssertUnwindSafe(|| {
                    while let Some(icon) = batch.pop_next() {
                        let in_flight_guard =
                            InFlightIconGuard::new(Arc::clone(&in_flight), icon.clone());
                        let picture = load_icon(&icon);
                        known.lock().insert(icon, picture);
                        drop(in_flight_guard);
                        if batch.record_loaded() {
                            notify(json!({ "done": false }));
                        }
                    }
                })) {
                    tracing::error!(
                        panic = %panic_message(payload),
                        "server icon loader thread panicked"
                    );
                }
                drop(slot);
                if let Some(batch) = Arc::into_inner(batch) {
                    drop(batch);
                    notify(json!({ "done": true }));
                }
            });

            if let Err(err) = spawn("sunrise-icon-loader", worker) {
                tracing::error!(error = %err, "failed to spawn server icon loader thread");
                continue;
            }
            spawned += 1;
        }

        if spawned > 0
            && let Some(batch) = Arc::into_inner(batch)
        {
            drop(batch);
            notify(json!({ "done": true }));
        }
        spawned
    }

    fn spawn_expression_worker<R, N, S>(&self, run: R, notify: N, spawn: S) -> Result<(), BridgeError>
    where
        R: FnOnce() -> Value + Send + 'static,
        N: FnOnce(Value) + Send + 'static,
        S: FnOnce(&str, Box<dyn FnOnce() + Send + 'static>) -> std::io::Result<()>,
    {
        let slot = WorkerSlot::try_acquire(&self.expression_workers, MAX_EXPRESSION_THREADS)
            .ok_or_else(|| {
                BridgeError::QuotaExceeded(format!(
                    "too many concurrent expression loads (limit: {MAX_EXPRESSION_THREADS})"
                ))
            })?;
        let worker = Box::new(move || {
            let slot = slot;
            let payload = match catch_unwind(AssertUnwindSafe(run)) {
                Ok(payload) => payload,
                Err(payload) => {
                    tracing::error!(
                        panic = %panic_message(payload),
                        "expression loader thread panicked"
                    );
                    json!({ "name": null, "picture": null })
                }
            };
            drop(slot);
            notify(payload);
        });
        spawn("sunrise-expr-loader", worker).map_err(|err| BridgeError::Io(err.to_string()))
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
        let mut servers: Vec<ExpressionServer> = store
            .servers_where_allowed(CREATE_EXPRESSIONS | MANAGE_EXPRESSIONS)
            .into_iter()
            .map(|server| ExpressionServer {
                icon: self.expressions.icon(server.id, server.icon.as_ref()),
                id: server.id,
                name: server.name,
            })
            .collect();
        servers.sort_by_cached_key(|server| (server.name.to_lowercase(), server.id));
        servers
    }

    fn load_server_icons(&self, plugin_id: &str, handler_id: HandlerId) {
        let missing = self.expressions.claim_missing_icons(
            self.shadow_store()
                .servers_where_allowed(CREATE_EXPRESSIONS | MANAGE_EXPRESSIONS)
                .into_iter()
                .filter_map(|server| Some((server.id, server.icon?))),
        );
        if missing.is_empty() {
            return;
        }
        let plugin_id = plugin_id.to_owned();
        self.expressions.spawn_icon_workers(
            missing,
            |icon| {
                let url = icon_url(icon.0, &icon.1);
                download(&url, MAX_ICON_BYTES, DOWNLOAD_TIMEOUT)
                    .ok()
                    .and_then(|file| add_icon(&file))
            },
            move |payload| answer(&plugin_id, handler_id, &payload),
            spawn_named_thread,
        );
    }

    fn load_expression(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        expression: Expression,
    ) -> Result<(), BridgeError> {
        let store = self.shadow_store().clone();
        let files = Arc::clone(&self.expressions.files);
        let plugin_id = plugin_id.to_owned();
        self.expressions.spawn_expression_worker(
            move || {
                let name = store.expression_name(expression.id);
                let file = file_urls(expression).into_iter().find_map(|url| {
                    let bytes = download(&url, max_bytes(expression.kind), DOWNLOAD_TIMEOUT)
                        .inspect_err(|err| tracing::warn!(error = %err, "could not load a picture"))
                        .ok()?;
                    let mime = mime_of(&bytes)?;
                    Some(LoadedFile { expression, mime, bytes })
                });
                let Some(file) = file else {
                    return json!({ "name": name, "picture": null });
                };
                let picture = add_moving_picture(&file.bytes);
                {
                    let mut files = files.lock();
                    files.retain(|other| other.expression != expression);
                    files.push_front(Arc::new(file));
                    files.truncate(KEPT_FILES);
                }
                json!({ "name": name, "picture": picture })
            },
            move |payload| answer(&plugin_id, handler_id, &payload),
            spawn_named_thread,
        )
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
    fn in_flight_icons_deduplicate_concurrent_calls() {
        let files = ExpressionFiles::default();
        let icon1 = (1, "a".to_owned());
        let icon2 = (2, "b".to_owned());
        let icon3 = (3, "c".to_owned());

        let first = files.claim_missing_icons([icon1.clone(), icon2.clone(), icon1.clone()]);
        assert_eq!(first, VecDeque::from([icon1.clone(), icon2.clone()]));

        let second = files.claim_missing_icons([icon1.clone(), icon2.clone(), icon3.clone()]);
        assert_eq!(second, VecDeque::from([icon3.clone()]));

        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let spawned = files.spawn_icon_workers(
            first,
            |icon| Some(format!("pic-{}", icon.0)),
            move |payload| {
                if payload.get("done") == Some(&json!(true)) {
                    let _ = done_tx.send(());
                }
            },
            spawn_named_thread,
        );
        assert_eq!(spawned, 2);
        done_rx.recv_timeout(Duration::from_secs(5)).expect("icon batch should finish");

        assert_eq!(files.icon(1, Some(&"a".to_owned())), Some("pic-1".to_owned()));
        assert_eq!(files.icon(2, Some(&"b".to_owned())), Some("pic-2".to_owned()));
        assert!(!files.in_flight_icons.lock().contains(&icon1));
        assert!(!files.in_flight_icons.lock().contains(&icon2));
        assert!(files.in_flight_icons.lock().contains(&icon3));
        assert!(files.claim_missing_icons([icon1, icon2]).is_empty());
        assert_eq!(files.icon_workers.load(Ordering::Acquire), 0);
    }

    #[test]
    fn icon_workers_enforce_cap_and_handle_spawn_failures() {
        let files = ExpressionFiles::default();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let (done_tx, done_rx) = std::sync::mpsc::channel();

        let batch1: Vec<IconKey> = (1..=(ICON_THREADS as u64 + 2))
            .map(|id| (id, format!("h{id}")))
            .collect();
        let missing1 = files.claim_missing_icons(batch1);
        let spawned1 = files.spawn_icon_workers(
            missing1,
            {
                let release_rx = Arc::clone(&release_rx);
                move |icon| {
                    let _ = started_tx.send(icon.0);
                    let _ = release_rx.lock().recv();
                    Some(format!("ok-{}", icon.0))
                }
            },
            move |payload| {
                if payload.get("done") == Some(&json!(true)) {
                    let _ = done_tx.send(());
                }
            },
            spawn_named_thread,
        );
        assert_eq!(spawned1, ICON_THREADS);
        assert_eq!(files.icon_workers.load(Ordering::Acquire), ICON_THREADS);

        for _ in 0..ICON_THREADS {
            started_rx.recv_timeout(Duration::from_secs(5)).expect("worker should start");
        }

        // While all ICON_THREADS slots are occupied, a second call spawns 0 workers
        // and clears its unstarted icons from in_flight_icons.
        let retry_icon = (100, "retry".to_owned());
        let missing2 = files.claim_missing_icons([retry_icon.clone()]);
        let spawned2 = files.spawn_icon_workers(
            missing2,
            |_| Some("unused".to_owned()),
            |_| {},
            spawn_named_thread,
        );
        assert_eq!(spawned2, 0);
        assert_eq!(files.icon_workers.load(Ordering::Acquire), ICON_THREADS);
        assert!(!files.in_flight_icons.lock().contains(&retry_icon));

        drop(release_tx);
        done_rx.recv_timeout(Duration::from_secs(5)).expect("batch1 should finish");
        assert_eq!(files.icon_workers.load(Ordering::Acquire), 0);

        // Total spawn failure clears in_flight_icons and releases slots.
        let missing_fail = files.claim_missing_icons([retry_icon.clone()]);
        assert_eq!(missing_fail.len(), 1);
        let spawned_fail = files.spawn_icon_workers(
            missing_fail,
            |_| Some("unused".to_owned()),
            |_| {},
            |_, _| Err(std::io::Error::other("simulated thread spawn failure")),
        );
        assert_eq!(spawned_fail, 0);
        assert_eq!(files.icon_workers.load(Ordering::Acquire), 0);
        assert!(!files.in_flight_icons.lock().contains(&retry_icon));

        // Partial spawn failure: surviving worker drains the whole queue and sends done=true.
        let partial_icons: Vec<IconKey> =
            (200..204).map(|id| (id, format!("p{id}"))).collect();
        let missing_partial = files.claim_missing_icons(partial_icons.clone());
        let (partial_done_tx, partial_done_rx) = std::sync::mpsc::channel();
        let mut attempts = 0usize;
        let spawned_partial = files.spawn_icon_workers(
            missing_partial,
            |icon| Some(format!("partial-{}", icon.0)),
            move |payload| {
                if payload.get("done") == Some(&json!(true)) {
                    let _ = partial_done_tx.send(());
                }
            },
            |name, f| {
                attempts += 1;
                if attempts == 1 {
                    spawn_named_thread(name, f)
                } else {
                    Err(std::io::Error::other("simulated partial failure"))
                }
            },
        );
        assert_eq!(spawned_partial, 1);
        partial_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("surviving worker should complete batch");
        assert_eq!(files.icon_workers.load(Ordering::Acquire), 0);
        assert!(files.in_flight_icons.lock().is_empty());
        for (id, hash) in partial_icons {
            assert_eq!(files.icon(id, Some(&hash)), Some(format!("partial-{id}")));
        }
    }

    #[test]
    fn load_expression_enforces_quota_and_maps_spawn_errors() {
        let files = ExpressionFiles::default();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let (done_tx, done_rx) = std::sync::mpsc::channel();

        for i in 0..MAX_EXPRESSION_THREADS {
            let started_tx = started_tx.clone();
            let release_rx = Arc::clone(&release_rx);
            let done_tx = done_tx.clone();
            files
                .spawn_expression_worker(
                    move || {
                        let _ = started_tx.send(i);
                        let _ = release_rx.lock().recv();
                        json!({ "name": format!("e{i}"), "picture": "ok" })
                    },
                    move |payload| {
                        let _ = done_tx.send(payload);
                    },
                    spawn_named_thread,
                )
                .expect("worker within quota should spawn");
        }
        assert_eq!(files.expression_workers.load(Ordering::Acquire), MAX_EXPRESSION_THREADS);

        for _ in 0..MAX_EXPRESSION_THREADS {
            started_rx.recv_timeout(Duration::from_secs(5)).expect("worker should start");
        }

        let err = files
            .spawn_expression_worker(|| json!({}), |_| {}, spawn_named_thread)
            .expect_err("exceeding MAX_EXPRESSION_THREADS should fail");
        assert!(matches!(err, BridgeError::QuotaExceeded(_)), "unexpected error: {err:?}");
        assert_eq!(files.expression_workers.load(Ordering::Acquire), MAX_EXPRESSION_THREADS);

        drop(release_tx);
        for _ in 0..MAX_EXPRESSION_THREADS {
            let payload = done_rx.recv_timeout(Duration::from_secs(5)).expect("answer expected");
            assert_eq!(payload["picture"], json!("ok"));
        }
        assert_eq!(files.expression_workers.load(Ordering::Acquire), 0);

        let spawn_err = files
            .spawn_expression_worker(
                || json!({}),
                |_| {},
                |_, _| Err(std::io::Error::other("os thread exhausted")),
            )
            .expect_err("spawn error should propagate");
        assert!(matches!(spawn_err, BridgeError::Io(_)), "unexpected error: {spawn_err:?}");
        assert_eq!(files.expression_workers.load(Ordering::Acquire), 0);
    }

    #[test]
    fn worker_panics_release_slots_clear_in_flight_and_send_fallback_answer() {
        let files = ExpressionFiles::default();

        // Icon worker panic releases slot and clears both panicked and remaining queued icons.
        let icon1 = (10, "boom".to_owned());
        let icon2 = (11, "queued".to_owned());
        let missing = files.claim_missing_icons([icon1.clone(), icon2.clone()]);
        let (icon_done_tx, icon_done_rx) = std::sync::mpsc::channel();
        let mut spawned_once = false;
        let spawned = files.spawn_icon_workers(
            missing,
            |_| panic!("simulated icon worker panic"),
            move |payload| {
                if payload.get("done") == Some(&json!(true)) {
                    let _ = icon_done_tx.send(());
                }
            },
            |name, f| {
                if !spawned_once {
                    spawned_once = true;
                    spawn_named_thread(name, f)
                } else {
                    Err(std::io::Error::other("limit to one worker"))
                }
            },
        );
        assert_eq!(spawned, 1);
        icon_done_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("panicking icon batch should still finalize");
        assert_eq!(files.icon_workers.load(Ordering::Acquire), 0);
        assert!(files.in_flight_icons.lock().is_empty());
        assert_eq!(files.claim_missing_icons([icon1, icon2]).len(), 2);

        // Expression worker panic releases slot and sends fallback payload with picture: null.
        let (expr_tx, expr_rx) = std::sync::mpsc::channel();
        files
            .spawn_expression_worker(
                || panic!("simulated expression worker panic"),
                move |payload| {
                    let _ = expr_tx.send(payload);
                },
                spawn_named_thread,
            )
            .expect("expression worker should spawn");
        let payload = expr_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("fallback answer should be sent");
        assert_eq!(payload, json!({ "name": null, "picture": null }));
        assert_eq!(files.expression_workers.load(Ordering::Acquire), 0);
    }
}
