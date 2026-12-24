use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::net::{IpAddr, SocketAddr};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use http::Uri;
use http_body_util::{BodyExt, Empty};
use hyper::body::{Bytes, Incoming};
use hyper_util::rt::TokioIo;
use parking_lot::RwLock;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::error::DataError;
use crate::storage::{atomic_write_file, validate_segment};

pub const MARKETPLACE_SCHEMA_VERSION: u32 = 1;
pub const INSTALLED_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_DOWNLOAD_BYTES: usize = 8 * 1024 * 1024;
const MAX_ADDRESSES: usize = 5;
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 15;
pub const DEFAULT_SUNRISE_VERSION: &str = env!("CARGO_PKG_VERSION");
/// The catalog that GitHub Actions builds from the plugins on the main branch.
pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/Tensor-M/DiscordSunrise/catalog/index.json";

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MarketplaceCategory {
    Privacy,
    Utility,
    Chat,
    Appearance,
}

impl MarketplaceCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Privacy => "Privacy",
            Self::Utility => "Utility",
            Self::Chat => "Chat",
            Self::Appearance => "Appearance",
        }
    }

    pub const ALL: &'static [MarketplaceCategory] = &[
        Self::Privacy,
        Self::Utility,
        Self::Chat,
        Self::Appearance,
    ];
}

impl fmt::Display for MarketplaceCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MarketplaceCategory {
    type Err = DataError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "privacy" => Ok(Self::Privacy),
            "utility" => Ok(Self::Utility),
            "chat" => Ok(Self::Chat),
            "appearance" => Ok(Self::Appearance),
            other => Err(DataError::InvalidArgument(format!(
                "unknown marketplace category: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceAuthor {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceAsset {
    pub path: String,
    pub sha256: String,
    #[serde(default)]
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub authors: Vec<MarketplaceAuthor>,
    pub description: String,
    #[serde(default)]
    pub readme_markdown: String,
    pub category: MarketplaceCategory,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub subscribed_events: Vec<String>,
    pub sha256: String,
    #[serde(default)]
    pub discord_server: Option<String>,
    pub bundle_path_or_url: String,
    #[serde(default)]
    pub assets: Vec<MarketplaceAsset>,
    #[serde(default)]
    pub min_sunrise_version: String,
    /// Where the plugin's code is in the repository.
    #[serde(default)]
    pub source_path: String,
}

impl MarketplaceEntry {
    pub fn display_authors(&self) -> Vec<MarketplaceAuthor> {
        if !self.authors.is_empty() {
            return self.authors.clone();
        }
        let trimmed = self.author.trim();
        if trimmed.is_empty() {
            Vec::new()
        } else {
            vec![MarketplaceAuthor {
                name: trimmed.to_owned(),
                role: None,
            }]
        }
    }
}

/// The checked files of a plugin that is not installed yet.
#[derive(Clone, PartialEq, Eq)]
pub struct MarketplacePackage {
    entry: MarketplaceEntry,
    bundle: Vec<u8>,
    assets: Vec<(PathBuf, Vec<u8>)>,
}

impl std::fmt::Debug for MarketplacePackage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MarketplacePackage")
            .field("id", &self.entry.id)
            .field("version", &self.entry.version)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceIndex {
    pub schema_version: u32,
    pub registry_name: String,
    pub plugins: Vec<MarketplaceEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledPluginRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    pub sha256: String,
    pub installed_dir: String,
    pub entry: String,
    #[serde(default)]
    pub assets: Vec<String>,
    #[serde(default)]
    pub asset_sha256: BTreeMap<String, String>,
    pub installed_at_unix: u64,
    #[serde(default)]
    pub source_registry: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledRegistry {
    pub schema_version: u32,
    #[serde(default)]
    pub plugins: BTreeMap<String, InstalledPluginRecord>,
}

impl Default for InstalledRegistry {
    fn default() -> Self {
        Self {
            schema_version: INSTALLED_SCHEMA_VERSION,
            plugins: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledPluginPackage {
    pub record: InstalledPluginRecord,
    pub entry_path: PathBuf,
    pub manifest_path: PathBuf,
    pub asset_paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketplaceSource {
    Remote,
    /// What the registry said last time.
    Saved,
    /// The catalog that came with Sunrise.
    Local,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PluginDiskManifest {
    id: String,
    name: String,
    version: String,
    description: String,
    #[serde(default)]
    readme_markdown: String,
    authors: Vec<String>,
    #[serde(default)]
    author_profiles: Vec<MarketplaceAuthor>,
    permissions: Vec<String>,
    subscribed_events: Vec<String>,
    entry: String,
    sha256: String,
    #[serde(default)]
    discord_server: Option<String>,
    #[serde(default)]
    assets: Vec<String>,
    #[serde(default)]
    min_sunrise_version: String,
}

#[derive(Clone)]
pub struct MarketplaceConfig {
    pub data_dir: PathBuf,
    pub local_catalog_dir: Option<PathBuf>,
    pub registry_url: Option<String>,
    pub sunrise_version: String,
    pub max_download_bytes: usize,
    pub request_timeout: Duration,
    pub allow_loopback_http: bool,
    pub allowed_hosts: Vec<String>,
    pub tls_config: Option<Arc<rustls::ClientConfig>>,
}

impl MarketplaceConfig {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            local_catalog_dir: None,
            registry_url: None,
            sunrise_version: DEFAULT_SUNRISE_VERSION.to_owned(),
            max_download_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
            request_timeout: Duration::from_secs(DEFAULT_REQUEST_TIMEOUT_SECS),
            allow_loopback_http: false,
            allowed_hosts: Vec::new(),
            tls_config: None,
        }
    }
}

#[derive(Clone)]
pub struct DownloadOptions {
    pub max_bytes: usize,
    pub timeout: Duration,
    pub allow_loopback_http: bool,
    pub allowed_redirect_hosts: Vec<String>,
    pub tls_config: Option<Arc<rustls::ClientConfig>>,
}

impl DownloadOptions {
    pub fn new(max_bytes: usize, timeout: Duration) -> Self {
        Self {
            max_bytes,
            timeout,
            allow_loopback_http: false,
            allowed_redirect_hosts: Vec::new(),
            tls_config: None,
        }
    }
}

struct Catalog {
    index: Arc<MarketplaceIndex>,
    source: MarketplaceSource,
}

enum Reply {
    Body(Vec<u8>),
    Moved(String),
}

#[derive(Clone)]
struct ParsedUrl {
    scheme: String,
    host: String,
    port: u16,
    path_and_query: String,
    is_https: bool,
}

pub fn download(url: &str, max_bytes: usize, timeout: Duration) -> Result<Vec<u8>, DataError> {
    download_with_options(url, &DownloadOptions::new(max_bytes, timeout))
}

pub fn download_with_options(url: &str, options: &DownloadOptions) -> Result<Vec<u8>, DataError> {
    let tls_config = match &options.tls_config {
        Some(cfg) => Arc::clone(cfg),
        None => default_tls_config()?,
    };
    let url = url.to_owned();
    let max_bytes = options.max_bytes;
    let timeout = options.timeout;
    let allow_loopback_http = options.allow_loopback_http;
    let allowed_redirect_hosts = options.allowed_redirect_hosts.clone();
    let fut = MarketplaceClient::http_get_bytes(
        url,
        tls_config,
        max_bytes,
        timeout,
        allow_loopback_http,
        allowed_redirect_hosts,
    );
    if tokio::runtime::Handle::try_current().is_ok() {
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            runtime.block_on(fut)
        })
        .join()
        .map_err(|_| DataError::Proxy("download worker panicked".to_owned()))?
    } else {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        runtime.block_on(fut)
    }
}

pub struct MarketplaceClient {
    data_dir: PathBuf,
    local_catalog_dir: PathBuf,
    installed_root: PathBuf,
    sunrise_version: String,
    max_download_bytes: usize,
    request_timeout: Duration,
    allow_loopback_http: bool,
    allowed_hosts: Vec<String>,
    tls_config: Arc<rustls::ClientConfig>,
    runtime: Option<tokio::runtime::Handle>,
    registry_url: Option<String>,
    registry_origin: Option<ParsedUrl>,
    catalog: RwLock<Option<Catalog>>,
    installed_registry: RwLock<Option<InstalledRegistry>>,
}

pub(crate) fn default_tls_config() -> Result<Arc<rustls::ClientConfig>, DataError> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    #[allow(deprecated)]
    let cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|err| DataError::Tls(err.to_string()))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(Arc::new(cfg))
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn compute_sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    hex::encode(digest)
}

pub fn parse_sha256_hex(hex_str: &str) -> Result<[u8; 32], DataError> {
    let trimmed = hex_str.trim();
    let decoded = hex::decode(trimmed)
        .map_err(|err| DataError::InvalidArgument(format!("invalid sha256 hex: {err}")))?;
    decoded
        .try_into()
        .map_err(|_| DataError::InvalidArgument("sha256 digest must be 32 bytes".to_owned()))
}

pub fn verify_sha256_hex(bytes: &[u8], expected_hex: &str) -> Result<(), DataError> {
    let expected = parse_sha256_hex(expected_hex)?;
    let actual: [u8; 32] = Sha256::digest(bytes).into();
    let mut diff = 0u8;
    for (a, b) in actual.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    if diff != 0 {
        return Err(DataError::Storage(format!(
            "sha256 mismatch: expected {}, got {}",
            hex::encode(expected),
            hex::encode(actual)
        )));
    }
    Ok(())
}

pub fn sanitize_discord_invite(raw: &str) -> Result<String, DataError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains('?')
        || trimmed.contains('#')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(DataError::InvalidArgument(format!("invalid discord invite: {raw}")));
    }
    let uri: Uri = trimmed
        .parse()
        .map_err(|err| DataError::InvalidArgument(format!("invalid discord invite {raw}: {err}")))?;
    let scheme = uri
        .scheme_str()
        .ok_or_else(|| DataError::InvalidArgument(format!("discord invite missing scheme: {raw}")))?
        .to_ascii_lowercase();
    if scheme != "https" {
        return Err(DataError::DisallowedHost(format!(
            "discord invite must use https: {raw}"
        )));
    }
    let authority = uri
        .authority()
        .ok_or_else(|| DataError::InvalidArgument(format!("discord invite missing authority: {raw}")))?;
    if authority.as_str().contains('@') || authority.port().is_some() {
        return Err(DataError::InvalidArgument(format!(
            "discord invite authority invalid: {raw}"
        )));
    }
    let host = uri
        .host()
        .ok_or_else(|| DataError::InvalidArgument(format!("discord invite missing host: {raw}")))?
        .to_ascii_lowercase();
    let path = uri.path();
    let valid_code = |code: &str| {
        !code.is_empty()
            && code.len() <= 64
            && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let ok = match host.as_str() {
        "discord.gg" => path.strip_prefix('/').map(valid_code).unwrap_or(false),
        "discord.com" | "www.discord.com" => {
            path.strip_prefix("/invite/").map(valid_code).unwrap_or(false)
        }
        _ => false,
    };
    if !ok {
        return Err(DataError::DisallowedHost(format!(
            "discord_server must be https://discord.gg/<code> or https://discord.com/invite/<code>: {raw}"
        )));
    }
    Ok(trimmed.to_owned())
}

const RESERVED_PLUGIN_FILES: &[&str] = &["plugin.js", "manifest.json"];

fn canonical_asset_key(rel: &Path) -> String {
    rel.components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg.to_string_lossy().to_ascii_lowercase()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn validate_asset_relative_path(raw: &str, seen: &mut BTreeSet<String>) -> Result<PathBuf, DataError> {
    let rel = validate_relative_path(raw)?;
    let key = canonical_asset_key(&rel);
    if RESERVED_PLUGIN_FILES
        .iter()
        .any(|reserved| key == *reserved || key.starts_with(&format!("{reserved}/")))
    {
        return Err(DataError::InvalidArgument(format!(
            "asset path collides with reserved plugin file: {raw}"
        )));
    }
    if !seen.insert(key) {
        return Err(DataError::InvalidArgument(format!(
            "duplicate asset path: {raw}"
        )));
    }
    Ok(rel)
}

fn validate_catalog_resource_url(
    raw: &str,
    registry_origin: Option<&ParsedUrl>,
    allowed_hosts: &[String],
) -> Result<String, DataError> {
    let trimmed = raw.trim();
    let parsed = parse_remote_url(trimmed, false)?;
    let matches_registry = registry_origin.is_some_and(|origin| {
        origin.is_https
            && parsed.is_https
            && parsed.host.eq_ignore_ascii_case(&origin.host)
            && parsed.port == origin.port
    });
    let matches_allowlist = parsed.is_https
        && allowed_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&parsed.host));
    if !matches_registry && !matches_allowlist {
        return Err(DataError::DisallowedHost(format!(
            "catalog resource url host/origin disallowed: {trimmed}"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_entry(
    entry: &MarketplaceEntry,
    registry_origin: Option<&ParsedUrl>,
    allowed_hosts: &[String],
) -> Result<(), DataError> {
    validate_plugin_id(&entry.id)?;
    let _ = parse_sha256_hex(&entry.sha256)?;
    if let Some(url) = entry
        .discord_server
        .as_deref()
        .filter(|u| !u.trim().is_empty())
    {
        let _ = sanitize_discord_invite(url)?;
    }
    if entry.authors.iter().any(|a| a.name.trim().is_empty()) {
        return Err(DataError::InvalidArgument(format!(
            "author name of {} must not be empty",
            entry.id
        )));
    }
    if is_url_like(&entry.bundle_path_or_url) {
        let _ = validate_catalog_resource_url(
            &entry.bundle_path_or_url,
            registry_origin,
            allowed_hosts,
        )?;
    }
    let mut seen_assets = BTreeSet::new();
    for asset in &entry.assets {
        let _ = validate_asset_relative_path(&asset.path, &mut seen_assets)?;
        let _ = parse_sha256_hex(&asset.sha256)?;
        if is_url_like(&asset.source) {
            let _ = validate_catalog_resource_url(&asset.source, registry_origin, allowed_hosts)?;
        }
    }
    Ok(())
}

pub fn validate_plugin_id(id: &str) -> Result<(), DataError> {
    validate_segment("plugin_id", id)?;
    if id.len() > 64 {
        return Err(DataError::InvalidArgument(format!("plugin_id too long: {id}")));
    }
    let mut chars = id.chars();
    let first = chars
        .next()
        .ok_or_else(|| DataError::InvalidArgument("plugin_id empty".to_owned()))?;
    if !first.is_ascii_alphanumeric() {
        return Err(DataError::InvalidArgument(format!(
            "plugin_id must start with alphanumeric: {id}"
        )));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(DataError::InvalidArgument(format!(
            "plugin_id contains invalid characters: {id}"
        )));
    }
    Ok(())
}

pub fn validate_relative_path(raw: &str) -> Result<PathBuf, DataError> {
    if raw.is_empty()
        || raw.contains('\0')
        || raw.contains(':')
        || raw.starts_with('/')
        || raw.starts_with('\\')
    {
        return Err(DataError::InvalidArgument(format!("invalid relative path: {raw}")));
    }
    let normalized = raw.replace('\\', "/");
    let mut out = PathBuf::new();
    for comp in Path::new(&normalized).components() {
        match comp {
            Component::Normal(seg) => out.push(seg),
            _ => {
                return Err(DataError::InvalidArgument(format!(
                    "disallowed path component in: {raw}"
                )));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(DataError::InvalidArgument(format!("empty relative path: {raw}")));
    }
    Ok(out)
}

fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let trimmed = raw.trim().trim_start_matches('v');
    let core = trimmed.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    let patch = parts.next().unwrap_or("0").parse::<u64>().ok()?;
    Some((major, minor, patch))
}

pub fn version_satisfies(current: &str, required: &str) -> bool {
    let req = required.trim();
    if req.is_empty() {
        return true;
    }
    match (parse_semver(current), parse_semver(req)) {
        (Some(cur), Some(min)) => cur >= min,
        _ => false,
    }
}

fn is_url_like(raw: &str) -> bool {
    raw.trim().contains("://")
}

fn is_loopback_host(host: &str) -> bool {
    let cleaned = host.trim().trim_start_matches('[').trim_end_matches(']');
    cleaned.eq_ignore_ascii_case("localhost") || cleaned == "127.0.0.1" || cleaned == "::1"
}

fn is_disallowed_ip(ip: IpAddr, allow_loopback: bool) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return !allow_loopback;
            }
            let octets = v4.octets();
            let is_cgnat = octets[0] == 100 && (octets[1] & 0xc0) == 64;
            v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || is_cgnat
        }
        IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return !allow_loopback;
            }
            v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
        }
    }
}

async fn resolve_validated_addrs(
    host: &str,
    port: u16,
    allow_loopback: bool,
) -> Result<Vec<SocketAddr>, DataError> {
    let resolved: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
        .await
        .map_err(|err| DataError::Proxy(format!("failed to resolve {host}: {err}")))?
        .collect();
    if resolved.is_empty() {
        return Err(DataError::Proxy(format!("no addresses resolved for {host}")));
    }
    for addr in &resolved {
        if is_disallowed_ip(addr.ip(), allow_loopback) {
            return Err(DataError::DisallowedHost(format!(
                "resolved disallowed address {} for {host}",
                addr.ip()
            )));
        }
    }
    Ok(resolved)
}

fn resolve_redirect_target(
    current: &ParsedUrl,
    location: &str,
    allow_loopback_http: bool,
    allowed_redirect_hosts: &[String],
) -> Result<String, DataError> {
    let loc = location.trim();
    if loc.is_empty() || loc.starts_with("//") {
        return Err(DataError::DisallowedHost(format!(
            "disallowed redirect target: {location}"
        )));
    }
    if loc.starts_with('/') {
        let path = loc.split('#').next().unwrap_or(loc);
        let host = if current.host.contains(':') {
            format!("[{}]", current.host)
        } else {
            current.host.clone()
        };
        return Ok(format!("{}://{}:{}{}", current.scheme, host, current.port, path));
    }
    let next = parse_remote_url(loc, allow_loopback_http)?;
    if current.is_https && !next.is_https {
        return Err(DataError::DisallowedHost(format!(
            "redirect downgraded scheme from https to {}: {location}",
            next.scheme
        )));
    }
    let same_origin = next.is_https == current.is_https
        && next.host.eq_ignore_ascii_case(&current.host)
        && next.port == current.port;
    let allowed_host = next.is_https
        && allowed_redirect_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&next.host));
    if !same_origin && !allowed_host {
        return Err(DataError::DisallowedHost(format!(
            "cross-origin redirect disallowed: {location}"
        )));
    }
    Ok(loc.to_owned())
}

fn parse_remote_url(raw: &str, allow_loopback_http: bool) -> Result<ParsedUrl, DataError> {
    let uri: Uri = raw
        .trim()
        .parse()
        .map_err(|err| DataError::InvalidArgument(format!("invalid url {raw}: {err}")))?;
    let scheme = uri
        .scheme_str()
        .ok_or_else(|| DataError::InvalidArgument(format!("url missing scheme: {raw}")))?
        .to_ascii_lowercase();
    let host = uri
        .host()
        .ok_or_else(|| DataError::InvalidArgument(format!("url missing host: {raw}")))?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(DataError::InvalidArgument(format!("url host empty: {raw}")));
    }
    let is_https = match scheme.as_str() {
        "https" => true,
        "http" if allow_loopback_http && is_loopback_host(&host) => false,
        "http" => {
            return Err(DataError::DisallowedHost(format!(
                "insecure http registry disallowed: {raw}"
            )));
        }
        other => {
            return Err(DataError::DisallowedHost(format!(
                "unsupported url scheme '{other}': {raw}"
            )));
        }
    };
    let port = uri.port_u16().unwrap_or(if is_https { 443 } else { 80 });
    let path_and_query = uri
        .path_and_query()
        .map(|pq| pq.as_str().to_owned())
        .unwrap_or_else(|| "/".to_owned());
    Ok(ParsedUrl {
        scheme,
        host,
        port,
        path_and_query,
        is_https,
    })
}

fn resolve_contained_file(base_dir: &Path, relative: &str) -> Result<PathBuf, DataError> {
    let rel = validate_relative_path(relative)?;
    let base_canon = fs::canonicalize(base_dir)?;
    let candidate = base_dir.join(rel);
    let cand_canon = fs::canonicalize(&candidate)?;
    if !cand_canon.starts_with(&base_canon) {
        return Err(DataError::InvalidArgument(format!(
            "path escapes catalog directory: {relative}"
        )));
    }
    if !cand_canon.is_file() {
        return Err(DataError::InvalidArgument(format!(
            "catalog path is not a file: {relative}"
        )));
    }
    Ok(cand_canon)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), DataError> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

pub fn filter_entries(
    entries: &[MarketplaceEntry],
    query: &str,
    category: Option<MarketplaceCategory>,
) -> Vec<MarketplaceEntry> {
    let needle = query.trim().to_ascii_lowercase();
    entries
        .iter()
        .filter(|entry| {
            if let Some(cat) = category {
                if entry.category != cat {
                    return false;
                }
            }
            if needle.is_empty() {
                return true;
            }
            entry.id.to_ascii_lowercase().contains(&needle)
                || entry.name.to_ascii_lowercase().contains(&needle)
                || entry.description.to_ascii_lowercase().contains(&needle)
                || entry.readme_markdown.to_ascii_lowercase().contains(&needle)
                || entry.author.to_ascii_lowercase().contains(&needle)
                || entry
                    .authors
                    .iter()
                    .any(|a| a.name.to_ascii_lowercase().contains(&needle))
                || entry
                    .permissions
                    .iter()
                    .any(|p| p.to_ascii_lowercase().contains(&needle))
        })
        .cloned()
        .collect()
}

impl MarketplaceClient {
    pub fn new(config: MarketplaceConfig) -> Result<Self, DataError> {
        let handle = tokio::runtime::Handle::try_current().ok();
        Self::build(config, handle)
    }

    pub fn with_runtime(
        config: MarketplaceConfig,
        runtime: tokio::runtime::Handle,
    ) -> Result<Self, DataError> {
        Self::build(config, Some(runtime))
    }

    pub fn from_data_dir(data_dir: impl Into<PathBuf>) -> Result<Self, DataError> {
        Self::new(MarketplaceConfig::new(data_dir))
    }

    fn build(
        config: MarketplaceConfig,
        runtime: Option<tokio::runtime::Handle>,
    ) -> Result<Self, DataError> {
        let registry_origin = match config.registry_url {
            Some(ref url) => Some(parse_remote_url(url, config.allow_loopback_http)?),
            None => None,
        };
        let tls_config = match config.tls_config {
            Some(cfg) => cfg,
            None => default_tls_config()?,
        };
        let local_catalog_dir = config
            .local_catalog_dir
            .unwrap_or_else(|| config.data_dir.join("marketplace"));
        let installed_root = config.data_dir.join("plugins").join("installed");
        Ok(Self {
            data_dir: config.data_dir,
            local_catalog_dir,
            installed_root,
            sunrise_version: config.sunrise_version,
            max_download_bytes: config.max_download_bytes,
            request_timeout: config.request_timeout,
            allow_loopback_http: config.allow_loopback_http,
            allowed_hosts: config.allowed_hosts,
            tls_config,
            runtime,
            registry_url: config.registry_url.map(|u| u.trim().to_owned()),
            registry_origin,
            catalog: RwLock::new(None),
            installed_registry: RwLock::new(None),
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn local_catalog_dir(&self) -> &Path {
        &self.local_catalog_dir
    }

    pub fn installed_root(&self) -> &Path {
        &self.installed_root
    }

    pub fn installed_state_path(&self) -> PathBuf {
        self.installed_root.join("installed.json")
    }

    pub fn registry_url(&self) -> Option<&str> {
        self.registry_url.as_deref()
    }

    pub fn last_source(&self) -> Option<MarketplaceSource> {
        self.catalog.read().as_ref().map(|catalog| catalog.source)
    }

    pub fn cached_index_arc(&self) -> Option<Arc<MarketplaceIndex>> {
        let catalog = self.catalog.read();
        catalog.as_ref().map(|catalog| Arc::clone(&catalog.index))
    }

    pub fn cached_index(&self) -> Option<MarketplaceIndex> {
        self.cached_index_arc().map(|index| (*index).clone())
    }

    fn run_blocking<F, T>(&self, fut: F) -> Result<T, DataError>
    where
        F: std::future::Future<Output = Result<T, DataError>> + Send + 'static,
        T: Send + 'static,
    {
        if let Some(handle) = self.runtime.clone() {
            if tokio::runtime::Handle::try_current().is_ok() {
                std::thread::spawn(move || handle.block_on(fut))
                    .join()
                    .map_err(|_| DataError::Proxy("marketplace fetch worker panicked".to_owned()))?
            } else {
                handle.block_on(fut)
            }
        } else if tokio::runtime::Handle::try_current().is_ok() {
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(DataError::Io)?;
                rt.block_on(fut)
            })
            .join()
            .map_err(|_| DataError::Proxy("marketplace fetch worker panicked".to_owned()))?
        } else {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(DataError::Io)?;
            rt.block_on(fut)
        }
    }

    async fn http_get_bytes(
        mut url: String,
        tls_config: Arc<rustls::ClientConfig>,
        max_bytes: usize,
        timeout_dur: Duration,
        allow_loopback_http: bool,
        allowed_redirect_hosts: Vec<String>,
    ) -> Result<Vec<u8>, DataError> {
        for _ in 0..MAX_ADDRESSES {
            let tls = tls_config.clone();
            match Self::http_get_once(
                url,
                tls,
                max_bytes,
                timeout_dur,
                allow_loopback_http,
                &allowed_redirect_hosts,
            )
            .await?
            {
                Reply::Body(bytes) => return Ok(bytes),
                Reply::Moved(next) => url = next,
            }
        }
        Err(DataError::Proxy(format!("too many redirects, last to {url}")))
    }

    async fn http_get_once(
        url: String,
        tls_config: Arc<rustls::ClientConfig>,
        max_bytes: usize,
        timeout_dur: Duration,
        allow_loopback_http: bool,
        allowed_redirect_hosts: &[String],
    ) -> Result<Reply, DataError> {
        let parsed = parse_remote_url(&url, allow_loopback_http)?;
        let fetch_fut = async move {
            let addrs =
                resolve_validated_addrs(&parsed.host, parsed.port, allow_loopback_http).await?;
            let tcp = TcpStream::connect(&addrs[..]).await?;
            let (mut sender, conn_handle) = if parsed.is_https {
                let server_name = ServerName::try_from(parsed.host.clone())
                    .map_err(|err| DataError::Tls(err.to_string()))?;
                let connector = TlsConnector::from(tls_config);
                let tls = connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|err| DataError::Tls(err.to_string()))?;
                let io = TokioIo::new(tls);
                let (sender, conn) = hyper::client::conn::http1::handshake(io)
                    .await
                    .map_err(|err| DataError::Proxy(err.to_string()))?;
                let handle = tokio::spawn(async move {
                    let _ = conn.await;
                });
                (sender, handle)
            } else {
                let io = TokioIo::new(tcp);
                let (sender, conn) = hyper::client::conn::http1::handshake(io)
                    .await
                    .map_err(|err| DataError::Proxy(err.to_string()))?;
                let handle = tokio::spawn(async move {
                    let _ = conn.await;
                });
                (sender, handle)
            };

            let host_formatted = if parsed.host.contains(':') {
                format!("[{}]", parsed.host)
            } else {
                parsed.host.clone()
            };
            let host_header = if (parsed.is_https && parsed.port == 443)
                || (!parsed.is_https && parsed.port == 80)
            {
                host_formatted
            } else {
                format!("{host_formatted}:{}", parsed.port)
            };

            let req = hyper::Request::builder()
                .method(http::Method::GET)
                .uri(&parsed.path_and_query)
                .header(http::header::HOST, host_header)
                .header(
                    http::header::ACCEPT,
                    "application/json, application/octet-stream, */*",
                )
                .body(Empty::<Bytes>::new())
                .map_err(|err| DataError::Proxy(err.to_string()))?;

            let resp: hyper::Response<Incoming> = sender
                .send_request(req)
                .await
                .map_err(|err| DataError::Proxy(err.to_string()))?;

            let status = resp.status();
            let moved_to = resp
                .headers()
                .get(http::header::LOCATION)
                .and_then(|location| location.to_str().ok());
            if let Some(location) = moved_to.filter(|_| status.is_redirection()) {
                conn_handle.abort();
                let next = resolve_redirect_target(
                    &parsed,
                    location,
                    allow_loopback_http,
                    allowed_redirect_hosts,
                )?;
                return Ok(Reply::Moved(next));
            }
            if !status.is_success() {
                conn_handle.abort();
                return Err(DataError::Proxy(format!(
                    "marketplace fetch failed: HTTP {} for {}://{}",
                    status.as_u16(),
                    parsed.scheme,
                    parsed.host
                )));
            }

            if let Some(len) = resp
                .headers()
                .get(http::header::CONTENT_LENGTH)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<usize>().ok())
            {
                if len > max_bytes {
                    conn_handle.abort();
                    return Err(DataError::QuotaExceeded(format!(
                        "marketplace payload exceeds limit: {len} > {max_bytes}"
                    )));
                }
            }

            let mut body = resp.into_body();
            let mut out = Vec::new();
            while let Some(frame_res) = body.frame().await {
                let frame = frame_res.map_err(|err| DataError::Proxy(err.to_string()))?;
                if let Ok(chunk) = frame.into_data() {
                    if out.len().saturating_add(chunk.len()) > max_bytes {
                        conn_handle.abort();
                        return Err(DataError::QuotaExceeded(format!(
                            "marketplace payload exceeds limit: > {max_bytes}"
                        )));
                    }
                    out.extend_from_slice(&chunk);
                }
            }
            conn_handle.abort();
            Ok(Reply::Body(out))
        };

        tokio::time::timeout(timeout_dur, fetch_fut)
            .await
            .map_err(|_| DataError::Proxy(format!("marketplace request timed out for {url}")))?
    }

    /// Leaves out the entries this version of Sunrise cannot use, so that one of them does not
    /// take the others away.
    fn parse_index(&self, bytes: &[u8]) -> Result<MarketplaceIndex, DataError> {
        #[derive(Deserialize)]
        struct RawIndex {
            schema_version: u32,
            registry_name: String,
            plugins: Vec<serde_json::Value>,
        }

        let raw: RawIndex = serde_json::from_slice(bytes)?;
        if raw.schema_version != MARKETPLACE_SCHEMA_VERSION {
            return Err(DataError::Storage(format!(
                "unsupported marketplace schema version: {}",
                raw.schema_version
            )));
        }
        let mut seen = BTreeSet::new();
        let mut plugins = Vec::with_capacity(raw.plugins.len());
        for value in raw.plugins {
            let entry = serde_json::from_value::<MarketplaceEntry>(value)
                .map_err(DataError::from)
                .and_then(|entry| {
                    validate_entry(&entry, self.registry_origin.as_ref(), &self.allowed_hosts)
                        .map(|()| entry)
                });
            match entry {
                Ok(entry) if !seen.insert(entry.id.clone()) => {
                    tracing::warn!(plugin = %entry.id, "skipped a second catalog entry");
                }
                Ok(entry) => plugins.push(entry),
                Err(err) => tracing::warn!(error = %err, "skipped a broken catalog entry"),
            }
        }
        Ok(MarketplaceIndex {
            schema_version: raw.schema_version,
            registry_name: raw.registry_name,
            plugins,
        })
    }

    fn show_index(&self, index: &MarketplaceIndex, source: MarketplaceSource) {
        *self.catalog.write() = Some(Catalog {
            index: Arc::new(index.clone()),
            source,
        });
    }

    pub fn load_local_index(&self) -> Result<MarketplaceIndex, DataError> {
        let bytes = fs::read(self.local_catalog_dir.join("index.json"))?;
        let index = self.parse_index(&bytes)?;
        self.show_index(&index, MarketplaceSource::Local);
        Ok(index)
    }

    /// Asks the registry if there is one, and otherwise does what [`Self::load_saved_index`] does.
    pub fn load_index(&self) -> Result<MarketplaceIndex, DataError> {
        let Some(url) = self.registry_url() else {
            return self.load_local_index();
        };
        let answer = self
            .download(url.to_owned())
            .and_then(|bytes| Ok((self.parse_index(&bytes)?, bytes)));
        match answer {
            Ok((index, bytes)) => {
                if let Err(err) = atomic_write_file(&self.saved_index_path(), &bytes) {
                    tracing::warn!(error = %err, "could not save the catalog");
                }
                self.show_index(&index, MarketplaceSource::Remote);
                Ok(index)
            }
            Err(err) => {
                tracing::info!(error = %err, "the plugin registry did not answer");
                self.load_saved_index().map_err(|_| err)
            }
        }
    }

    fn saved_index_path(&self) -> PathBuf {
        self.data_dir.join("marketplace-index.json")
    }

    /// The catalog without asking the registry: what it said last, or the one that came with
    /// Sunrise if that is newer.
    pub fn load_saved_index(&self) -> Result<MarketplaceIndex, DataError> {
        let saved = self.registry_url().and_then(|_| {
            let path = self.saved_index_path();
            let modified = |path: &Path| fs::metadata(path).and_then(|meta| meta.modified()).ok();
            if modified(&path) < modified(&self.local_catalog_dir.join("index.json")) {
                return None;
            }
            self.parse_index(&fs::read(path).ok()?).ok()
        });
        let Some(index) = saved else {
            return self.load_local_index();
        };
        self.show_index(&index, MarketplaceSource::Saved);
        Ok(index)
    }

    pub fn search(&self, query: &str, category: Option<MarketplaceCategory>) -> Vec<MarketplaceEntry> {
        let catalog = self.catalog.read();
        catalog.as_ref().map_or_else(Vec::new, |catalog| {
            filter_entries(&catalog.index.plugins, query, category)
        })
    }

    pub fn verify_entry(&self, entry: &MarketplaceEntry) -> Result<(), DataError> {
        validate_entry(entry, self.registry_origin.as_ref(), &self.allowed_hosts)?;
        if !version_satisfies(&self.sunrise_version, &entry.min_sunrise_version) {
            return Err(DataError::InvalidArgument(format!(
                "plugin {} requires Sunrise {} (current {})",
                entry.id, entry.min_sunrise_version, self.sunrise_version
            )));
        }
        Ok(())
    }

    fn resolve_entry(&self, id: &str) -> Result<(MarketplaceEntry, MarketplaceSource), DataError> {
        validate_plugin_id(id)?;
        if self.catalog.read().is_none() {
            let _ = self.load_index()?;
        }
        let catalog = self.catalog.read();
        catalog
            .as_ref()
            .and_then(|catalog| {
                let entry = catalog.index.plugins.iter().find(|e| e.id == id)?;
                Some((entry.clone(), catalog.source))
            })
            .ok_or_else(|| DataError::InvalidArgument(format!("plugin not found in catalog: {id}")))
    }

    fn download(&self, url: String) -> Result<Vec<u8>, DataError> {
        let tls = Arc::clone(&self.tls_config);
        let max_bytes = self.max_download_bytes;
        let timeout = self.request_timeout;
        let allow_loopback = self.allow_loopback_http;
        let allowed_hosts = self.allowed_hosts.clone();
        self.run_blocking(async move {
            Self::http_get_bytes(url, tls, max_bytes, timeout, allow_loopback, allowed_hosts).await
        })
    }

    /// Where a file of a package is downloaded from. None if it can only be in the local catalog.
    fn resource_url(
        &self,
        loc: &str,
        source: MarketplaceSource,
    ) -> Result<Option<String>, DataError> {
        if is_url_like(loc) {
            let validated = validate_catalog_resource_url(
                loc,
                self.registry_origin.as_ref(),
                &self.allowed_hosts,
            )?;
            return Ok(Some(validated));
        }
        let registry = self
            .registry_url()
            .filter(|_| source != MarketplaceSource::Local);
        let Some(registry) = registry else {
            return Ok(None);
        };
        let path = validate_relative_path(loc)?;
        let folder = registry
            .rsplit_once('/')
            .map_or(registry, |(folder, _)| folder);
        let path = path.to_string_lossy().replace('\\', "/");
        Ok(Some(format!("{folder}/{path}")))
    }

    fn read_resource(
        &self,
        loc: &str,
        sha256: &str,
        source: MarketplaceSource,
    ) -> Result<Vec<u8>, DataError> {
        let local = self.read_local_resource(loc);
        let Some(url) = self.resource_url(loc, source)? else {
            return local;
        };
        // Most plugins come with Sunrise and need no download.
        match local {
            Ok(bytes) if verify_sha256_hex(&bytes, sha256).is_ok() => Ok(bytes),
            _ => self.download(url),
        }
    }

    fn read_local_resource(&self, loc: &str) -> Result<Vec<u8>, DataError> {
        let path = resolve_contained_file(&self.local_catalog_dir, loc)?;
        let meta = fs::metadata(&path)?;
        if meta.len() as usize > self.max_download_bytes {
            return Err(DataError::QuotaExceeded(format!(
                "local bundle exceeds limit: {} > {}",
                meta.len(),
                self.max_download_bytes
            )));
        }
        Ok(fs::read(path)?)
    }

    /// Puts the package where the installed plugins are. An older version of it is replaced.
    pub fn install_package(
        &self,
        package: &MarketplacePackage,
    ) -> Result<InstalledPluginPackage, DataError> {
        let MarketplacePackage {
            entry,
            bundle,
            assets,
        } = package;
        fs::create_dir_all(&self.installed_root)?;
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let stage_dir = self
            .installed_root
            .join(format!(".staging-{}-{pid}-{seq}", entry.id));
        if stage_dir.exists() {
            let _ = fs::remove_dir_all(&stage_dir);
        }
        fs::create_dir_all(&stage_dir)?;

        let write_result = (|| -> Result<(Vec<String>, BTreeMap<String, String>), DataError> {
            let mut seen_assets = BTreeSet::new();
            let mut asset_names = Vec::with_capacity(assets.len());
            let mut asset_sha256 = BTreeMap::new();
            for (rel_path, bytes) in assets {
                let rel_str = rel_path.to_string_lossy().replace('\\', "/");
                let validated_rel = validate_asset_relative_path(&rel_str, &mut seen_assets)?;
                let target = stage_dir.join(&validated_rel);
                if target.exists() {
                    return Err(DataError::InvalidArgument(format!(
                        "asset path collides with existing file: {rel_str}"
                    )));
                }
                atomic_write_file(&target, bytes)?;
                let normalized_name = validated_rel.to_string_lossy().replace('\\', "/");
                asset_sha256.insert(normalized_name.clone(), compute_sha256_hex(bytes));
                asset_names.push(normalized_name);
            }
            let entry_target = stage_dir.join("plugin.js");
            if entry_target.exists() {
                return Err(DataError::InvalidArgument(
                    "reserved plugin.js already exists in staging directory".to_owned(),
                ));
            }
            atomic_write_file(&entry_target, bundle)?;

            let author_profiles = entry.display_authors();
            let authors: Vec<String> = author_profiles.iter().map(|a| a.name.clone()).collect();
            let manifest = PluginDiskManifest {
                id: entry.id.clone(),
                name: entry.name.clone(),
                version: entry.version.clone(),
                description: entry.description.clone(),
                readme_markdown: entry.readme_markdown.clone(),
                authors,
                author_profiles,
                permissions: entry.permissions.clone(),
                subscribed_events: entry.subscribed_events.clone(),
                entry: "plugin.js".to_owned(),
                sha256: entry.sha256.trim().to_ascii_lowercase(),
                discord_server: entry.discord_server.clone(),
                assets: asset_names.clone(),
                min_sunrise_version: entry.min_sunrise_version.clone(),
            };
            let manifest_bytes = serde_json::to_vec_pretty(&manifest)?;
            let manifest_target = stage_dir.join("manifest.json");
            if manifest_target.exists() {
                return Err(DataError::InvalidArgument(
                    "reserved manifest.json already exists in staging directory".to_owned(),
                ));
            }
            atomic_write_file(&manifest_target, &manifest_bytes)?;
            Ok((asset_names, asset_sha256))
        })();

        let (asset_names, asset_sha256) = match write_result {
            Ok(result) => result,
            Err(err) => {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(err);
            }
        };

        let target_dir = self.installed_root.join(&entry.id);
        let backup_dir = self
            .installed_root
            .join(format!(".backup-{}-{pid}-{seq}", entry.id));
        if backup_dir.exists() {
            let _ = fs::remove_dir_all(&backup_dir);
        }

        let had_existing = target_dir.exists();
        if had_existing {
            if let Err(err) = fs::rename(&target_dir, &backup_dir) {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err(DataError::Io(err));
            }
        }
        if let Err(err) = fs::rename(&stage_dir, &target_dir) {
            if had_existing && backup_dir.exists() {
                if fs::rename(&backup_dir, &target_dir).is_err() {
                    let _ = copy_dir_recursive(&backup_dir, &target_dir);
                }
            }
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(DataError::Io(err));
        }
        if backup_dir.exists() {
            let _ = fs::remove_dir_all(&backup_dir);
        }

        let mut registry = self.load_installed_registry()?;
        let record = InstalledPluginRecord {
            id: entry.id.clone(),
            name: entry.name.clone(),
            version: entry.version.clone(),
            sha256: entry.sha256.trim().to_ascii_lowercase(),
            installed_dir: target_dir.to_string_lossy().into_owned(),
            entry: "plugin.js".to_owned(),
            assets: asset_names.clone(),
            asset_sha256,
            installed_at_unix: now_unix_secs(),
            source_registry: self.registry_url().map(str::to_owned),
        };
        registry.plugins.insert(entry.id.clone(), record.clone());
        self.save_installed_registry(&registry)?;

        let asset_paths = asset_names
            .iter()
            .map(|rel| target_dir.join(rel))
            .collect();
        Ok(InstalledPluginPackage {
            entry_path: target_dir.join("plugin.js"),
            manifest_path: target_dir.join("manifest.json"),
            asset_paths,
            record,
        })
    }

    /// Gets the files of a plugin and checks them. This can take as long as the registry takes to
    /// answer.
    pub fn fetch_package(&self, id: &str) -> Result<MarketplacePackage, DataError> {
        let (entry, source) = self.resolve_entry(id)?;
        self.verify_entry(&entry)?;
        let bundle = self.read_resource(&entry.bundle_path_or_url, &entry.sha256, source)?;
        verify_sha256_hex(&bundle, &entry.sha256)?;
        let mut assets = Vec::with_capacity(entry.assets.len());
        for asset in &entry.assets {
            let path = validate_relative_path(&asset.path)?;
            let loc = if asset.source.trim().is_empty() {
                &asset.path
            } else {
                &asset.source
            };
            let bytes = self.read_resource(loc, &asset.sha256, source)?;
            verify_sha256_hex(&bytes, &asset.sha256)?;
            assets.push((path, bytes));
        }
        Ok(MarketplacePackage {
            entry,
            bundle,
            assets,
        })
    }

    pub fn install(&self, id: &str) -> Result<InstalledPluginPackage, DataError> {
        self.install_package(&self.fetch_package(id)?)
    }

    pub fn uninstall(&self, id: &str) -> Result<bool, DataError> {
        validate_plugin_id(id)?;
        let mut registry = self.load_installed_registry()?;
        let removed_record = registry.plugins.remove(id).is_some();
        let target_dir = self.installed_root.join(id);
        let removed_dir = target_dir.exists();
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let trash_dir = self
            .installed_root
            .join(format!(".removed-{id}-{}-{seq}", std::process::id()));
        // If one of its files is in use, this changes nothing. Deleting would stop halfway.
        if removed_dir {
            fs::rename(&target_dir, &trash_dir)?;
        }
        if removed_record {
            if let Err(err) = self.save_installed_registry(&registry) {
                let _ = fs::rename(&trash_dir, &target_dir);
                return Err(err);
            }
        }
        let _ = fs::remove_dir_all(&trash_dir);
        Ok(removed_record || removed_dir)
    }

    pub fn load_installed_registry(&self) -> Result<InstalledRegistry, DataError> {
        if let Some(cached) = self.installed_registry.read().as_ref() {
            return Ok(cached.clone());
        }
        let path = self.installed_state_path();
        let registry = if !path.exists() {
            InstalledRegistry::default()
        } else {
            let bytes = fs::read(path)?;
            serde_json::from_slice(&bytes)?
        };
        let mut cache = self.installed_registry.write();
        if let Some(cached) = cache.as_ref() {
            return Ok(cached.clone());
        }
        *cache = Some(registry.clone());
        Ok(registry)
    }

    fn save_installed_registry(&self, registry: &InstalledRegistry) -> Result<(), DataError> {
        let bytes = serde_json::to_vec_pretty(registry)?;
        atomic_write_file(&self.installed_state_path(), &bytes)?;
        *self.installed_registry.write() = Some(registry.clone());
        Ok(())
    }

    pub fn list_installed(&self) -> Result<Vec<InstalledPluginRecord>, DataError> {
        Ok(self
            .load_installed_registry()?
            .plugins
            .into_values()
            .collect())
    }

    pub fn installed_plugin(&self, id: &str) -> Result<Option<InstalledPluginRecord>, DataError> {
        validate_plugin_id(id)?;
        Ok(self.load_installed_registry()?.plugins.remove(id))
    }

    pub fn is_installed(&self, id: &str) -> Result<bool, DataError> {
        Ok(self.installed_plugin(id)?.is_some())
    }

    pub fn verify_installed_integrity(&self, id: &str) -> Result<bool, DataError> {
        let Some(record) = self.installed_plugin(id)? else {
            return Ok(false);
        };
        if validate_plugin_id(&record.id).is_err() || record.id != id {
            return Ok(false);
        }
        let Ok(entry_rel) = validate_relative_path(&record.entry) else {
            return Ok(false);
        };
        let plugin_dir = self.installed_root.join(&record.id);
        let entry_path = plugin_dir.join(&entry_rel);
        if !entry_path.is_file() {
            return Ok(false);
        }
        let bytes = fs::read(&entry_path)?;
        if verify_sha256_hex(&bytes, &record.sha256).is_err() {
            return Ok(false);
        }
        for rel in &record.assets {
            let Ok(asset_rel) = validate_relative_path(rel) else {
                return Ok(false);
            };
            let asset_path = plugin_dir.join(&asset_rel);
            if !asset_path.is_file() {
                return Ok(false);
            }
            let Some(expected_sha) = record.asset_sha256.get(rel) else {
                return Ok(false);
            };
            let asset_bytes = fs::read(&asset_path)?;
            if verify_sha256_hex(&asset_bytes, expected_sha).is_err() {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
