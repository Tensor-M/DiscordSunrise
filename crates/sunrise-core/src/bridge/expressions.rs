use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use md5::{Digest, Md5};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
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
pub(super) struct ExpressionFiles {
    files: Arc<Mutex<VecDeque<Arc<LoadedFile>>>>,
    icons: Arc<Mutex<HashMap<(Snowflake, String), Option<String>>>>,
    http_runtime: Option<tokio::runtime::Handle>,
    fallback_runtime: OnceLock<tokio::runtime::Runtime>,
    downloader: OnceLock<Arc<PooledDownloader>>,
    #[cfg(test)]
    cdn_base: Mutex<Option<String>>,
}

impl ExpressionFiles {
    pub(super) fn new(http_runtime: Option<tokio::runtime::Handle>) -> Self {
        Self {
            http_runtime,
            ..Self::default()
        }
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

    fn find(&self, expression: Expression) -> Option<Arc<LoadedFile>> {
        let files = self.files.lock();
        files.iter().find(|file| file.expression == expression).cloned()
    }

    fn icon(&self, server: Snowflake, hash: Option<&String>) -> Option<String> {
        self.icons.lock().get(&(server, hash?.clone())).cloned().flatten()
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
        let known = &self.expressions.icons;
        let missing: VecDeque<(Snowflake, String)> = {
            let known = known.lock();
            self.shadow_store()
                .servers_where_allowed(CREATE_EXPRESSIONS | MANAGE_EXPRESSIONS)
                .into_iter()
                .filter_map(|server| Some((server.id, server.icon?)))
                .filter(|icon| !known.contains_key(icon))
                .collect()
        };
        if missing.is_empty() {
            return;
        }
        let Some(handle) = self.expressions.runtime_handle() else {
            answer(plugin_id, handler_id, &json!({ "done": true }));
            return;
        };
        let Some(downloader) = self.expressions.downloader() else {
            answer(plugin_id, handler_id, &json!({ "done": true }));
            return;
        };
        let workers = missing.len().min(ICON_THREADS);
        let jobs: VecDeque<(Snowflake, String, String)> = missing
            .into_iter()
            .map(|(server, hash)| {
                let url = self.expressions.resolve_url(icon_url(server, &hash));
                (server, hash, url)
            })
            .collect();
        let state = Arc::new(Mutex::new((jobs, 0usize, workers)));
        for _ in 0..workers {
            let state = Arc::clone(&state);
            let known = Arc::clone(known);
            let downloader = Arc::clone(&downloader);
            let plugin_id = plugin_id.to_owned();
            handle.spawn(async move {
                loop {
                    let Some((server, hash, url)) = state.lock().0.pop_front() else {
                        break;
                    };
                    let bytes = downloader
                        .download(&url, MAX_ICON_BYTES, DOWNLOAD_TIMEOUT)
                        .await
                        .ok();
                    let picture = match bytes {
                        Some(file) => tokio::task::spawn_blocking(move || add_icon(&file))
                            .await
                            .ok()
                            .flatten(),
                        None => None,
                    };
                    known.lock().insert((server, hash), picture);
                    let has_enough = {
                        let (_, loaded, _) = &mut *state.lock();
                        *loaded += 1;
                        *loaded % ICONS_PER_ANSWER == 0
                    };
                    if has_enough {
                        answer(&plugin_id, handler_id, &json!({ "done": false }));
                    }
                }
                let is_last = {
                    let (_, _, active) = &mut *state.lock();
                    *active -= 1;
                    *active == 0
                };
                if is_last {
                    answer(&plugin_id, handler_id, &json!({ "done": true }));
                }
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
            {
                let mut files = files.lock();
                files.retain(|other| other.expression != expression);
                files.push_front(file);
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

    #[test]
    fn load_server_icons_emits_progress_every_8_and_caches_failures_as_none() {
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
            .filter(|v| *v == &json!({ "done": false }))
            .count();
        let done_count = payloads
            .iter()
            .filter(|v| *v == &json!({ "done": true }))
            .count();
        assert_eq!(progress_count, 2, "18 icons should emit 2 progress events (at 8 and 16)");
        assert_eq!(done_count, 1, "should emit exactly one done=true event");
        assert_eq!(payloads.last(), Some(&json!({ "done": true })));

        // Verify valid icons cached as Some and failed lookups (1017, 1018) cached as None.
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
            assert_eq!(icons.get(&(1017, "hash_17".to_owned())), Some(&None));
            assert_eq!(icons.get(&(1018, "hash_18".to_owned())), Some(&None));
        }

        // Calling load_server_icons again should issue 0 additional requests (all 18 cached).
        let reqs_before = requests.load(Ordering::Relaxed);
        bridge.load_server_icons("icons-test", handler_id);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(requests.load(Ordering::Relaxed), reqs_before);
        assert!(
            accepted.load(Ordering::Relaxed) <= ICON_THREADS * 2,
            "expected pooled keep-alive reuse (<= {} connections for 18 icons), got {}",
            ICON_THREADS * 2,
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
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            let mut reply = None;
            while std::time::Instant::now() < deadline {
                reply = answers
                    .lock()
                    .iter()
                    .find(|(id, _)| *id == handler_id)
                    .map(|(_, answer)| answer.clone());
                if reply.is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            let reply = reply.expect("expected load_expression reply");
            assert!(
                reply.get("picture").and_then(Value::as_str).is_some(),
                "expected loaded picture for expression {id}, got {reply}"
            );
        }

        assert_eq!(bridge.expressions.files.lock().len(), KEPT_FILES);
        assert!(
            bridge
                .expressions
                .find(Expression { kind: ExpressionKind::Emoji, id: 501, is_animated: true })
                .is_none(),
            "oldest expression should be evicted after KEPT_FILES = 4"
        );
        assert!(
            bridge
                .expressions
                .find(Expression { kind: ExpressionKind::Emoji, id: 505, is_animated: false })
                .is_some()
        );

        server_handle.abort();
    }
}
