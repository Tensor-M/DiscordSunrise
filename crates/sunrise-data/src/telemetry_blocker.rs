use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use parking_lot::RwLock;
use regex::Regex;
use sunrise_abi::{HttpMethod, RestResponse};

pub const BLOCKED_TELEMETRY_HOSTS: &[&str] = &[
    "sentry.io",
    "datadog.discord.tools",
    "api.lab.amplitude.com",
    "crash-reporting.discord.com",
    "error-reporting.discord.com",
    "telemetry.discord.com",
    "analytics.discord.com",
];

pub const BLOCKED_TELEMETRY_PATH_PREFIXES: &[&str] = &[
    "/science",
    "/beaker",
    "/track",
    "/metrics",
    "/telemetry",
    "/client-telemetry",
    "/error-reporting",
    "/error-reporting-service",
    "/crash-report",
    "/crash-reports",
    "/crashpad",
    "/minidump",
    "/sentry/events",
    "/sentry",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockedCategory {
    Science,
    Metrics,
    CrashReport,
    Sentry,
    Telemetry,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TelemetryBlockStats {
    pub enabled: bool,
    pub total: u64,
    pub science: u64,
    pub metrics: u64,
    pub crash_reports: u64,
    pub sentry: u64,
    pub other: u64,
}

fn normalize_dns_host(host: &str) -> String {
    let trimmed = host.trim();
    let stripped = if trimmed.ends_with("..") {
        trimmed
    } else {
        trimmed.strip_suffix('.').unwrap_or(trimmed)
    };
    stripped.to_ascii_lowercase()
}

pub struct TelemetryBlocker {
    enabled: AtomicBool,
    total: AtomicU64,
    science: AtomicU64,
    metrics: AtomicU64,
    crash_reports: AtomicU64,
    sentry: AtomicU64,
    other: AtomicU64,
    extra_hosts: RwLock<Vec<String>>,
    extra_path_prefixes: RwLock<Vec<String>>,
    api_version_re: Regex,
    sentry_ingest_path_re: Regex,
    guild_analytics_re: Regex,
}

impl Default for TelemetryBlocker {
    fn default() -> Self {
        Self::new()
    }
}

impl TelemetryBlocker {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(true),
            total: AtomicU64::new(0),
            science: AtomicU64::new(0),
            metrics: AtomicU64::new(0),
            crash_reports: AtomicU64::new(0),
            sentry: AtomicU64::new(0),
            other: AtomicU64::new(0),
            extra_hosts: RwLock::new(Vec::new()),
            extra_path_prefixes: RwLock::new(Vec::new()),
            api_version_re: Regex::new(r"^/api/v[0-9]+(/.*)$").expect("static api prefix regex"),
            sentry_ingest_path_re: Regex::new(r"^/api/[^/]+/(minidump|envelope)(/.*)?$")
                .expect("static sentry ingest regex"),
            guild_analytics_re: Regex::new(r"^/guilds/[^/]+/analytics(/.*)?$")
                .expect("static guild analytics regex"),
        }
    }

    pub fn disabled() -> Self {
        let blocker = Self::new();
        blocker.set_enabled(false);
        blocker
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Release);
    }

    pub fn add_blocked_host(&self, host: impl Into<String>) {
        let norm = normalize_dns_host(&host.into());
        if !norm.is_empty() {
            self.extra_hosts.write().push(norm);
        }
    }

    pub fn add_blocked_path_prefix(&self, prefix: impl Into<String>) {
        let mut norm = prefix.into().trim().to_ascii_lowercase();
        if !norm.starts_with('/') {
            norm.insert(0, '/');
        }
        if norm.len() > 1 {
            self.extra_path_prefixes.write().push(norm);
        }
    }

    pub fn stats(&self) -> TelemetryBlockStats {
        TelemetryBlockStats {
            enabled: self.is_enabled(),
            total: self.total.load(Ordering::Relaxed),
            science: self.science.load(Ordering::Relaxed),
            metrics: self.metrics.load(Ordering::Relaxed),
            crash_reports: self.crash_reports.load(Ordering::Relaxed),
            sentry: self.sentry.load(Ordering::Relaxed),
            other: self.other.load(Ordering::Relaxed),
        }
    }

    pub fn classify_host(&self, raw_host: &str) -> Option<BlockedCategory> {
        let host = normalize_dns_host(raw_host);
        if host.is_empty() {
            return None;
        }
        for candidate in BLOCKED_TELEMETRY_HOSTS {
            if host_matches(&host, candidate) {
                return Some(categorize_host(&host));
            }
        }
        for candidate in self.extra_hosts.read().iter() {
            if host_matches(&host, candidate) {
                return Some(categorize_host(&host));
            }
        }
        None
    }

    pub fn classify_headers(&self, headers: &BTreeMap<String, String>) -> Option<BlockedCategory> {
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("sentry-auth")
                || name.eq_ignore_ascii_case("x-sentry-auth")
            {
                return Some(BlockedCategory::Sentry);
            }
            if name.eq_ignore_ascii_case("content-type")
                && value
                    .to_ascii_lowercase()
                    .contains("application/x-sentry-envelope")
            {
                return Some(BlockedCategory::Sentry);
            }
        }
        None
    }

    pub fn classify_path(&self, raw_path: &str) -> Option<BlockedCategory> {
        self.classify_method_and_path(None, raw_path)
    }

    pub fn classify_method_and_path(
        &self,
        method: Option<HttpMethod>,
        raw_path: &str,
    ) -> Option<BlockedCategory> {
        let trimmed = raw_path.trim();
        let without_query = trimmed.split('?').next().unwrap_or(trimmed);
        let without_frag = without_query.split('#').next().unwrap_or(without_query);
        let lower = without_frag.to_ascii_lowercase();

        if let Some(caps) = self.sentry_ingest_path_re.captures(&lower) {
            let sub = caps.get(1).map(|m| m.as_str()).unwrap_or("");
            if sub == "minidump" {
                return Some(BlockedCategory::CrashReport);
            }
            return Some(BlockedCategory::Sentry);
        }

        let normalized = if let Some(caps) = self.api_version_re.captures(&lower) {
            caps.get(1).map(|m| m.as_str()).unwrap_or("/")
        } else {
            lower.as_str()
        };

        if normalized == "/client-integrity" || normalized.starts_with("/client-integrity/") {
            return None;
        }

        if self.guild_analytics_re.is_match(normalized) {
            return match method {
                Some(HttpMethod::Post) | Some(HttpMethod::Put) => Some(BlockedCategory::Science),
                _ => None,
            };
        }

        for prefix in BLOCKED_TELEMETRY_PATH_PREFIXES {
            if path_matches_prefix(normalized, prefix) {
                return Some(categorize_path(normalized));
            }
        }
        for prefix in self.extra_path_prefixes.read().iter() {
            if path_matches_prefix(normalized, prefix) {
                return Some(categorize_path(normalized));
            }
        }
        None
    }

    pub fn check_connect_host(&self, host: &str) -> Option<BlockedCategory> {
        if !self.is_enabled() {
            return None;
        }
        let category = self.classify_host(host)?;
        self.record(category);
        Some(category)
    }

    pub fn check_request(&self, host: Option<&str>, raw_path: &str) -> Option<RestResponse> {
        let empty = BTreeMap::new();
        self.check_request_full(host, None, raw_path, &empty)
    }

    pub fn check_request_full(
        &self,
        host: Option<&str>,
        method: Option<HttpMethod>,
        raw_path: &str,
        headers: &BTreeMap<String, String>,
    ) -> Option<RestResponse> {
        if !self.is_enabled() {
            return None;
        }
        let category = host
            .and_then(|h| self.classify_host(h))
            .or_else(|| self.classify_headers(headers))
            .or_else(|| self.classify_method_and_path(method, raw_path))?;
        self.record(category);
        Some(synthetic_response(category, raw_path))
    }

    fn record(&self, category: BlockedCategory) {
        self.total.fetch_add(1, Ordering::Relaxed);
        match category {
            BlockedCategory::Science => {
                self.science.fetch_add(1, Ordering::Relaxed);
            }
            BlockedCategory::Metrics => {
                self.metrics.fetch_add(1, Ordering::Relaxed);
            }
            BlockedCategory::CrashReport => {
                self.crash_reports.fetch_add(1, Ordering::Relaxed);
            }
            BlockedCategory::Sentry => {
                self.sentry.fetch_add(1, Ordering::Relaxed);
            }
            BlockedCategory::Telemetry => {
                self.other.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

fn host_matches(host: &str, pattern: &str) -> bool {
    host == pattern || host.ends_with(&format!(".{pattern}"))
}

fn path_matches_prefix(path: &str, prefix: &str) -> bool {
    if path == prefix {
        return true;
    }
    if let Some(rest) = path.strip_prefix(prefix) {
        return rest.starts_with('/') || rest.starts_with('-') || rest.starts_with('_');
    }
    false
}

fn categorize_host(host: &str) -> BlockedCategory {
    if host.contains("sentry") {
        BlockedCategory::Sentry
    } else if host.contains("crash") || host.contains("error-reporting") {
        BlockedCategory::CrashReport
    } else if host.contains("metric") {
        BlockedCategory::Metrics
    } else {
        BlockedCategory::Telemetry
    }
}

fn categorize_path(path: &str) -> BlockedCategory {
    if ["/science", "/beaker", "/track"]
        .iter()
        .any(|prefix| path.starts_with(prefix))
    {
        BlockedCategory::Science
    } else if path.starts_with("/metrics") {
        BlockedCategory::Metrics
    } else if path.starts_with("/sentry") || path.contains("/envelope") {
        BlockedCategory::Sentry
    } else if path.starts_with("/crash")
        || path.starts_with("/minidump")
        || path.starts_with("/error-reporting")
    {
        BlockedCategory::CrashReport
    } else {
        BlockedCategory::Telemetry
    }
}

fn synthetic_response(category: BlockedCategory, raw_path: &str) -> RestResponse {
    let mut headers = BTreeMap::new();
    headers.insert("x-sunrise-blocked".to_string(), "telemetry".to_string());
    let lower_path = raw_path.to_ascii_lowercase();
    let is_sentry_json = matches!(category, BlockedCategory::Sentry)
        || lower_path.contains("/minidump")
        || lower_path.contains("/envelope")
        || lower_path.contains("/sentry/events");
    if is_sentry_json {
        headers.insert("content-type".to_string(), "application/json".to_string());
        RestResponse {
            status: 200,
            headers,
            body: "{}".to_string(),
        }
    } else {
        RestResponse {
            status: 204,
            headers,
            body: String::new(),
        }
    }
}
