use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::HeaderMap;
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use parking_lot::RwLock;
use regex::Regex;
use serde_json::Value;
use sunrise_abi::{
    BridgeError, HttpMethod, RestDispatcher, RestRequest, RestResponse, is_sensitive_header,
};

use crate::error::DataError;
use crate::http_client::{
    PooledClient, TlsConnectorService, build_pooled_client, format_authority, send_with_stale_retry,
};
use crate::telemetry_blocker::TelemetryBlocker;

pub fn is_scrubbed_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    is_sensitive_header(&lower)
        || matches!(
            lower.as_str(),
            "x-super-properties"
                | "x-discord-properties"
                | "x-fingerprint"
                | "x-installation-id"
                | "x-debug-options"
        )
}

pub fn scrub_btree_headers(headers: &mut BTreeMap<String, String>) {
    headers.retain(|name, _| !is_scrubbed_header(name));
}

pub fn scrub_header_map(headers: &mut HeaderMap) {
    let to_remove: Vec<http::HeaderName> = headers
        .keys()
        .filter(|name| is_scrubbed_header(name.as_str()))
        .cloned()
        .collect();
    for name in to_remove {
        headers.remove(name);
    }
}

pub fn scrub_request_for_plugin(request: &RestRequest) -> RestRequest {
    let mut scrubbed = request.clone();
    scrub_btree_headers(&mut scrubbed.headers);
    scrubbed
}

pub fn scrub_response_for_plugin(response: &RestResponse) -> RestResponse {
    let mut scrubbed = response.clone();
    scrub_btree_headers(&mut scrubbed.headers);
    scrubbed
}

struct AllowRule {
    method: HttpMethod,
    pattern: Regex,
}

pub struct RestAllowlist {
    rules: Vec<AllowRule>,
}

impl Default for RestAllowlist {
    fn default() -> Self {
        Self::discord_standard()
    }
}

impl RestAllowlist {
    pub fn discord_standard() -> Self {
        let specs: &[(HttpMethod, &str)] = &[
            (HttpMethod::Get, r"^/channels/[0-9]+$"),
            (HttpMethod::Get, r"^/channels/[0-9]+/messages$"),
            (HttpMethod::Post, r"^/channels/[0-9]+/messages$"),
            (HttpMethod::Get, r"^/channels/[0-9]+/messages/[0-9]+$"),
            (HttpMethod::Patch, r"^/channels/[0-9]+/messages/[0-9]+$"),
            (HttpMethod::Delete, r"^/channels/[0-9]+/messages/[0-9]+$"),
            (HttpMethod::Post, r"^/channels/[0-9]+/messages/[0-9]+/ack$"),
            (HttpMethod::Put, r"^/channels/[0-9]+/messages/[0-9]+/reactions/.+$"),
            (HttpMethod::Delete, r"^/channels/[0-9]+/messages/[0-9]+/reactions/.+$"),
            (HttpMethod::Get, r"^/channels/[0-9]+/messages/[0-9]+/reactions/.+$"),
            (HttpMethod::Get, r"^/channels/[0-9]+/messages/search$"),
            (HttpMethod::Get, r"^/channels/[0-9]+/pins$"),
            (HttpMethod::Post, r"^/channels/[0-9]+/typing$"),
            (HttpMethod::Get, r"^/guilds/[0-9]+$"),
            (HttpMethod::Get, r"^/guilds/[0-9]+/channels$"),
            (HttpMethod::Get, r"^/guilds/[0-9]+/roles$"),
            (HttpMethod::Get, r"^/guilds/[0-9]+/members/[0-9]+$"),
            (HttpMethod::Get, r"^/guilds/[0-9]+/messages/search$"),
            (HttpMethod::Get, r"^/guilds/[0-9]+/ack$"),
            (HttpMethod::Post, r"^/read-states/ack-bulk$"),
            (HttpMethod::Get, r"^/users/[0-9]+$"),
            (HttpMethod::Get, r"^/users/[0-9]+/profile$"),
            (HttpMethod::Get, r"^/users/@me$"),
            (HttpMethod::Get, r"^/users/@me/guilds$"),
            (HttpMethod::Get, r"^/users/@me/channels$"),
            (HttpMethod::Post, r"^/users/@me/channels$"),
            (HttpMethod::Get, r"^/users/@me/relationships$"),
            (HttpMethod::Get, r"^/invites/[A-Za-z0-9_-]+$"),
        ];
        let rules = specs
            .iter()
            .map(|(method, pat)| AllowRule {
                method: *method,
                pattern: Regex::new(pat).expect("static allowlist regex"),
            })
            .collect();
        Self { rules }
    }

    pub fn normalize_api_path(raw_path: &str) -> Result<String, DataError> {
        let trimmed = raw_path.trim();
        if trimmed.is_empty() {
            return Err(DataError::DisallowedEndpoint("empty path".to_string()));
        }
        if trimmed.contains("://")
            || trimmed.starts_with("//")
            || trimmed.contains('\\')
            || trimmed.contains('\r')
            || trimmed.contains('\n')
            || trimmed.contains('\0')
        {
            return Err(DataError::DisallowedEndpoint(trimmed.to_string()));
        }
        let path_part = trimmed.split('?').next().unwrap_or(trimmed);
        let path_part = path_part.split('#').next().unwrap_or(path_part);
        if !path_part.starts_with('/') {
            return Err(DataError::DisallowedEndpoint(trimmed.to_string()));
        }
        let lower = path_part.to_ascii_lowercase();
        if lower.contains("..") || lower.contains("%2e%2e") || lower.contains("%2f") {
            return Err(DataError::DisallowedEndpoint(trimmed.to_string()));
        }
        let api_version = Regex::new(r"^/api/v[0-9]+(/.*)$").expect("static api prefix regex");
        let normalized = if let Some(caps) = api_version.captures(path_part) {
            caps.get(1).map(|m| m.as_str()).unwrap_or("/")
        } else if let Some(stripped) = path_part.strip_prefix("/api/") {
            return Err(DataError::DisallowedEndpoint(format!("/api/{stripped}")));
        } else {
            path_part
        };
        Ok(normalized.to_string())
    }

    pub fn is_allowed(&self, method: HttpMethod, raw_path: &str) -> bool {
        let Ok(normalized) = Self::normalize_api_path(raw_path) else {
            return false;
        };
        self.rules
            .iter()
            .any(|rule| rule.method == method && rule.pattern.is_match(&normalized))
    }

    pub fn check(&self, method: HttpMethod, raw_path: &str) -> Result<String, DataError> {
        let normalized = Self::normalize_api_path(raw_path)?;
        if self
            .rules
            .iter()
            .any(|rule| rule.method == method && rule.pattern.is_match(&normalized))
        {
            Ok(normalized)
        } else {
            Err(DataError::DisallowedEndpoint(format!(
                "{} {}",
                method.as_str(),
                normalized
            )))
        }
    }
}

pub fn route_bucket_key(method: HttpMethod, raw_path: &str) -> String {
    let path = RestAllowlist::normalize_api_path(raw_path).unwrap_or_else(|_| raw_path.to_string());
    let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let mut out = Vec::with_capacity(segs.len());
    let mut idx = 0usize;
    while idx < segs.len() {
        let seg = segs[idx];
        out.push(seg.to_string());
        if matches!(seg, "channels" | "guilds" | "webhooks") {
            if let Some(next) = segs.get(idx + 1) {
                if next.chars().all(|ch| ch.is_ascii_digit()) {
                    out.push((*next).to_string());
                    idx += 2;
                    continue;
                }
            }
        } else if seg == "messages" || seg == "users" || seg == "members" || seg == "reactions" {
            if let Some(next) = segs.get(idx + 1) {
                if next.chars().all(|ch| ch.is_ascii_digit()) {
                    out.push(":id".to_string());
                    idx += 2;
                    continue;
                }
            }
        }
        idx += 1;
    }
    format!("{} /{}", method.as_str(), out.join("/"))
}

#[derive(Debug, Clone)]
pub struct BucketState {
    pub bucket_id: String,
    pub limit: u32,
    pub remaining: u32,
    pub reset_after: Duration,
    pub reset_at: Instant,
}

struct TrackerInner {
    route_to_bucket: HashMap<String, String>,
    buckets: HashMap<String, BucketState>,
    global_reset_at: Option<Instant>,
}

pub struct RateLimitTracker {
    inner: RwLock<TrackerInner>,
}

impl Default for RateLimitTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl RateLimitTracker {
    pub fn new() -> Self {
        Self {
            inner: RwLock::new(TrackerInner {
                route_to_bucket: HashMap::new(),
                buckets: HashMap::new(),
                global_reset_at: None,
            }),
        }
    }

    pub fn check_delay(&self, route_key: &str, now: Instant) -> Duration {
        let guard = self.inner.read();
        let mut wait = Duration::ZERO;
        if let Some(global_reset) = guard.global_reset_at {
            if global_reset > now {
                wait = wait.max(global_reset.duration_since(now));
            }
        }
        let bucket_key = guard
            .route_to_bucket
            .get(route_key)
            .map(String::as_str)
            .unwrap_or(route_key);
        if let Some(bucket) = guard.buckets.get(bucket_key) {
            if bucket.remaining == 0 && bucket.reset_at > now {
                wait = wait.max(bucket.reset_at.duration_since(now));
            }
        }
        wait
    }

    pub fn bucket_state(&self, route_key: &str) -> Option<BucketState> {
        let guard = self.inner.read();
        let bucket_key = guard
            .route_to_bucket
            .get(route_key)
            .map(String::as_str)
            .unwrap_or(route_key);
        guard.buckets.get(bucket_key).cloned()
    }

    pub fn update_from_response(
        &self,
        route_key: &str,
        status: u16,
        headers: &BTreeMap<String, String>,
        body: &str,
        now: Instant,
    ) {
        let find_header = |target: &str| -> Option<&str> {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(target))
                .map(|(_, v)| v.as_str())
        };

        let bucket_id = find_header("x-ratelimit-bucket")
            .map(ToOwned::to_owned)
            .unwrap_or_else(|| route_key.to_string());
        let limit = find_header("x-ratelimit-limit")
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(1);
        let remaining = find_header("x-ratelimit-remaining").and_then(|v| v.parse::<u32>().ok());
        let reset_after_secs = find_header("x-ratelimit-reset-after")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0);
        let is_global = find_header("x-ratelimit-global")
            .map(|v| v.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let retry_after_secs = find_header("retry-after")
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .or_else(|| {
                if status == 429 {
                    serde_json::from_str::<Value>(body)
                        .ok()
                        .and_then(|v| v.get("retry_after").and_then(Value::as_f64))
                        .filter(|v| v.is_finite() && *v >= 0.0)
                } else {
                    None
                }
            });

        let mut guard = self.inner.write();
        guard
            .route_to_bucket
            .insert(route_key.to_string(), bucket_id.clone());

        if status == 429 {
            let secs = retry_after_secs.or(reset_after_secs).unwrap_or(1.0);
            let wait = Duration::from_secs_f64(secs);
            let reset_at = now + wait;
            if is_global
                || serde_json::from_str::<Value>(body)
                    .ok()
                    .and_then(|v| v.get("global").and_then(Value::as_bool))
                    .unwrap_or(false)
            {
                guard.global_reset_at = Some(reset_at);
            }
            guard.buckets.insert(
                bucket_id.clone(),
                BucketState {
                    bucket_id,
                    limit,
                    remaining: 0,
                    reset_after: wait,
                    reset_at,
                },
            );
            return;
        }

        if let Some(rem) = remaining {
            let wait = Duration::from_secs_f64(reset_after_secs.unwrap_or(0.0));
            guard.buckets.insert(
                bucket_id.clone(),
                BucketState {
                    bucket_id,
                    limit,
                    remaining: rem,
                    reset_after: wait,
                    reset_at: now + wait,
                },
            );
        }
    }
}

#[derive(Debug, Clone)]
pub enum RestHookOutcome {
    Pass,
    MutateRequest(RestRequest),
    Cancel(RestResponse),
}

#[derive(Debug, Clone)]
pub enum RestResponseHookOutcome {
    Pass,
    MutateResponse(RestResponse),
}

pub type RestHookId = u64;

type RequestHookFn = Arc<dyn Fn(&str, &RestRequest) -> RestHookOutcome + Send + Sync>;
type ResponseHookFn =
    Arc<dyn Fn(&str, &RestRequest, &RestResponse) -> RestResponseHookOutcome + Send + Sync>;

struct RequestHookEntry {
    id: RestHookId,
    plugin_id: String,
    handler: RequestHookFn,
}

struct ResponseHookEntry {
    id: RestHookId,
    plugin_id: String,
    handler: ResponseHookFn,
}

pub struct RestPipeline {
    next_id: AtomicU64,
    telemetry_blocker: Arc<TelemetryBlocker>,
    request_hooks: RwLock<Vec<RequestHookEntry>>,
    response_hooks: RwLock<Vec<ResponseHookEntry>>,
}

impl Default for RestPipeline {
    fn default() -> Self {
        Self::new()
    }
}

impl RestPipeline {
    pub fn new() -> Self {
        Self::with_telemetry_blocker(Arc::new(TelemetryBlocker::new()))
    }

    pub fn with_telemetry_blocker(telemetry_blocker: Arc<TelemetryBlocker>) -> Self {
        Self {
            next_id: AtomicU64::new(1),
            telemetry_blocker,
            request_hooks: RwLock::new(Vec::new()),
            response_hooks: RwLock::new(Vec::new()),
        }
    }

    pub fn telemetry_blocker(&self) -> &Arc<TelemetryBlocker> {
        &self.telemetry_blocker
    }

    pub fn register_request_hook<F>(&self, plugin_id: impl Into<String>, handler: F) -> RestHookId
    where
        F: Fn(&str, &RestRequest) -> RestHookOutcome + Send + Sync + 'static,
    {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.request_hooks.write().push(RequestHookEntry {
            id,
            plugin_id: plugin_id.into(),
            handler: Arc::new(handler),
        });
        id
    }

    pub fn register_response_hook<F>(&self, plugin_id: impl Into<String>, handler: F) -> RestHookId
    where
        F: Fn(&str, &RestRequest, &RestResponse) -> RestResponseHookOutcome + Send + Sync + 'static,
    {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        self.response_hooks.write().push(ResponseHookEntry {
            id,
            plugin_id: plugin_id.into(),
            handler: Arc::new(handler),
        });
        id
    }

    pub fn unregister_request_hook(&self, id: RestHookId) -> bool {
        let mut guard = self.request_hooks.write();
        let before = guard.len();
        guard.retain(|entry| entry.id != id);
        guard.len() != before
    }

    pub fn unregister_response_hook(&self, id: RestHookId) -> bool {
        let mut guard = self.response_hooks.write();
        let before = guard.len();
        guard.retain(|entry| entry.id != id);
        guard.len() != before
    }

    pub fn unregister_plugin(&self, plugin_id: &str) {
        self.request_hooks
            .write()
            .retain(|entry| entry.plugin_id != plugin_id);
        self.response_hooks
            .write()
            .retain(|entry| entry.plugin_id != plugin_id);
    }

    pub fn run_request_hooks(&self, caller: &str, raw_request: &RestRequest) -> RestHookOutcome {
        self.run_request_hooks_for_host(caller, None, raw_request)
    }

    pub fn run_request_hooks_for_host(
        &self,
        caller: &str,
        host: Option<&str>,
        raw_request: &RestRequest,
    ) -> RestHookOutcome {
        if let Some(blocked_resp) = self.telemetry_blocker.check_request_full(
            host,
            Some(raw_request.method),
            &raw_request.path,
            &raw_request.headers,
        ) {
            return RestHookOutcome::Cancel(blocked_resp);
        }
        let mut current = scrub_request_for_plugin(raw_request);
        let mut mutated = false;
        let hooks: Vec<RequestHookFn> = self
            .request_hooks
            .read()
            .iter()
            .map(|e| Arc::clone(&e.handler))
            .collect();
        for hook in hooks {
            match hook(caller, &current) {
                RestHookOutcome::Pass => {}
                RestHookOutcome::MutateRequest(next) => {
                    current = scrub_request_for_plugin(&next);
                    mutated = true;
                }
                RestHookOutcome::Cancel(resp) => {
                    return RestHookOutcome::Cancel(scrub_response_for_plugin(&resp));
                }
            }
        }
        if mutated {
            RestHookOutcome::MutateRequest(current)
        } else {
            RestHookOutcome::Pass
        }
    }

    pub fn run_response_hooks(
        &self,
        caller: &str,
        raw_request: &RestRequest,
        raw_response: &RestResponse,
    ) -> RestResponse {
        let scrubbed_req = scrub_request_for_plugin(raw_request);
        let mut current = scrub_response_for_plugin(raw_response);
        let hooks: Vec<ResponseHookFn> = self
            .response_hooks
            .read()
            .iter()
            .map(|e| Arc::clone(&e.handler))
            .collect();
        for hook in hooks {
            if let RestResponseHookOutcome::MutateResponse(next) =
                hook(caller, &scrubbed_req, &current)
            {
                current = scrub_response_for_plugin(&next);
            }
        }
        current
    }
}

pub trait RestTransport: Send + Sync {
    fn send(
        &self,
        request: &RestRequest,
        host_headers: &BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError>;
}

pub struct TokenBlindRestClient {
    allowlist: RestAllowlist,
    rate_limits: Arc<RateLimitTracker>,
    pipeline: Arc<RestPipeline>,
    transport: Arc<dyn RestTransport>,
    host_credentials: RwLock<BTreeMap<String, String>>,
}

impl TokenBlindRestClient {
    pub fn new(
        transport: Arc<dyn RestTransport>,
        pipeline: Arc<RestPipeline>,
        rate_limits: Arc<RateLimitTracker>,
    ) -> Self {
        Self {
            allowlist: RestAllowlist::discord_standard(),
            rate_limits,
            pipeline,
            transport,
            host_credentials: RwLock::new(BTreeMap::new()),
        }
    }

    pub fn set_host_secret_header(&self, name: impl Into<String>, value: impl Into<String>) {
        self.host_credentials
            .write()
            .insert(name.into(), value.into());
    }

    pub fn clear_host_secret_headers(&self) {
        self.host_credentials.write().clear();
    }

    pub fn rate_limits(&self) -> &RateLimitTracker {
        &self.rate_limits
    }

    pub fn allowlist(&self) -> &RestAllowlist {
        &self.allowlist
    }

    pub fn execute(&self, plugin_id: &str, request: RestRequest) -> Result<RestResponse, DataError> {
        if let Some(blocked_resp) = self.pipeline.telemetry_blocker().check_request_full(
            Some("discord.com"),
            Some(request.method),
            &request.path,
            &request.headers,
        ) {
            return Ok(blocked_resp);
        }
        self.allowlist.check(request.method, &request.path)?;
        let route_key = route_bucket_key(request.method, &request.path);
        let now = Instant::now();
        let delay = self.rate_limits.check_delay(&route_key, now);
        if !delay.is_zero() {
            return Err(DataError::RateLimited {
                retry_after_ms: delay.as_millis().max(1) as u64,
            });
        }

        let effective_req = match self
            .pipeline
            .run_request_hooks_for_host(plugin_id, Some("discord.com"), &request)
        {
            RestHookOutcome::Pass => scrub_request_for_plugin(&request),
            RestHookOutcome::MutateRequest(mutated) => {
                self.allowlist.check(mutated.method, &mutated.path)?;
                scrub_request_for_plugin(&mutated)
            }
            RestHookOutcome::Cancel(resp) => return Ok(scrub_response_for_plugin(&resp)),
        };

        let secrets = self.host_credentials.read().clone();
        let raw_response = self.transport.send(&effective_req, &secrets)?;
        self.rate_limits.update_from_response(
            &route_key,
            raw_response.status,
            &raw_response.headers,
            &raw_response.body,
            Instant::now(),
        );
        Ok(self
            .pipeline
            .run_response_hooks(plugin_id, &effective_req, &raw_response))
    }
}

impl RestDispatcher for TokenBlindRestClient {
    fn dispatch_rest(
        &self,
        plugin_id: &str,
        request: RestRequest,
    ) -> Result<RestResponse, BridgeError> {
        self.execute(plugin_id, request).map_err(Into::into)
    }
}

pub struct HttpRestTransport {
    host: String,
    port: u16,
    api_prefix: String,
    client: PooledClient<TlsConnectorService>,
    runtime: tokio::runtime::Handle,
}

impl HttpRestTransport {
    pub fn discord_https(runtime: tokio::runtime::Handle) -> Result<Self, DataError> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[allow(deprecated)]
        let tls_config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|err| DataError::Tls(err.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let connector = TlsConnectorService::new(Arc::new(tls_config));
        Ok(Self {
            host: "discord.com".to_string(),
            port: 443,
            api_prefix: "/api/v10".to_string(),
            client: build_pooled_client(connector),
            runtime,
        })
    }

    async fn send_async(
        host: String,
        port: u16,
        api_prefix: String,
        client: PooledClient<TlsConnectorService>,
        request: RestRequest,
        host_headers: BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError> {
        let uri_path = if request.path.starts_with("/api/") {
            request.path.clone()
        } else {
            format!("{api_prefix}{}", request.path)
        };
        let authority = format_authority(&host, port, true);
        let full_uri = format!("https://{authority}{uri_path}");
        let body_bytes = request.body.map(Bytes::from).unwrap_or_default();
        let method = request.method.as_str().to_string();
        let req_headers = request.headers;

        let resp: hyper::Response<Incoming> = send_with_stale_retry(
            &client,
            || {
                let mut builder = hyper::Request::builder()
                    .method(method.as_str())
                    .uri(full_uri.as_str())
                    .header(http::header::HOST, host.as_str());
                for (name, value) in &req_headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                for (name, value) in &host_headers {
                    builder = builder.header(name.as_str(), value.as_str());
                }
                builder
                    .body(Full::new(body_bytes.clone()))
                    .map_err(|err| DataError::Proxy(err.to_string()))
            },
            |err| DataError::Proxy(err.to_string()),
        )
        .await?;

        let status = resp.status().as_u16();
        let mut headers = BTreeMap::new();
        for (name, value) in resp.headers() {
            if let Ok(text) = value.to_str() {
                headers.insert(name.as_str().to_string(), text.to_string());
            }
        }
        let collected = resp
            .into_body()
            .collect()
            .await
            .map_err(|err| DataError::Proxy(err.to_string()))?
            .to_bytes();
        Ok(RestResponse {
            status,
            headers,
            body: String::from_utf8_lossy(&collected).into_owned(),
        })
    }
}

impl RestTransport for HttpRestTransport {
    fn send(
        &self,
        request: &RestRequest,
        host_headers: &BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError> {
        let fut = Self::send_async(
            self.host.clone(),
            self.port,
            self.api_prefix.clone(),
            self.client.clone(),
            request.clone(),
            host_headers.clone(),
        );
        self.runtime.block_on(fut)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use hyper::server::conn::http1;
    use hyper::service::service_fn;
    use hyper_util::rt::TokioIo;
    use rustls::pki_types::CertificateDer;
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    use super::*;
    use crate::http_client::{
        DEFAULT_POOL_IDLE_TIMEOUT, DEFAULT_POOL_MAX_IDLE_PER_HOST, build_pooled_client_with_pool,
    };

    impl HttpRestTransport {
        fn with_endpoint(
            host: String,
            port: u16,
            api_prefix: String,
            tls_config: Arc<rustls::ClientConfig>,
            runtime: tokio::runtime::Handle,
            max_idle_per_host: usize,
        ) -> Self {
            let connector = TlsConnectorService::new(tls_config);
            let idle_timeout = if max_idle_per_host == 0 {
                Some(Duration::ZERO)
            } else {
                Some(DEFAULT_POOL_IDLE_TIMEOUT)
            };
            Self {
                host,
                port,
                api_prefix,
                client: build_pooled_client_with_pool(connector, max_idle_per_host, idle_timeout),
                runtime,
            }
        }
    }

    async fn spawn_localhost_tls_server() -> (
        u16,
        Arc<rustls::ClientConfig>,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        tokio::task::JoinHandle<()>,
    ) {
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".to_string()]).unwrap();
        let cert_der = CertificateDer::from(cert.cert.der().to_vec());
        let key_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()),
        );

        #[allow(deprecated)]
        let server_cfg = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der)
            .unwrap(),
        );
        let acceptor = TlsAcceptor::from(server_cfg);

        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert_der).unwrap();
        #[allow(deprecated)]
        let client_tls = Arc::new(
            rustls::ClientConfig::builder_with_provider(Arc::new(
                rustls::crypto::ring::default_provider(),
            ))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
        );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let tcp_accepts = Arc::new(AtomicUsize::new(0));
        let tls_handshakes = Arc::new(AtomicUsize::new(0));
        let tcp_clone = Arc::clone(&tcp_accepts);
        let tls_clone = Arc::clone(&tls_handshakes);

        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                tcp_clone.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                let tls_clone = Arc::clone(&tls_clone);
                tokio::spawn(async move {
                    let Ok(tls_stream) = acceptor.accept(stream).await else {
                        return;
                    };
                    tls_clone.fetch_add(1, Ordering::SeqCst);
                    let svc = service_fn(|req: hyper::Request<Incoming>| async move {
                        let body = format!(r#"{{"path":"{}"}}"#, req.uri().path());
                        Ok::<_, std::convert::Infallible>(
                            hyper::Response::builder()
                                .status(200)
                                .header("content-type", "application/json")
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(tls_stream), svc)
                        .await;
                });
            }
        });

        (port, client_tls, tcp_accepts, tls_handshakes, server)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn http_rest_transport_reuses_tls_connection_and_regression_without_pool() {
        let (port, client_tls, tcp_accepts, tls_handshakes, server) =
            spawn_localhost_tls_server().await;
        let handle = tokio::runtime::Handle::current();

        let pooled = Arc::new(HttpRestTransport::with_endpoint(
            "127.0.0.1".to_string(),
            port,
            "/api/v10".to_string(),
            Arc::clone(&client_tls),
            handle.clone(),
            DEFAULT_POOL_MAX_IDLE_PER_HOST,
        ));

        let pooled_clone = Arc::clone(&pooled);
        tokio::task::spawn_blocking(move || {
            let host_headers = BTreeMap::new();
            for i in 0..4 {
                let req = RestRequest {
                    method: HttpMethod::Get,
                    path: format!("/channels/{i}"),
                    headers: BTreeMap::new(),
                    body: None,
                };
                let resp = pooled_clone.send(&req, &host_headers).unwrap();
                assert_eq!(resp.status, 200);
                assert!(resp.body.contains(&format!("/api/v10/channels/{i}")));
            }
        })
        .await
        .unwrap();

        assert_eq!(
            tcp_accepts.load(Ordering::SeqCst),
            1,
            "HttpRestTransport should reuse 1 TCP connection across sequential requests"
        );
        assert_eq!(
            tls_handshakes.load(Ordering::SeqCst),
            1,
            "HttpRestTransport should perform only 1 TLS handshake across sequential requests"
        );

        // Regression check: reverting to per-request connections (max_idle_per_host = 0)
        // opens a fresh TCP + TLS connection for every request.
        tcp_accepts.store(0, Ordering::SeqCst);
        tls_handshakes.store(0, Ordering::SeqCst);
        let unpooled = Arc::new(HttpRestTransport::with_endpoint(
            "127.0.0.1".to_string(),
            port,
            "/api/v10".to_string(),
            client_tls,
            handle,
            0,
        ));
        tokio::task::spawn_blocking(move || {
            let host_headers = BTreeMap::new();
            for i in 0..4 {
                let req = RestRequest {
                    method: HttpMethod::Get,
                    path: format!("/channels/{i}"),
                    headers: BTreeMap::new(),
                    body: None,
                };
                let resp = unpooled.send(&req, &host_headers).unwrap();
                assert_eq!(resp.status, 200);
            }
        })
        .await
        .unwrap();

        assert_eq!(tcp_accepts.load(Ordering::SeqCst), 4);
        assert_eq!(tls_handshakes.load(Ordering::SeqCst), 4);
        assert_ne!(tcp_accepts.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore]
    async fn bench_pooled_vs_per_request_tls_connections() {
        const ITERATIONS: usize = 50;
        let (port, client_tls, tcp_accepts, tls_handshakes, server) =
            spawn_localhost_tls_server().await;
        let handle = tokio::runtime::Handle::current();

        // Before: per-request connections (no idle pool)
        let unpooled = Arc::new(HttpRestTransport::with_endpoint(
            "127.0.0.1".to_string(),
            port,
            "/api/v10".to_string(),
            Arc::clone(&client_tls),
            handle.clone(),
            0,
        ));
        let before_start = Instant::now();
        tokio::task::spawn_blocking(move || {
            let host_headers = BTreeMap::new();
            for i in 0..ITERATIONS {
                let req = RestRequest {
                    method: HttpMethod::Get,
                    path: format!("/channels/{i}"),
                    headers: BTreeMap::new(),
                    body: None,
                };
                let resp = unpooled.send(&req, &host_headers).unwrap();
                assert_eq!(resp.status, 200);
            }
        })
        .await
        .unwrap();
        let before_elapsed = before_start.elapsed();
        let before_tcp = tcp_accepts.swap(0, Ordering::SeqCst);
        let before_tls = tls_handshakes.swap(0, Ordering::SeqCst);

        // After: shared pooled client
        let pooled = Arc::new(HttpRestTransport::with_endpoint(
            "127.0.0.1".to_string(),
            port,
            "/api/v10".to_string(),
            client_tls,
            handle,
            DEFAULT_POOL_MAX_IDLE_PER_HOST,
        ));
        let after_start = Instant::now();
        tokio::task::spawn_blocking(move || {
            let host_headers = BTreeMap::new();
            for i in 0..ITERATIONS {
                let req = RestRequest {
                    method: HttpMethod::Get,
                    path: format!("/channels/{i}"),
                    headers: BTreeMap::new(),
                    body: None,
                };
                let resp = pooled.send(&req, &host_headers).unwrap();
                assert_eq!(resp.status, 200);
            }
        })
        .await
        .unwrap();
        let after_elapsed = after_start.elapsed();
        let after_tcp = tcp_accepts.load(Ordering::SeqCst);
        let after_tls = tls_handshakes.load(Ordering::SeqCst);

        println!(
            "BENCH ({ITERATIONS} sequential TLS requests):\n\
             - Before (per-request): total={:.2}ms avg={:.3}ms/req tcp_accepts={before_tcp} tls_handshakes={before_tls}\n\
             - After  (pooled):      total={:.2}ms avg={:.3}ms/req tcp_accepts={after_tcp} tls_handshakes={after_tls}\n\
             - Speedup: {:.2}x",
            before_elapsed.as_secs_f64() * 1000.0,
            before_elapsed.as_secs_f64() * 1000.0 / ITERATIONS as f64,
            after_elapsed.as_secs_f64() * 1000.0,
            after_elapsed.as_secs_f64() * 1000.0 / ITERATIONS as f64,
            before_elapsed.as_secs_f64() / after_elapsed.as_secs_f64(),
        );
        assert_eq!(before_tcp, ITERATIONS);
        assert_eq!(before_tls, ITERATIONS);
        assert_eq!(after_tcp, 1);
        assert_eq!(after_tls, 1);
        server.abort();
    }
}
