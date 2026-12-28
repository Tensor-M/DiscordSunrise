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
use sunrise_data::{download_async, download_runtime_handle};
use sunrise_gpui::expression_menu::{
    hide_expression_menu_item, is_expression_menu_installed, show_expression_menu_item,
};
use sunrise_gpui::expression_upload::{
    NewExpression, UploadError, can_upload_expressions, upload_expression,
};
use sunrise_gpui::interaction::emit_owned_ui_event;
use sunrise_gpui::pictures::{add_icon, add_moving_picture};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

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
const MAX_CACHED_PLUGINS: usize = 64;
const MAX_CONCURRENT_EXPRESSIONS_PER_PLUGIN: usize = 2;
const MAX_CONCURRENT_EXPRESSIONS_GLOBAL: usize = 8;
const MAX_ICON_WAITERS_PER_PLUGIN: usize = 4;
const EXPRESSION_RATE_LIMIT_RETRY_MS: u64 = 1_000;
const STICKER_TAG: &str = "smile";

struct LoadedFile {
    expression: Expression,
    mime: &'static str,
    bytes: Vec<u8>,
}

#[derive(Default)]
struct PluginFileCache {
    by_plugin: HashMap<String, VecDeque<Arc<LoadedFile>>>,
    order: VecDeque<String>,
}

impl PluginFileCache {
    fn insert(&mut self, plugin_id: &str, file: Arc<LoadedFile>) {
        self.touch_plugin(plugin_id);
        let entry = self.by_plugin.entry(plugin_id.to_owned()).or_default();
        entry.retain(|other| other.expression != file.expression);
        entry.push_front(file);
        entry.truncate(KEPT_FILES);
    }

    fn find(&self, plugin_id: &str, expression: Expression) -> Option<Arc<LoadedFile>> {
        self.by_plugin
            .get(plugin_id)?
            .iter()
            .find(|file| file.expression == expression)
            .cloned()
    }

    fn remove_plugin(&mut self, plugin_id: &str) {
        self.by_plugin.remove(plugin_id);
        self.order.retain(|id| id != plugin_id);
    }

    fn touch_plugin(&mut self, plugin_id: &str) {
        if self.by_plugin.contains_key(plugin_id) {
            self.order.retain(|id| id != plugin_id);
            self.order.push_back(plugin_id.to_owned());
            return;
        }
        while self.by_plugin.len() >= MAX_CACHED_PLUGINS {
            let Some(oldest) = self.order.pop_front() else {
                self.by_plugin.clear();
                break;
            };
            self.by_plugin.remove(&oldest);
        }
        self.order.push_back(plugin_id.to_owned());
    }
}

struct IconWaiter {
    plugin_id: String,
    handler_id: HandlerId,
    pending: HashSet<(Snowflake, String)>,
    loaded: usize,
}

#[derive(Default)]
struct IconState {
    known: HashMap<(Snowflake, String), Option<String>>,
    in_flight: HashSet<(Snowflake, String)>,
    waiters: Vec<IconWaiter>,
}

impl IconState {
    fn plan_loads(
        &mut self,
        plugin_id: &str,
        handler_id: HandlerId,
        candidates: impl IntoIterator<Item = (Snowflake, String)>,
    ) -> Vec<(Snowflake, String)> {
        let pending: HashSet<(Snowflake, String)> = candidates
            .into_iter()
            .filter(|icon| !self.known.contains_key(icon))
            .collect();
        if pending.is_empty() {
            return Vec::new();
        }

        let mut to_spawn = Vec::new();
        for icon in &pending {
            if self.in_flight.insert(icon.clone()) {
                to_spawn.push(icon.clone());
            }
        }

        if let Some(existing) = self
            .waiters
            .iter_mut()
            .find(|w| w.plugin_id == plugin_id && w.handler_id == handler_id)
        {
            existing.pending.extend(pending);
        } else {
            let plugin_waiters = self
                .waiters
                .iter()
                .filter(|w| w.plugin_id == plugin_id)
                .count();
            if plugin_waiters < MAX_ICON_WAITERS_PER_PLUGIN {
                self.waiters.push(IconWaiter {
                    plugin_id: plugin_id.to_owned(),
                    handler_id,
                    pending,
                    loaded: 0,
                });
            }
        }

        to_spawn
    }

    fn finish_icon(
        &mut self,
        icon: &(Snowflake, String),
        picture: Option<String>,
    ) -> Vec<(String, HandlerId, bool)> {
        self.in_flight.remove(icon);
        if let Some(pic) = picture {
            self.known.insert(icon.clone(), Some(pic));
        }

        let mut notifications = Vec::new();
        self.waiters.retain_mut(|waiter| {
            if !waiter.pending.remove(icon) {
                return true;
            }
            waiter.loaded += 1;
            if waiter.pending.is_empty() {
                notifications.push((waiter.plugin_id.clone(), waiter.handler_id, true));
                false
            } else {
                if waiter.loaded % ICONS_PER_ANSWER == 0 {
                    notifications.push((waiter.plugin_id.clone(), waiter.handler_id, false));
                }
                true
            }
        });
        notifications
    }

    fn remove_plugin(&mut self, plugin_id: &str) {
        self.waiters.retain(|w| w.plugin_id != plugin_id);
    }
}

struct InFlightIconGuard {
    icons: Arc<Mutex<IconState>>,
    icon: (Snowflake, String),
    finished: bool,
}

impl InFlightIconGuard {
    fn new(icons: Arc<Mutex<IconState>>, icon: (Snowflake, String)) -> Self {
        Self { icons, icon, finished: false }
    }

    fn finish(mut self, picture: Option<String>) {
        self.finished = true;
        let notifications = self.icons.lock().finish_icon(&self.icon, picture);
        notify_icon_waiters(notifications);
    }
}

impl Drop for InFlightIconGuard {
    fn drop(&mut self) {
        if !self.finished {
            let notifications = self.icons.lock().finish_icon(&self.icon, None);
            notify_icon_waiters(notifications);
        }
    }
}

fn notify_icon_waiters(notifications: Vec<(String, HandlerId, bool)>) {
    for (plugin_id, handler_id, done) in notifications {
        answer(&plugin_id, handler_id, &json!({ "done": done }));
    }
}

struct ExpressionLoadPermit {
    _global: OwnedSemaphorePermit,
    per_plugin: Arc<Mutex<HashMap<String, usize>>>,
    plugin_id: String,
}

impl Drop for ExpressionLoadPermit {
    fn drop(&mut self) {
        let mut per_plugin = self.per_plugin.lock();
        if let Some(count) = per_plugin.get_mut(&self.plugin_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                per_plugin.remove(&self.plugin_id);
            }
        }
    }
}

pub(super) struct ExpressionFiles {
    runtime: Option<tokio::runtime::Handle>,
    files: Arc<Mutex<PluginFileCache>>,
    icons: Arc<Mutex<IconState>>,
    icon_semaphore: Arc<Semaphore>,
    expression_semaphore: Arc<Semaphore>,
    expression_in_flight: Arc<Mutex<HashMap<String, usize>>>,
}

impl Default for ExpressionFiles {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ExpressionFiles {
    pub(super) fn new(runtime: Option<tokio::runtime::Handle>) -> Self {
        Self {
            runtime,
            files: Arc::new(Mutex::new(PluginFileCache::default())),
            icons: Arc::new(Mutex::new(IconState::default())),
            icon_semaphore: Arc::new(Semaphore::new(ICON_THREADS)),
            expression_semaphore: Arc::new(Semaphore::new(MAX_CONCURRENT_EXPRESSIONS_GLOBAL)),
            expression_in_flight: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub(super) fn remove_plugin(&self, plugin_id: &str) {
        self.files.lock().remove_plugin(plugin_id);
        self.icons.lock().remove_plugin(plugin_id);
    }

    fn runtime_handle(&self) -> Result<tokio::runtime::Handle, BridgeError> {
        if let Some(handle) = &self.runtime {
            return Ok(handle.clone());
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return Ok(handle);
        }
        download_runtime_handle().map_err(|err| BridgeError::Internal(err.to_string()))
    }

    fn try_acquire_expression_permit(
        &self,
        plugin_id: &str,
    ) -> Result<ExpressionLoadPermit, BridgeError> {
        let global = self
            .expression_semaphore
            .clone()
            .try_acquire_owned()
            .map_err(|_| BridgeError::RateLimited {
                retry_after_ms: EXPRESSION_RATE_LIMIT_RETRY_MS,
            })?;
        {
            let mut per_plugin = self.expression_in_flight.lock();
            let count = per_plugin.entry(plugin_id.to_owned()).or_insert(0);
            if *count >= MAX_CONCURRENT_EXPRESSIONS_PER_PLUGIN {
                return Err(BridgeError::RateLimited {
                    retry_after_ms: EXPRESSION_RATE_LIMIT_RETRY_MS,
                });
            }
            *count += 1;
        }
        Ok(ExpressionLoadPermit {
            _global: global,
            per_plugin: Arc::clone(&self.expression_in_flight),
            plugin_id: plugin_id.to_owned(),
        })
    }

    fn find(&self, plugin_id: &str, expression: Expression) -> Option<Arc<LoadedFile>> {
        self.files.lock().find(plugin_id, expression)
    }

    fn icon(&self, server: Snowflake, hash: Option<&String>) -> Option<String> {
        self.icons
            .lock()
            .known
            .get(&(server, hash?.clone()))
            .cloned()
            .flatten()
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
        let Ok(runtime) = self.expressions.runtime_handle() else {
            tracing::warn!(plugin = %plugin_id, "no async runtime available for icon downloads");
            return;
        };
        let candidates = self
            .shadow_store()
            .servers_where_allowed(CREATE_EXPRESSIONS | MANAGE_EXPRESSIONS)
            .into_iter()
            .filter_map(|server| Some((server.id, server.icon?)));
        let to_spawn = self
            .expressions
            .icons
            .lock()
            .plan_loads(plugin_id, handler_id, candidates);
        for icon in to_spawn {
            let guard = InFlightIconGuard::new(Arc::clone(&self.expressions.icons), icon.clone());
            let semaphore = Arc::clone(&self.expressions.icon_semaphore);
            runtime.spawn(async move {
                let Ok(_permit) = semaphore.acquire_owned().await else {
                    return;
                };
                let url = icon_url(icon.0, &icon.1);
                let picture = match download_async(&url, MAX_ICON_BYTES, DOWNLOAD_TIMEOUT).await {
                    Ok(bytes) => tokio::task::spawn_blocking(move || add_icon(&bytes))
                        .await
                        .ok()
                        .flatten(),
                    Err(_) => None,
                };
                guard.finish(picture);
            });
        }
    }

    fn load_expression(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        expression: Expression,
    ) -> Result<(), BridgeError> {
        let runtime = self.expressions.runtime_handle()?;
        let permit = self.expressions.try_acquire_expression_permit(plugin_id)?;
        let store = self.shadow_store().clone();
        let files = Arc::clone(&self.expressions.files);
        let plugin_id = plugin_id.to_owned();
        runtime.spawn(async move {
            let _permit = permit;
            let name = store.expression_name(expression.id);
            let mut loaded = None;
            for url in file_urls(expression) {
                let bytes = match download_async(&url, max_bytes(expression.kind), DOWNLOAD_TIMEOUT)
                    .await
                {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        tracing::warn!(error = %err, "could not load a picture");
                        continue;
                    }
                };
                if let Some(mime) = mime_of(&bytes) {
                    loaded = Some(LoadedFile { expression, mime, bytes });
                    break;
                }
            }
            let Some(file) = loaded else {
                return answer(&plugin_id, handler_id, &json!({ "name": name, "picture": null }));
            };
            let file = Arc::new(file);
            let file_for_picture = Arc::clone(&file);
            let picture =
                tokio::task::spawn_blocking(move || add_moving_picture(&file_for_picture.bytes))
                    .await
                    .ok()
                    .flatten();
            files.lock().insert(&plugin_id, file);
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
            .find(&request.plugin_id, request.expression)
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

    fn loaded_file(id: Snowflake) -> Arc<LoadedFile> {
        Arc::new(LoadedFile {
            expression: Expression { kind: ExpressionKind::Emoji, id, is_animated: false },
            mime: "image/gif",
            bytes: b"GIF89a".to_vec(),
        })
    }

    #[test]
    fn expression_cache_is_scoped_per_plugin_and_cleared_on_unload() {
        let cache = ExpressionFiles::default();
        let b_expr = Expression { kind: ExpressionKind::Emoji, id: 99, is_animated: false };
        cache.files.lock().insert("plugin-b", loaded_file(b_expr.id));

        for id in 1..=(KEPT_FILES as u64 + 2) {
            cache.files.lock().insert("plugin-a", loaded_file(id));
        }

        // Plugin B's entry survives plugin A filling and rotating its own KEPT_FILES slots.
        assert!(cache.find("plugin-b", b_expr).is_some());
        // Plugin A cannot read plugin B's staged expression.
        assert!(cache.find("plugin-a", b_expr).is_none());
        // Plugin A only retains its most recent KEPT_FILES entries.
        assert!(
            cache
                .find("plugin-a", Expression { kind: ExpressionKind::Emoji, id: 1, is_animated: false })
                .is_none()
        );
        assert!(
            cache
                .find(
                    "plugin-a",
                    Expression {
                        kind: ExpressionKind::Emoji,
                        id: KEPT_FILES as u64 + 2,
                        is_animated: false,
                    },
                )
                .is_some()
        );

        // Unloading plugin B clears its cached entries without affecting plugin A.
        cache.remove_plugin("plugin-b");
        assert!(cache.find("plugin-b", b_expr).is_none());
        assert!(
            cache
                .find(
                    "plugin-a",
                    Expression {
                        kind: ExpressionKind::Emoji,
                        id: KEPT_FILES as u64 + 2,
                        is_animated: false,
                    },
                )
                .is_some()
        );

        // Inserting more than MAX_CACHED_PLUGINS evicts the oldest plugin entry.
        for idx in 0..=MAX_CACHED_PLUGINS {
            let plugin = format!("bulk-{idx}");
            cache.files.lock().insert(&plugin, loaded_file(1000 + idx as u64));
        }
        assert!(cache.files.lock().by_plugin.len() <= MAX_CACHED_PLUGINS);
        assert!(
            cache
                .find(
                    "plugin-a",
                    Expression {
                        kind: ExpressionKind::Emoji,
                        id: KEPT_FILES as u64 + 2,
                        is_animated: false,
                    },
                )
                .is_none()
        );
    }

    #[test]
    fn expression_concurrency_limits_reject_excess_loads() {
        let cache = ExpressionFiles::default();
        let mut a_permits = Vec::new();
        for _ in 0..MAX_CONCURRENT_EXPRESSIONS_PER_PLUGIN {
            a_permits.push(cache.try_acquire_expression_permit("plugin-a").expect("permit"));
        }

        // Exceeding the per-plugin cap returns RateLimited.
        assert!(matches!(
            cache.try_acquire_expression_permit("plugin-a"),
            Err(BridgeError::RateLimited { .. })
        ));

        // Another plugin can still acquire permits up to the global cap.
        let mut other_permits = Vec::new();
        for idx in 0..(MAX_CONCURRENT_EXPRESSIONS_GLOBAL - MAX_CONCURRENT_EXPRESSIONS_PER_PLUGIN) {
            let plugin = format!("plugin-other-{idx}");
            other_permits.push(cache.try_acquire_expression_permit(&plugin).expect("global permit"));
        }

        // Once the global cap is exhausted, even a fresh plugin is rejected.
        assert!(matches!(
            cache.try_acquire_expression_permit("plugin-fresh"),
            Err(BridgeError::RateLimited { .. })
        ));

        // Dropping a permit frees both the per-plugin and global slot.
        a_permits.pop();
        assert!(cache.try_acquire_expression_permit("plugin-a").is_ok());
    }

    #[test]
    fn repeated_icon_loads_deduplicate_in_flight_and_clear_on_drop() {
        let cache = ExpressionFiles::default();
        let icons = vec![(1, "hash1".to_owned()), (2, "hash2".to_owned())];

        let first_spawn = cache.icons.lock().plan_loads("plugin-a", 1, icons.clone());
        assert_eq!(first_spawn.len(), 2);

        // A second concurrent call for the same icons spawns no additional work and registers a waiter.
        let second_spawn = cache.icons.lock().plan_loads("plugin-b", 2, icons.clone());
        assert!(second_spawn.is_empty());
        assert_eq!(cache.icons.lock().in_flight.len(), 2);
        assert_eq!(cache.icons.lock().waiters.len(), 2);

        // Simulate one icon finishing successfully and the other failing/panicking via drop guard.
        let guard_ok = InFlightIconGuard::new(Arc::clone(&cache.icons), icons[0].clone());
        let guard_fail = InFlightIconGuard::new(Arc::clone(&cache.icons), icons[1].clone());

        guard_ok.finish(Some("sunrise/pictures/icon1.png".to_owned()));
        assert_eq!(cache.icon(1, Some(&"hash1".to_owned())).as_deref(), Some("sunrise/pictures/icon1.png"));
        assert_eq!(cache.icons.lock().in_flight.len(), 1);

        // Dropping without finish (e.g. panic or failed download) clears in_flight and completes waiters.
        drop(guard_fail);
        assert!(cache.icons.lock().in_flight.is_empty());
        assert!(cache.icons.lock().waiters.is_empty());

        // The failed icon is not wedged and can be retried on a subsequent call.
        let retry_spawn = cache.icons.lock().plan_loads("plugin-a", 3, icons);
        assert_eq!(retry_spawn, vec![(2, "hash2".to_owned())]);
    }
}
