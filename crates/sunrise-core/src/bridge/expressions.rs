use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use sunrise_abi::{
    AddExpression, BridgeError, Expression, ExpressionKind, ExpressionMenuItem, ExpressionServer,
    Expressions, HandlerId, Snowflake, UiEvent,
};
use sunrise_data::PooledDownloader;
use sunrise_gpui::expression_menu::{
    hide_expression_menu_item, is_expression_menu_installed, show_expression_menu_item,
};
use sunrise_gpui::expression_upload::{
    NewExpression, UploadError, can_upload_expressions, upload_expression,
};
use sunrise_gpui::interaction::emit_owned_ui_event;
use sunrise_gpui::pictures::{add_icon, add_moving_picture};
use tokio::sync::Semaphore;

use super::SunriseHostBridge;

const CREATE_EXPRESSIONS: u64 = 1 << 43;
const MANAGE_EXPRESSIONS: u64 = 1 << 30;
const MAX_EMOJI_BYTES: usize = 256 * 1024;
const MAX_STICKER_BYTES: usize = 512 * 1024;
const MAX_ICON_BYTES: usize = 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(15);
const ICON_LOADS: usize = 6;
const EXPRESSION_LOADS: usize = 8;
const ICON_WAITERS_PER_PLUGIN: usize = 4;
const ICONS_PER_ANSWER: usize = 8;
const KEPT_FILES: usize = 4;
const MAX_CACHED_PLUGINS: usize = 64;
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
        let files = self.by_plugin.entry(plugin_id.to_owned()).or_default();
        files.retain(|other| other.expression != file.expression);
        files.push_front(file);
        files.truncate(KEPT_FILES);
    }

    fn find(&self, plugin_id: &str, expression: Expression) -> Option<Arc<LoadedFile>> {
        let files = self.by_plugin.get(plugin_id)?;
        files.iter().find(|file| file.expression == expression).cloned()
    }

    fn remove_plugin(&mut self, plugin_id: &str) {
        self.by_plugin.remove(plugin_id);
        self.order.retain(|id| id != plugin_id);
    }

    fn touch_plugin(&mut self, plugin_id: &str) {
        self.order.retain(|id| id != plugin_id);
        self.order.push_back(plugin_id.to_owned());
        if self.order.len() > MAX_CACHED_PLUGINS
            && let Some(oldest) = self.order.pop_front()
        {
            self.by_plugin.remove(&oldest);
        }
    }
}

type Icon = (Snowflake, String);

struct IconWaiter {
    plugin_id: String,
    handler_id: HandlerId,
    pending: HashSet<Icon>,
    loaded: usize,
    pending_delta: HashMap<String, String>,
}

#[derive(Default)]
struct IconState {
    known: HashMap<Icon, String>,
    in_flight: HashSet<Icon>,
    waiters: Vec<IconWaiter>,
}

impl IconState {
    fn plan_loads(
        &mut self,
        plugin_id: &str,
        handler_id: HandlerId,
        icons: impl IntoIterator<Item = Icon>,
    ) -> Vec<Icon> {
        let pending: HashSet<Icon> =
            icons.into_iter().filter(|icon| !self.known.contains_key(icon)).collect();
        if pending.is_empty() {
            return Vec::new();
        }
        let new_icons =
            pending.iter().filter(|icon| self.in_flight.insert((*icon).clone())).cloned().collect();

        let is_own = |waiter: &IconWaiter| waiter.plugin_id == plugin_id;
        if self.waiters.iter().filter(|waiter| is_own(waiter)).count() >= ICON_WAITERS_PER_PLUGIN
            && let Some(oldest) = self.waiters.iter().position(is_own)
        {
            self.waiters.remove(oldest);
        }
        self.waiters.push(IconWaiter {
            plugin_id: plugin_id.to_owned(),
            handler_id,
            pending,
            loaded: 0,
            pending_delta: HashMap::new(),
        });
        new_icons
    }

    fn finish_icon(
        &mut self,
        icon: &Icon,
        picture: Option<String>,
    ) -> Vec<(String, HandlerId, bool, HashMap<String, String>)> {
        self.in_flight.remove(icon);
        if let Some(ref picture) = picture {
            self.known.insert(icon.clone(), picture.clone());
        }
        let mut news = Vec::new();
        self.waiters.retain_mut(|waiter| {
            if !waiter.pending.remove(icon) {
                return true;
            }
            if let Some(ref path) = picture {
                waiter.pending_delta.insert(icon.0.to_string(), path.clone());
            }
            waiter.loaded += 1;
            let is_done = waiter.pending.is_empty();
            if is_done || waiter.loaded % ICONS_PER_ANSWER == 0 {
                let delta = std::mem::take(&mut waiter.pending_delta);
                news.push((waiter.plugin_id.clone(), waiter.handler_id, is_done, delta));
            }
            !is_done
        });
        news
    }

    fn remove_plugin(&mut self, plugin_id: &str) {
        self.waiters.retain(|waiter| waiter.plugin_id != plugin_id);
    }
}

struct IconLoad {
    icons: Arc<Mutex<IconState>>,
    icon: Icon,
    picture: Option<String>,
}

impl Drop for IconLoad {
    fn drop(&mut self) {
        let news = self.icons.lock().finish_icon(&self.icon, self.picture.take());
        for (plugin_id, handler_id, is_done, delta) in news {
            answer(&plugin_id, handler_id, &json!({ "done": is_done, "icons": delta }));
        }
    }
}

pub(super) struct ExpressionFiles {
    files: Arc<Mutex<PluginFileCache>>,
    icons: Arc<Mutex<IconState>>,
    icon_slots: Arc<Semaphore>,
    expression_slots: Arc<Semaphore>,
    http_runtime: Option<tokio::runtime::Handle>,
    fallback_runtime: OnceLock<tokio::runtime::Runtime>,
    downloader: OnceLock<Arc<PooledDownloader>>,
    #[cfg(test)]
    cdn_base: Mutex<Option<String>>,
}

impl ExpressionFiles {
    pub(super) fn new(http_runtime: Option<tokio::runtime::Handle>) -> Self {
        Self {
            files: Arc::default(),
            icons: Arc::default(),
            icon_slots: Arc::new(Semaphore::new(ICON_LOADS)),
            expression_slots: Arc::new(Semaphore::new(EXPRESSION_LOADS)),
            http_runtime,
            fallback_runtime: OnceLock::new(),
            downloader: OnceLock::new(),
            #[cfg(test)]
            cdn_base: Mutex::default(),
        }
    }

    pub(super) fn remove_plugin(&self, plugin_id: &str) {
        self.files.lock().remove_plugin(plugin_id);
        self.icons.lock().remove_plugin(plugin_id);
    }

    fn runtime_handle(&self) -> Option<tokio::runtime::Handle> {
        if let Some(handle) = &self.http_runtime {
            return Some(handle.clone());
        }
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            return Some(handle);
        }
        if let Some(rt) = self.fallback_runtime.get() {
            return Some(rt.handle().clone());
        }
        match tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("sunrise-expressions")
            .enable_all()
            .build()
        {
            Ok(rt) => Some(self.fallback_runtime.get_or_init(|| rt).handle().clone()),
            Err(err) => {
                tracing::warn!(error = %err, "could not start fallback expression runtime");
                None
            }
        }
    }

    fn downloader(&self) -> Option<Arc<PooledDownloader>> {
        if let Some(client) = self.downloader.get() {
            return Some(Arc::clone(client));
        }
        match PooledDownloader::new() {
            Ok(client) => Some(Arc::clone(self.downloader.get_or_init(|| Arc::new(client)))),
            Err(err) => {
                tracing::warn!(error = %err, "could not build pooled expression downloader");
                None
            }
        }
    }

    #[cfg(test)]
    fn set_test_transport(&self, downloader: PooledDownloader, cdn_base: String) {
        let _ = self.downloader.set(Arc::new(downloader));
        *self.cdn_base.lock() = Some(cdn_base);
    }

    fn resolve_url(&self, url: String) -> String {
        #[cfg(test)]
        {
            if let Some(base) = self.cdn_base.lock().as_deref() {
                let base = base.trim_end_matches('/');
                if let Some(rest) = url.strip_prefix("https://cdn.discordapp.com") {
                    return format!("{base}{rest}");
                }
                if let Some(rest) = url.strip_prefix("https://media.discordapp.net") {
                    return format!("{base}{rest}");
                }
            }
        }
        url
    }

    fn find(&self, plugin_id: &str, expression: Expression) -> Option<Arc<LoadedFile>> {
        self.files.lock().find(plugin_id, expression)
    }

    #[cfg(test)]
    fn icon(&self, server: Snowflake, hash: Option<&String>) -> Option<String> {
        self.icons.lock().known.get(&(server, hash?.clone())).cloned()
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
                    .and_then(|hash| icons.known.get(&(server.id, hash)).cloned());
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
        let icons = self
            .shadow_store()
            .allowed_server_summaries(CREATE_EXPRESSIONS | MANAGE_EXPRESSIONS)
            .into_iter()
            .filter_map(|server| Some((server.id, server.icon?)));
        let new_icons = self.expressions.icons.lock().plan_loads(plugin_id, handler_id, icons);
        let loads: Vec<IconLoad> = new_icons
            .into_iter()
            .map(|icon| IconLoad { icons: self.expressions.icons.clone(), icon, picture: None })
            .collect();
        if loads.is_empty() {
            return;
        }
        let Some(handle) = self.expressions.runtime_handle() else {
            return;
        };
        let Some(downloader) = self.expressions.downloader() else {
            return;
        };
        for mut load in loads {
            let url = self.expressions.resolve_url(icon_url(load.icon.0, &load.icon.1));
            let slots = Arc::clone(&self.expressions.icon_slots);
            let downloader = Arc::clone(&downloader);
            handle.spawn(async move {
                let Ok(_slot) = slots.acquire_owned().await else {
                    return;
                };
                let file = downloader.download(&url, MAX_ICON_BYTES, DOWNLOAD_TIMEOUT).await;
                if let Ok(file) = file {
                    load.picture =
                        tokio::task::spawn_blocking(move || add_icon(&file)).await.ok().flatten();
                }
                drop(load);
            });
        }
    }

    fn load_expression(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        expression: Expression,
    ) -> Result<(), BridgeError> {
        let store = self.shadow_store().clone();
        let files = self.expressions.files.clone();
        let slots = Arc::clone(&self.expressions.expression_slots);
        let plugin_id = plugin_id.to_owned();
        let Some(handle) = self.expressions.runtime_handle() else {
            let name = store.expression_name(expression.id);
            answer(&plugin_id, handler_id, &json!({ "name": name, "picture": null }));
            return Ok(());
        };
        let Some(downloader) = self.expressions.downloader() else {
            let name = store.expression_name(expression.id);
            answer(&plugin_id, handler_id, &json!({ "name": name, "picture": null }));
            return Ok(());
        };
        let urls = file_urls(expression).map(|url| self.expressions.resolve_url(url));
        handle.spawn(async move {
            let Ok(_slot) = slots.acquire_owned().await else {
                return;
            };
            let name = store.expression_name(expression.id);
            let mut loaded = None;
            for url in urls {
                let bytes = match downloader
                    .download(&url, max_bytes(expression.kind), DOWNLOAD_TIMEOUT)
                    .await
                {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        tracing::warn!(error = %err, "could not load a picture");
                        continue;
                    }
                };
                let Some(mime) = mime_of(&bytes) else {
                    continue;
                };
                loaded = Some(LoadedFile { expression, mime, bytes });
                break;
            }
            let Some(file) = loaded else {
                return answer(&plugin_id, handler_id, &json!({ "name": name, "picture": null }));
            };
            let file = Arc::new(file);
            let file_for_decode = Arc::clone(&file);
            let picture =
                tokio::task::spawn_blocking(move || add_moving_picture(&file_for_decode.bytes))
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
    use sunrise_gpui::interaction::register_owned_ui_event_sink;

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

    fn tiny_png() -> Vec<u8> {
        // Minimal valid 1x1 RGBA PNG.
        vec![
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0, 0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99,
            0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ]
    }

    fn collect_answers(plugin_id: &'static str) -> Arc<Mutex<Vec<(HandlerId, Value)>>> {
        let answers = Arc::new(Mutex::new(Vec::new()));
        let heard = Arc::clone(&answers);
        register_owned_ui_event_sink(move |event| {
            if event.plugin_id == plugin_id
                && let UiEvent::Input(text) = event.event
            {
                heard.lock().push((event.handler_id, serde_json::from_str(&text).unwrap()));
            }
        });
        answers
    }

    fn wait_for_answer(answers: &Mutex<Vec<(HandlerId, Value)>>, handler_id: HandlerId) -> Value {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if let Some((_, answer)) = answers.lock().iter().find(|(id, _)| *id == handler_id) {
                return answer.clone();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("no answer for handler {handler_id}");
    }

    fn emoji(id: Snowflake) -> Expression {
        Expression { kind: ExpressionKind::Emoji, id, is_animated: false }
    }

    #[test]
    fn expression_cache_is_scoped_per_plugin_and_cleared_on_unload() {
        let cache = ExpressionFiles::new(None);
        let keep = |plugin_id: &str, id| {
            let mut kept = file(ExpressionKind::Emoji, b"GIF89a");
            kept.expression.id = id;
            cache.files.lock().insert(plugin_id, Arc::new(kept));
        };
        let has = |plugin_id: &str, id| cache.find(plugin_id, emoji(id)).is_some();
        let last = KEPT_FILES as u64 + 1;

        keep("plugin-b", 99);
        for id in 1..=last {
            keep("plugin-a", id);
        }
        assert!(has("plugin-b", 99) && !has("plugin-a", 99));
        assert!(has("plugin-a", last) && !has("plugin-a", 1));

        cache.remove_plugin("plugin-b");
        assert!(!has("plugin-b", 99) && has("plugin-a", last));

        for idx in 0..MAX_CACHED_PLUGINS {
            keep(&format!("bulk-{idx}"), 1);
        }
        assert_eq!(cache.files.lock().by_plugin.len(), MAX_CACHED_PLUGINS);
        assert!(!has("plugin-a", last));
    }

    #[test]
    fn repeated_icon_loads_deduplicate_in_flight_and_clear_on_drop() {
        let cache = ExpressionFiles::new(None);
        let icons = vec![(1, "hash1".to_owned()), (2, "hash2".to_owned())];
        let plan = |plugin_id: &str, handler_id| {
            cache.icons.lock().plan_loads(plugin_id, handler_id, icons.clone())
        };
        let load = |icon: &Icon, picture: Option<&str>| IconLoad {
            icons: cache.icons.clone(),
            icon: icon.clone(),
            picture: picture.map(str::to_owned),
        };

        assert_eq!(plan("plugin-a", 1).len(), 2);
        assert!(plan("plugin-b", 2).is_empty());
        assert_eq!(cache.icons.lock().waiters.len(), 2);

        drop(load(&icons[0], Some("icon1.png")));
        assert_eq!(cache.icon(1, Some(&icons[0].1)).as_deref(), Some("icon1.png"));
        assert_eq!(cache.icons.lock().in_flight.len(), 1);
        assert_eq!(cache.icons.lock().waiters.len(), 2);

        drop(load(&icons[1], None));
        assert!(cache.icons.lock().in_flight.is_empty());
        assert!(cache.icons.lock().waiters.is_empty());
        assert_eq!(plan("plugin-a", 3), vec![icons[1].clone()]);
    }

    #[test]
    fn a_dialog_that_opens_again_hears_about_loading_icons() {
        let cache = ExpressionFiles::new(None);
        let last = ICON_WAITERS_PER_PLUGIN as HandlerId + 1;
        for handler_id in 1..=last {
            cache.icons.lock().plan_loads("plugin-a", handler_id, [(1, "hash1".to_owned())]);
        }
        let news = cache.icons.lock().finish_icon(&(1, "hash1".to_owned()), None);
        let heard: Vec<HandlerId> = news.iter().map(|(_, handler_id, _, _)| *handler_id).collect();
        assert_eq!(heard, (2..=last).collect::<Vec<_>>());
    }

    #[test]
    fn icon_state_streams_delta_batches_to_reopened_waiter() {
        let mut state = IconState::default();
        let candidates: Vec<Icon> = (1..=10).map(|id| (id, format!("hash_{id}"))).collect();

        let first = state.plan_loads("emoji-cloner", 1, candidates.clone());
        assert_eq!(first.len(), 10);

        // Reopen while all icons are in-flight: zero duplicate downloads planned.
        let second = state.plan_loads("emoji-cloner", 2, candidates.clone());
        assert!(second.is_empty(), "reopen while in-flight must plan zero duplicate downloads");

        let mut h2_batches: Vec<(bool, HashMap<String, String>)> = Vec::new();
        for icon in &candidates {
            let path = format!("sunrise/pictures/{}-{}.png", icon.0, icon.1);
            let news = state.finish_icon(icon, Some(path));
            for (_, hid, done, delta) in news {
                if hid == 2 {
                    h2_batches.push((done, delta));
                }
            }
        }

        assert_eq!(h2_batches.len(), 2, "10 icons should emit 1 batch of 8 + 1 final batch of 2");
        assert!(!h2_batches[0].0);
        assert_eq!(h2_batches[0].1.len(), ICONS_PER_ANSWER);
        assert!(h2_batches[1].0);
        assert_eq!(h2_batches[1].1.len(), 2);

        let mut all_ids: Vec<String> =
            h2_batches.iter().flat_map(|(_, delta)| delta.keys().cloned()).collect();
        all_ids.sort();
        let mut expected_ids: Vec<String> = (1..=10).map(|id| id.to_string()).collect();
        expected_ids.sort();
        assert_eq!(all_ids, expected_ids);

        // Subsequent call after all icons are cached plans zero downloads.
        let third = state.plan_loads("emoji-cloner", 3, candidates);
        assert!(third.is_empty());
    }

    #[test]
    fn load_server_icons_emits_progress_every_8_and_retries_failures() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use bytes::Bytes;
        use http::{Request, Response, StatusCode};
        use http_body_util::Full;
        use hyper::body::Incoming;
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper_util::rt::TokioIo;
        use tokio::net::TcpListener;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        let png = Bytes::from(tiny_png());
        let accepted = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(AtomicUsize::new(0));
        let accepted_c = Arc::clone(&accepted);
        let requests_c = Arc::clone(&requests);

        let (addr, server_handle) = rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    accepted_c.fetch_add(1, Ordering::Relaxed);
                    let requests_c = Arc::clone(&requests_c);
                    let png = png.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let svc = service_fn(move |req: Request<Incoming>| {
                            let requests_c = Arc::clone(&requests_c);
                            let png = png.clone();
                            async move {
                                requests_c.fetch_add(1, Ordering::Relaxed);
                                let path = req.uri().path();
                                // Servers 17 and 18 fail with 404.
                                let resp = if path.contains("/icons/1017/")
                                    || path.contains("/icons/1018/")
                                {
                                    Response::builder()
                                        .status(StatusCode::NOT_FOUND)
                                        .body(Full::new(Bytes::new()))
                                        .unwrap()
                                } else {
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .header("content-length", png.len())
                                        .body(Full::new(png))
                                        .unwrap()
                                };
                                Ok::<_, hyper::Error>(resp)
                            }
                        });
                        let _ = http1::Builder::new()
                            .keep_alive(true)
                            .serve_connection(io, svc)
                            .await;
                    });
                }
            });
            (addr, handle)
        });

        let tmp = tempfile::TempDir::new().unwrap();
        let mut cfg = crate::bridge::SunriseBridgeConfig::headless(tmp.path());
        cfg.http_runtime = Some(rt.handle().clone());
        let bridge = SunriseHostBridge::new(cfg).unwrap();
        bridge.expressions.set_test_transport(
            PooledDownloader::with_loopback_http(true).unwrap(),
            format!("http://{addr}"),
        );

        let me: Snowflake = 1_300_000_000_000_000_001;
        let ready = json!({ "user": { "id": me.to_string(), "username": "me" }, "guilds": [] });
        bridge
            .shadow_store()
            .ingest_event("READY", &ready.to_string())
            .unwrap();
        for i in 1..=18u64 {
            let guild_id = 1000 + i;
            let guild = json!({
                "id": guild_id.to_string(),
                "name": format!("Server {i:02}"),
                "icon": format!("hash_{i}"),
                "owner_id": me.to_string(),
                "roles": [],
                "members": [],
                "channels": []
            });
            bridge
                .shadow_store()
                .ingest_event("GUILD_CREATE", &guild.to_string())
                .unwrap();
        }

        let handler_id: HandlerId = 9001;
        let answers = collect_answers("icons-test");
        bridge.load_server_icons("icons-test", handler_id);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut payloads: Vec<Value> = Vec::new();
        while std::time::Instant::now() < deadline {
            payloads = answers
                .lock()
                .iter()
                .filter(|(id, _)| *id == handler_id)
                .map(|(_, answer)| answer.clone())
                .collect();
            if payloads.iter().any(|v| v.get("done") == Some(&Value::Bool(true))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        let progress_count = payloads
            .iter()
            .filter(|v| v.get("done") == Some(&Value::Bool(false)))
            .count();
        let done_count = payloads
            .iter()
            .filter(|v| v.get("done") == Some(&Value::Bool(true)))
            .count();
        assert_eq!(progress_count, 2, "18 icons should emit 2 progress events (at 8 and 16)");
        assert_eq!(done_count, 1, "should emit exactly one done=true event");
        assert_eq!(payloads.last().and_then(|v| v.get("done")), Some(&Value::Bool(true)));
        let mut streamed_ids: Vec<String> = payloads
            .iter()
            .flat_map(|v| {
                v.get("icons")
                    .and_then(Value::as_object)
                    .expect("each icon event should include an icons delta map")
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .collect();
        streamed_ids.sort();
        let mut expected_ids: Vec<String> = (1001..=1016).map(|id| id.to_string()).collect();
        expected_ids.sort();
        assert_eq!(streamed_ids, expected_ids, "all 16 valid server icons should be streamed as deltas");

        // Verify valid icons are cached and failed lookups (1017, 1018) are not.
        let servers = bridge.expression_servers();
        assert_eq!(servers.len(), 18);
        for server in &servers {
            if server.id == 1017 || server.id == 1018 {
                assert!(server.icon.is_none(), "failed icon {} should be None", server.id);
            } else {
                assert!(server.icon.is_some(), "valid icon {} should be cached", server.id);
            }
        }
        {
            let icons = bridge.expressions.icons.lock();
            assert_eq!(icons.known.len(), 16);
            assert!(icons.in_flight.is_empty() && icons.waiters.is_empty());
        }

        let reqs_before = requests.load(Ordering::Relaxed);
        bridge.load_server_icons("icons-test", handler_id + 1);
        let retried = wait_for_answer(&answers, handler_id + 1);
        assert_eq!(retried, json!({ "done": true, "icons": {} }));
        assert_eq!(requests.load(Ordering::Relaxed), reqs_before + 2);
        assert!(
            accepted.load(Ordering::Relaxed) <= ICON_LOADS * 2,
            "expected pooled keep-alive reuse (<= {} connections for 18 icons), got {}",
            ICON_LOADS * 2,
            accepted.load(Ordering::Relaxed)
        );

        server_handle.abort();
    }

    #[test]
    fn load_expression_falls_back_to_secondary_url_and_evicts_after_kept_files() {
        use bytes::Bytes;
        use http::{Request, Response, StatusCode};
        use http_body_util::Full;
        use hyper::body::Incoming;
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper_util::rt::TokioIo;
        use tokio::net::TcpListener;

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        let png = Bytes::from(tiny_png());
        let (addr, server_handle) = rt.block_on(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let handle = tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let png = png.clone();
                    tokio::spawn(async move {
                        let io = TokioIo::new(stream);
                        let svc = service_fn(move |req: Request<Incoming>| {
                            let png = png.clone();
                            async move {
                                let path = req.uri().path();
                                // Primary .gif fails for animated emoji 501, fallback .webp succeeds.
                                let resp = if path.ends_with("/emojis/501.gif") {
                                    Response::builder()
                                        .status(StatusCode::NOT_FOUND)
                                        .body(Full::new(Bytes::new()))
                                        .unwrap()
                                } else {
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .header("content-length", png.len())
                                        .body(Full::new(png))
                                        .unwrap()
                                };
                                Ok::<_, hyper::Error>(resp)
                            }
                        });
                        let _ = http1::Builder::new()
                            .keep_alive(true)
                            .serve_connection(io, svc)
                            .await;
                    });
                }
            });
            (addr, handle)
        });

        let tmp = tempfile::TempDir::new().unwrap();
        let mut cfg = crate::bridge::SunriseBridgeConfig::headless(tmp.path());
        cfg.http_runtime = Some(rt.handle().clone());
        let bridge = SunriseHostBridge::new(cfg).unwrap();
        bridge.expressions.set_test_transport(
            PooledDownloader::with_loopback_http(true).unwrap(),
            format!("http://{addr}"),
        );

        let answers = collect_answers("expression-test");
        // Load 5 expressions (first one exercises primary->fallback) to verify KEPT_FILES = 4 eviction.
        for idx in 0..5 {
            let id = 501 + Snowflake::from(idx);
            let handler_id: HandlerId = 9100 + idx;
            let expr = Expression {
                kind: ExpressionKind::Emoji,
                id,
                is_animated: idx == 0,
            };
            bridge.load_expression("expression-test", handler_id, expr).unwrap();
            let reply = wait_for_answer(&answers, handler_id);
            assert!(
                reply.get("picture").and_then(Value::as_str).is_some(),
                "expected loaded picture for expression {id}, got {reply}"
            );
        }

        assert_eq!(
            bridge.expressions.files.lock().by_plugin["expression-test"].len(),
            KEPT_FILES
        );
        assert!(
            bridge
                .expressions
                .find(
                    "expression-test",
                    Expression { kind: ExpressionKind::Emoji, id: 501, is_animated: true },
                )
                .is_none(),
            "oldest expression should be evicted after KEPT_FILES = 4"
        );
        assert!(
            bridge
                .expressions
                .find("expression-test", emoji(505))
                .is_some()
        );

        let busy = bridge.expressions.expression_slots.try_acquire_many(EXPRESSION_LOADS as u32).unwrap();
        bridge.load_expression("expression-test", 9200, emoji(506)).unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert!(!answers.lock().iter().any(|(id, _)| *id == 9200));
        drop(busy);
        assert!(wait_for_answer(&answers, 9200)["picture"].is_string());

        server_handle.abort();
    }
}
