use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use http::Uri;
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::{Bytes, Incoming};
use hyper_util::rt::TokioIo;
use parking_lot::RwLock;
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom,
};

use crate::error::DataError;
use crate::storage::{atomic_write_file, validate_segment};

pub const MARKETPLACE_SCHEMA_VERSION: u32 = 1;
pub const INSTALLED_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_MAX_DOWNLOAD_BYTES: usize = 8 * 1024 * 1024;
pub const DEFAULT_MAX_REPORT_DETAILS_CHARS: usize = 2000;
pub const DEFAULT_REQUEST_TIMEOUT_SECS: u64 = 15;
pub const DEFAULT_SUNRISE_VERSION: &str = "0.1.0";
pub const MARKETPLACE_SIG_DOMAIN: &[u8] = b"sunrise-marketplace-entry-v1\0";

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReportReason {
    MalwareSuspicious,
    BrokenCrashes,
    CopyrightImpersonation,
    SpamAbuse,
}

impl ReportReason {
    pub const ALL: &'static [ReportReason] = &[
        Self::MalwareSuspicious,
        Self::BrokenCrashes,
        Self::CopyrightImpersonation,
        Self::SpamAbuse,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::MalwareSuspicious => "Malware / Suspicious",
            Self::BrokenCrashes => "Broken / Crashes",
            Self::CopyrightImpersonation => "Copyright / Impersonation",
            Self::SpamAbuse => "Spam / Abuse",
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            Self::MalwareSuspicious => "malware_suspicious",
            Self::BrokenCrashes => "broken_crashes",
            Self::CopyrightImpersonation => "copyright_impersonation",
            Self::SpamAbuse => "spam_abuse",
        }
    }
}

impl fmt::Display for ReportReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginReport {
    pub plugin_id: String,
    pub reason: ReportReason,
    pub details: String,
    pub submitted_at_unix: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reporter_pubkey_hex: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReportSubmissionOutcome {
    SentRemote { status: u16 },
    QueuedOffline { path: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeveloperIdentity {
    pub pubkey_hex: String,
    pub signing_key_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

impl DeveloperIdentity {
    pub fn from_signing_key(signing_key: &SigningKey, display_name: Option<String>) -> Self {
        Self {
            pubkey_hex: hex::encode(signing_key.verifying_key().to_bytes()),
            signing_key_hex: hex::encode(signing_key.to_bytes()),
            display_name,
        }
    }

    pub fn to_signing_key(&self) -> Result<SigningKey, DataError> {
        let raw = hex::decode(self.signing_key_hex.trim())
            .map_err(|err| DataError::InvalidArgument(format!("invalid signing key hex: {err}")))?;
        let arr: [u8; 32] = raw
            .try_into()
            .map_err(|_| DataError::InvalidArgument("signing key must be 32 bytes".to_owned()))?;
        let key = SigningKey::from_bytes(&arr);
        let expected_pub = parse_ed25519_pubkey_hex(&self.pubkey_hex)?;
        if key.verifying_key().to_bytes() != expected_pub {
            return Err(DataError::InvalidArgument(
                "developer pubkey does not match signing key".to_owned(),
            ));
        }
        Ok(key)
    }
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
    pub signature_ed25519: Option<String>,
    #[serde(default)]
    pub owner_pubkey: Option<String>,
    #[serde(default)]
    pub discord_server: Option<String>,
    pub bundle_path_or_url: String,
    #[serde(default)]
    pub assets: Vec<MarketplaceAsset>,
    #[serde(default)]
    pub min_sunrise_version: String,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceEntryPatch {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub readme_markdown: Option<String>,
    #[serde(default)]
    pub authors: Option<Vec<MarketplaceAuthor>>,
    #[serde(default)]
    pub discord_server: Option<Option<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmissionManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub category: MarketplaceCategory,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub authors: Vec<MarketplaceAuthor>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub subscribed_events: Vec<String>,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub readme: Option<String>,
    #[serde(default)]
    pub discord_server: Option<String>,
    #[serde(default)]
    pub min_sunrise_version: String,
    #[serde(default)]
    pub assets: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagedSubmission {
    pub entry: MarketplaceEntry,
    pub bundle_bytes: Vec<u8>,
    pub readme_markdown: String,
    pub asset_payloads: Vec<(String, Vec<u8>)>,
    pub output_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketplaceIndex {
    pub schema_version: u32,
    pub registry_name: String,
    #[serde(default, alias = "generated_at")]
    pub updated_at: Option<String>,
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
    LocalFallback,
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
    pub trusted_publisher_pubkey_hex: Option<String>,
    pub sunrise_version: String,
    pub max_download_bytes: usize,
    pub request_timeout: Duration,
    pub allow_loopback_http: bool,
    pub tls_config: Option<Arc<rustls::ClientConfig>>,
}

impl MarketplaceConfig {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            local_catalog_dir: None,
            registry_url: None,
            trusted_publisher_pubkey_hex: None,
            sunrise_version: DEFAULT_SUNRISE_VERSION.to_owned(),
            max_download_bytes: DEFAULT_MAX_DOWNLOAD_BYTES,
            request_timeout: Duration::from_secs(DEFAULT_REQUEST_TIMEOUT_SECS),
            allow_loopback_http: false,
            tls_config: None,
        }
    }
}

struct MarketplaceSettings {
    registry_url: Option<String>,
    trusted_pubkey: Option<[u8; 32]>,
}

struct ParsedUrl {
    scheme: String,
    host: String,
    port: u16,
    path_and_query: String,
    is_https: bool,
}

pub struct MarketplaceClient {
    data_dir: PathBuf,
    local_catalog_dir: PathBuf,
    installed_root: PathBuf,
    sunrise_version: String,
    max_download_bytes: usize,
    request_timeout: Duration,
    allow_loopback_http: bool,
    tls_config: Arc<rustls::ClientConfig>,
    runtime: Option<tokio::runtime::Handle>,
    settings: RwLock<MarketplaceSettings>,
    cached_index: RwLock<Option<MarketplaceIndex>>,
    last_source: RwLock<Option<MarketplaceSource>>,
}

fn default_tls_config() -> Result<Arc<rustls::ClientConfig>, DataError> {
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

pub fn parse_ed25519_pubkey_hex(hex_str: &str) -> Result<[u8; 32], DataError> {
    let trimmed = hex_str.trim();
    let decoded = hex::decode(trimmed)
        .map_err(|err| DataError::InvalidArgument(format!("invalid ed25519 pubkey hex: {err}")))?;
    let bytes: [u8; 32] = decoded
        .try_into()
        .map_err(|_| DataError::InvalidArgument("ed25519 pubkey must be 32 bytes".to_owned()))?;
    VerifyingKey::from_bytes(&bytes)
        .map_err(|err| DataError::InvalidArgument(format!("invalid ed25519 pubkey: {err}")))?;
    Ok(bytes)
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

fn validate_metadata_and_invite(
    discord_server: Option<&str>,
    authors: &[MarketplaceAuthor],
) -> Result<(), DataError> {
    if let Some(url) = discord_server.filter(|u| !u.trim().is_empty()) {
        let _ = sanitize_discord_invite(url)?;
    }
    for author in authors {
        if author.name.trim().is_empty() {
            return Err(DataError::InvalidArgument(
                "author name must not be empty".to_owned(),
            ));
        }
    }
    Ok(())
}

pub fn canonical_entry_payload(entry: &MarketplaceEntry) -> Vec<u8> {
    let mut buf = Vec::with_capacity(512);
    buf.extend_from_slice(MARKETPLACE_SIG_DOMAIN);
    for field in [
        entry.id.as_str(),
        entry.name.as_str(),
        entry.version.as_str(),
        entry.author.as_str(),
        entry.description.as_str(),
        entry.readme_markdown.as_str(),
        entry.category.as_str(),
    ] {
        buf.extend_from_slice(field.as_bytes());
        buf.push(0);
    }
    for author in &entry.authors {
        buf.extend_from_slice(author.name.as_bytes());
        buf.push(b'|');
        buf.extend_from_slice(author.role.as_deref().unwrap_or("").as_bytes());
        buf.push(b';');
    }
    buf.push(0);
    buf.extend_from_slice(entry.permissions.join(",").as_bytes());
    buf.push(0);
    buf.extend_from_slice(entry.subscribed_events.join(",").as_bytes());
    buf.push(0);
    buf.extend_from_slice(entry.sha256.trim().to_ascii_lowercase().as_bytes());
    buf.push(0);
    buf.extend_from_slice(
        entry
            .owner_pubkey
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
            .as_bytes(),
    );
    buf.push(0);
    for field in [
        entry.discord_server.as_deref().unwrap_or(""),
        entry.bundle_path_or_url.as_str(),
        entry.min_sunrise_version.as_str(),
    ] {
        buf.extend_from_slice(field.as_bytes());
        buf.push(0);
    }
    for asset in &entry.assets {
        buf.extend_from_slice(asset.path.as_bytes());
        buf.push(b'=');
        buf.extend_from_slice(asset.sha256.trim().to_ascii_lowercase().as_bytes());
        buf.push(b';');
    }
    buf
}

pub fn sign_entry_ed25519(entry: &MarketplaceEntry, signing_key: &SigningKey) -> String {
    let payload = canonical_entry_payload(entry);
    let sig = signing_key.sign(&payload);
    hex::encode(sig.to_bytes())
}

pub fn verify_entry_signature(
    entry: &MarketplaceEntry,
    pubkey_bytes: &[u8; 32],
) -> Result<(), DataError> {
    let sig_hex = entry.signature_ed25519.as_deref().ok_or_else(|| {
        DataError::Storage(format!(
            "missing ed25519 signature for plugin {}",
            entry.id
        ))
    })?;
    let sig_bytes = hex::decode(sig_hex.trim())
        .map_err(|err| DataError::Storage(format!("invalid ed25519 signature hex: {err}")))?;
    let sig_arr: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| DataError::Storage("ed25519 signature must be 64 bytes".to_owned()))?;
    let signature = Signature::from_bytes(&sig_arr);
    let verifying_key = VerifyingKey::from_bytes(pubkey_bytes)
        .map_err(|err| DataError::InvalidArgument(format!("invalid ed25519 pubkey: {err}")))?;
    let payload = canonical_entry_payload(entry);
    verifying_key
        .verify(&payload, &signature)
        .map_err(|_| DataError::Storage(format!("invalid ed25519 signature for {}", entry.id)))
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
        .to_owned();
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

fn derive_reports_url(registry_url: &str, allow_loopback_http: bool) -> Result<String, DataError> {
    let parsed = parse_remote_url(registry_url, allow_loopback_http)?;
    let path = parsed.path_and_query.split('?').next().unwrap_or("/");
    let report_path = if let Some(prefix) = path.strip_suffix("/index.json") {
        if prefix.is_empty() {
            "/reports".to_owned()
        } else {
            format!("{prefix}/reports")
        }
    } else if path.ends_with('/') {
        format!("{path}reports")
    } else {
        format!("{path}/reports")
    };
    let port_part = if (parsed.is_https && parsed.port == 443)
        || (!parsed.is_https && parsed.port == 80)
    {
        String::new()
    } else {
        format!(":{}", parsed.port)
    };
    Ok(format!("{}://{}{}{}", parsed.scheme, parsed.host, port_part, report_path))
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

fn normalize_optional_field(input: Option<String>) -> Option<String> {
    input.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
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
        if let Some(ref url) = config.registry_url {
            let _ = parse_remote_url(url, config.allow_loopback_http)?;
        }
        let trusted_pubkey = match config.trusted_publisher_pubkey_hex.as_deref() {
            Some(hex_str) if !hex_str.trim().is_empty() => Some(parse_ed25519_pubkey_hex(hex_str)?),
            _ => None,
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
            tls_config,
            runtime,
            settings: RwLock::new(MarketplaceSettings {
                registry_url: config.registry_url.map(|u| u.trim().to_owned()),
                trusted_pubkey,
            }),
            cached_index: RwLock::new(None),
            last_source: RwLock::new(None),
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

    pub fn developer_key_path(&self) -> PathBuf {
        self.local_catalog_dir.join("developer-key.json")
    }

    pub fn pending_reports_path(&self) -> PathBuf {
        self.local_catalog_dir.join("pending-reports.json")
    }

    pub fn submissions_root(&self) -> PathBuf {
        self.local_catalog_dir.join("submissions")
    }

    pub fn registry_url(&self) -> Option<String> {
        self.settings.read().registry_url.clone()
    }

    pub fn set_registry_url(&self, url: Option<String>) -> Result<(), DataError> {
        let normalized = match url {
            Some(raw) if !raw.trim().is_empty() => {
                let _ = parse_remote_url(&raw, self.allow_loopback_http)?;
                Some(raw.trim().to_owned())
            }
            _ => None,
        };
        self.settings.write().registry_url = normalized;
        Ok(())
    }

    pub fn set_trusted_publisher_pubkey_hex(
        &self,
        pubkey_hex: Option<String>,
    ) -> Result<(), DataError> {
        let parsed = match pubkey_hex {
            Some(raw) if !raw.trim().is_empty() => Some(parse_ed25519_pubkey_hex(&raw)?),
            _ => None,
        };
        self.settings.write().trusted_pubkey = parsed;
        Ok(())
    }

    pub fn save_developer_identity(&self, identity: &DeveloperIdentity) -> Result<(), DataError> {
        let _ = identity.to_signing_key()?;
        let bytes = serde_json::to_vec_pretty(identity)?;
        atomic_write_file(&self.developer_key_path(), &bytes)
    }

    pub fn load_developer_identity(&self) -> Result<Option<DeveloperIdentity>, DataError> {
        let path = self.developer_key_path();
        if !path.is_file() {
            return Ok(None);
        }
        let bytes = fs::read(path)?;
        let identity: DeveloperIdentity = serde_json::from_slice(&bytes)?;
        let _ = identity.to_signing_key()?;
        Ok(Some(identity))
    }

    pub fn ensure_developer_identity(
        &self,
        display_name: Option<String>,
    ) -> Result<DeveloperIdentity, DataError> {
        if let Some(existing) = self.load_developer_identity()? {
            return Ok(existing);
        }
        let mut seed = [0u8; 32];
        let status = unsafe {
            BCryptGenRandom(
                BCRYPT_ALG_HANDLE::default(),
                &mut seed,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status.is_err() {
            return Err(DataError::Storage(format!(
                "BCryptGenRandom failed: 0x{:x}",
                status.0
            )));
        }
        let signing_key = SigningKey::from_bytes(&seed);
        let identity = DeveloperIdentity::from_signing_key(&signing_key, display_name);
        self.save_developer_identity(&identity)?;
        Ok(identity)
    }

    pub fn local_developer_pubkey_hex(&self) -> Option<String> {
        self.load_developer_identity()
            .ok()
            .flatten()
            .map(|id| id.pubkey_hex.to_ascii_lowercase())
    }

    pub fn is_owned_by_local_user(&self, entry: &MarketplaceEntry) -> bool {
        let Some(owner) = entry.owner_pubkey.as_deref() else {
            return false;
        };
        let Some(local) = self.local_developer_pubkey_hex() else {
            return false;
        };
        owner.trim().eq_ignore_ascii_case(&local)
    }

    pub fn last_source(&self) -> Option<MarketplaceSource> {
        *self.last_source.read()
    }

    pub fn cached_index(&self) -> Option<MarketplaceIndex> {
        self.cached_index.read().clone()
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
        url: String,
        tls_config: Arc<rustls::ClientConfig>,
        max_bytes: usize,
        timeout_dur: Duration,
        allow_loopback_http: bool,
    ) -> Result<Vec<u8>, DataError> {
        let parsed = parse_remote_url(&url, allow_loopback_http)?;
        let fetch_fut = async move {
            let tcp = TcpStream::connect((parsed.host.as_str(), parsed.port)).await?;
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

            let host_header = if (parsed.is_https && parsed.port == 443)
                || (!parsed.is_https && parsed.port == 80)
            {
                parsed.host.clone()
            } else {
                format!("{}:{}", parsed.host, parsed.port)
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
            Ok(out)
        };

        tokio::time::timeout(timeout_dur, fetch_fut)
            .await
            .map_err(|_| DataError::Proxy(format!("marketplace request timed out for {url}")))?
    }

    async fn http_post_json(
        url: String,
        body_bytes: Vec<u8>,
        tls_config: Arc<rustls::ClientConfig>,
        timeout_dur: Duration,
        allow_loopback_http: bool,
    ) -> Result<u16, DataError> {
        let parsed = parse_remote_url(&url, allow_loopback_http)?;
        let post_fut = async move {
            let tcp = TcpStream::connect((parsed.host.as_str(), parsed.port)).await?;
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

            let host_header = if (parsed.is_https && parsed.port == 443)
                || (!parsed.is_https && parsed.port == 80)
            {
                parsed.host.clone()
            } else {
                format!("{}:{}", parsed.host, parsed.port)
            };

            let req = hyper::Request::builder()
                .method(http::Method::POST)
                .uri(&parsed.path_and_query)
                .header(http::header::HOST, host_header)
                .header(http::header::CONTENT_TYPE, "application/json")
                .header(http::header::ACCEPT, "application/json")
                .body(Full::new(Bytes::from(body_bytes)))
                .map_err(|err| DataError::Proxy(err.to_string()))?;

            let resp = sender
                .send_request(req)
                .await
                .map_err(|err| DataError::Proxy(err.to_string()))?;
            let status = resp.status().as_u16();
            conn_handle.abort();
            if !(200..300).contains(&status) {
                return Err(DataError::Proxy(format!(
                    "marketplace report rejected: HTTP {status}"
                )));
            }
            Ok(status)
        };

        tokio::time::timeout(timeout_dur, post_fut)
            .await
            .map_err(|_| DataError::Proxy(format!("marketplace report timed out for {url}")))?
    }

    fn validate_index(&self, index: &MarketplaceIndex) -> Result<(), DataError> {
        if index.schema_version != MARKETPLACE_SCHEMA_VERSION {
            return Err(DataError::Storage(format!(
                "unsupported marketplace schema version: {}",
                index.schema_version
            )));
        }
        let mut seen = BTreeSet::new();
        for entry in &index.plugins {
            validate_plugin_id(&entry.id)?;
            if !seen.insert(entry.id.as_str()) {
                return Err(DataError::InvalidArgument(format!(
                    "duplicate plugin id in catalog: {}",
                    entry.id
                )));
            }
            let _ = parse_sha256_hex(&entry.sha256)?;
            if let Some(ref owner) = entry.owner_pubkey {
                if !owner.trim().is_empty() {
                    let _ = parse_ed25519_pubkey_hex(owner)?;
                }
            }
            validate_metadata_and_invite(
                entry.discord_server.as_deref(),
                &entry.authors,
            )?;
            for asset in &entry.assets {
                let _ = validate_relative_path(&asset.path)?;
                let _ = parse_sha256_hex(&asset.sha256)?;
            }
        }
        Ok(())
    }

    pub fn load_local_index(&self) -> Result<MarketplaceIndex, DataError> {
        let path = self.local_catalog_dir.join("index.json");
        let bytes = fs::read(&path)?;
        let index: MarketplaceIndex = serde_json::from_slice(&bytes)?;
        self.validate_index(&index)?;
        *self.cached_index.write() = Some(index.clone());
        *self.last_source.write() = Some(MarketplaceSource::Local);
        Ok(index)
    }

    pub fn load_index(&self) -> Result<MarketplaceIndex, DataError> {
        let registry_url = self.registry_url();
        if let Some(url) = registry_url {
            let tls = Arc::clone(&self.tls_config);
            let max_bytes = self.max_download_bytes;
            let timeout = self.request_timeout;
            let allow_loopback = self.allow_loopback_http;
            let remote = self.run_blocking(async move {
                Self::http_get_bytes(url, tls, max_bytes, timeout, allow_loopback).await
            });
            match remote.and_then(|bytes| {
                let idx: MarketplaceIndex = serde_json::from_slice(&bytes)?;
                self.validate_index(&idx)?;
                Ok(idx)
            }) {
                Ok(index) => {
                    *self.cached_index.write() = Some(index.clone());
                    *self.last_source.write() = Some(MarketplaceSource::Remote);
                    return Ok(index);
                }
                Err(remote_err) => {
                    if self.local_catalog_dir.join("index.json").is_file() {
                        let index = self.load_local_index()?;
                        *self.last_source.write() = Some(MarketplaceSource::LocalFallback);
                        return Ok(index);
                    }
                    return Err(remote_err);
                }
            }
        }
        self.load_local_index()
    }

    pub async fn load_index_async(&self) -> Result<MarketplaceIndex, DataError> {
        let registry_url = self.registry_url();
        if let Some(url) = registry_url {
            let remote = Self::http_get_bytes(
                url,
                Arc::clone(&self.tls_config),
                self.max_download_bytes,
                self.request_timeout,
                self.allow_loopback_http,
            )
            .await;
            match remote.and_then(|bytes| {
                let idx: MarketplaceIndex = serde_json::from_slice(&bytes)?;
                self.validate_index(&idx)?;
                Ok(idx)
            }) {
                Ok(index) => {
                    *self.cached_index.write() = Some(index.clone());
                    *self.last_source.write() = Some(MarketplaceSource::Remote);
                    return Ok(index);
                }
                Err(remote_err) => {
                    if self.local_catalog_dir.join("index.json").is_file() {
                        let index = self.load_local_index()?;
                        *self.last_source.write() = Some(MarketplaceSource::LocalFallback);
                        return Ok(index);
                    }
                    return Err(remote_err);
                }
            }
        }
        self.load_local_index()
    }

    pub fn search(&self, query: &str, category: Option<MarketplaceCategory>) -> Vec<MarketplaceEntry> {
        let guard = self.cached_index.read();
        match guard.as_ref() {
            Some(index) => filter_entries(&index.plugins, query, category),
            None => Vec::new(),
        }
    }

    pub fn verify_entry(&self, entry: &MarketplaceEntry) -> Result<(), DataError> {
        validate_plugin_id(&entry.id)?;
        let _ = parse_sha256_hex(&entry.sha256)?;
        if let Some(ref owner) = entry.owner_pubkey {
            if !owner.trim().is_empty() {
                let _ = parse_ed25519_pubkey_hex(owner)?;
            }
        }
        validate_metadata_and_invite(
            entry.discord_server.as_deref(),
            &entry.authors,
        )?;
        if !version_satisfies(&self.sunrise_version, &entry.min_sunrise_version) {
            return Err(DataError::InvalidArgument(format!(
                "plugin {} requires Sunrise {} (current {})",
                entry.id, entry.min_sunrise_version, self.sunrise_version
            )));
        }
        if let Some(pubkey) = self.settings.read().trusted_pubkey {
            verify_entry_signature(entry, &pubkey)?;
        }
        for asset in &entry.assets {
            let _ = validate_relative_path(&asset.path)?;
            let _ = parse_sha256_hex(&asset.sha256)?;
        }
        Ok(())
    }

    fn resolve_entry(&self, id: &str) -> Result<MarketplaceEntry, DataError> {
        validate_plugin_id(id)?;
        if self.cached_index.read().is_none() {
            let _ = self.load_index()?;
        }
        self.cached_index
            .read()
            .as_ref()
            .and_then(|idx| idx.plugins.iter().find(|e| e.id == id).cloned())
            .ok_or_else(|| DataError::InvalidArgument(format!("plugin not found in catalog: {id}")))
    }

    fn read_resource_sync(&self, loc: &str) -> Result<Vec<u8>, DataError> {
        if is_url_like(loc) {
            let url = loc.trim().to_owned();
            let tls = Arc::clone(&self.tls_config);
            let max_bytes = self.max_download_bytes;
            let timeout = self.request_timeout;
            let allow_loopback = self.allow_loopback_http;
            self.run_blocking(async move {
                Self::http_get_bytes(url, tls, max_bytes, timeout, allow_loopback).await
            })
        } else {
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
    }

    async fn read_resource_async(&self, loc: &str) -> Result<Vec<u8>, DataError> {
        if is_url_like(loc) {
            Self::http_get_bytes(
                loc.trim().to_owned(),
                Arc::clone(&self.tls_config),
                self.max_download_bytes,
                self.request_timeout,
                self.allow_loopback_http,
            )
            .await
        } else {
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
    }

    fn commit_verified_package(
        &self,
        entry: &MarketplaceEntry,
        bundle_bytes: &[u8],
        asset_payloads: &[(PathBuf, String, Vec<u8>)],
    ) -> Result<InstalledPluginPackage, DataError> {
        verify_sha256_hex(bundle_bytes, &entry.sha256)?;
        for (_, expected_hash, bytes) in asset_payloads {
            verify_sha256_hex(bytes, expected_hash)?;
        }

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

        let write_result = (|| -> Result<Vec<String>, DataError> {
            atomic_write_file(&stage_dir.join("plugin.js"), bundle_bytes)?;
            let mut asset_names = Vec::with_capacity(asset_payloads.len());
            for (rel_path, _, bytes) in asset_payloads {
                let target = stage_dir.join(rel_path);
                atomic_write_file(&target, bytes)?;
                asset_names.push(rel_path.to_string_lossy().replace('\\', "/"));
            }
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
            atomic_write_file(&stage_dir.join("manifest.json"), &manifest_bytes)?;
            Ok(asset_names)
        })();

        let asset_names = match write_result {
            Ok(names) => names,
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
            installed_at_unix: now_unix_secs(),
            source_registry: self.registry_url(),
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

    pub fn install(&self, id: &str) -> Result<InstalledPluginPackage, DataError> {
        let entry = self.resolve_entry(id)?;
        self.verify_entry(&entry)?;
        let bundle_bytes = self.read_resource_sync(&entry.bundle_path_or_url)?;
        let mut asset_payloads = Vec::with_capacity(entry.assets.len());
        for asset in &entry.assets {
            let rel_path = validate_relative_path(&asset.path)?;
            let src = if asset.source.trim().is_empty() {
                asset.path.as_str()
            } else {
                asset.source.as_str()
            };
            let bytes = self.read_resource_sync(src)?;
            asset_payloads.push((rel_path, asset.sha256.clone(), bytes));
        }
        self.commit_verified_package(&entry, &bundle_bytes, &asset_payloads)
    }

    pub async fn install_async(&self, id: &str) -> Result<InstalledPluginPackage, DataError> {
        validate_plugin_id(id)?;
        if self.cached_index.read().is_none() {
            let _ = self.load_index_async().await?;
        }
        let entry = self
            .cached_index
            .read()
            .as_ref()
            .and_then(|idx| idx.plugins.iter().find(|e| e.id == id).cloned())
            .ok_or_else(|| {
                DataError::InvalidArgument(format!("plugin not found in catalog: {id}"))
            })?;
        self.verify_entry(&entry)?;
        let bundle_bytes = self.read_resource_async(&entry.bundle_path_or_url).await?;
        let mut asset_payloads = Vec::with_capacity(entry.assets.len());
        for asset in &entry.assets {
            let rel_path = validate_relative_path(&asset.path)?;
            let src = if asset.source.trim().is_empty() {
                asset.path.as_str()
            } else {
                asset.source.as_str()
            };
            let bytes = self.read_resource_async(src).await?;
            asset_payloads.push((rel_path, asset.sha256.clone(), bytes));
        }
        self.commit_verified_package(&entry, &bundle_bytes, &asset_payloads)
    }

    pub fn uninstall(&self, id: &str) -> Result<bool, DataError> {
        validate_plugin_id(id)?;
        let mut registry = self.load_installed_registry()?;
        let removed_record = registry.plugins.remove(id).is_some();
        let target_dir = self.installed_root.join(id);
        let removed_dir = if target_dir.exists() {
            fs::remove_dir_all(&target_dir)?;
            true
        } else {
            false
        };
        if removed_record {
            self.save_installed_registry(&registry)?;
        }
        Ok(removed_record || removed_dir)
    }

    pub fn load_installed_registry(&self) -> Result<InstalledRegistry, DataError> {
        let path = self.installed_state_path();
        if !path.exists() {
            return Ok(InstalledRegistry::default());
        }
        let bytes = fs::read(path)?;
        let registry: InstalledRegistry = serde_json::from_slice(&bytes)?;
        Ok(registry)
    }

    fn save_installed_registry(&self, registry: &InstalledRegistry) -> Result<(), DataError> {
        let bytes = serde_json::to_vec_pretty(registry)?;
        atomic_write_file(&self.installed_state_path(), &bytes)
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
        let entry_path = self.installed_root.join(&record.id).join(&record.entry);
        if !entry_path.is_file() {
            return Ok(false);
        }
        let bytes = fs::read(entry_path)?;
        if verify_sha256_hex(&bytes, &record.sha256).is_err() {
            return Ok(false);
        }
        for rel in &record.assets {
            let Ok(asset_rel) = validate_relative_path(rel) else {
                return Ok(false);
            };
            if !self.installed_root.join(&record.id).join(asset_rel).is_file() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn build_report(&self, plugin_id: &str, reason: ReportReason, details: &str) -> Result<PluginReport, DataError> {
        validate_plugin_id(plugin_id)?;
        let trimmed = details.trim();
        if trimmed.is_empty() {
            return Err(DataError::InvalidArgument(
                "report details must not be empty".to_owned(),
            ));
        }
        if trimmed.chars().count() > DEFAULT_MAX_REPORT_DETAILS_CHARS {
            return Err(DataError::InvalidArgument(format!(
                "report details exceed {DEFAULT_MAX_REPORT_DETAILS_CHARS} characters"
            )));
        }
        Ok(PluginReport {
            plugin_id: plugin_id.to_owned(),
            reason,
            details: trimmed.to_owned(),
            submitted_at_unix: now_unix_secs(),
            reporter_pubkey_hex: self.local_developer_pubkey_hex(),
        })
    }

    fn queue_report_offline(&self, report: &PluginReport) -> Result<ReportSubmissionOutcome, DataError> {
        let path = self.pending_reports_path();
        let mut reports = self.load_pending_reports()?;
        reports.push(report.clone());
        let bytes = serde_json::to_vec_pretty(&reports)?;
        atomic_write_file(&path, &bytes)?;
        Ok(ReportSubmissionOutcome::QueuedOffline { path })
    }

    pub fn load_pending_reports(&self) -> Result<Vec<PluginReport>, DataError> {
        let path = self.pending_reports_path();
        if !path.is_file() {
            return Ok(Vec::new());
        }
        let bytes = fs::read(path)?;
        let reports: Vec<PluginReport> = serde_json::from_slice(&bytes)?;
        Ok(reports)
    }

    pub fn submit_report(
        &self,
        plugin_id: &str,
        reason: ReportReason,
        details: &str,
    ) -> Result<ReportSubmissionOutcome, DataError> {
        let report = self.build_report(plugin_id, reason, details)?;
        if let Some(registry_url) = self.registry_url() {
            if let Ok(reports_url) = derive_reports_url(&registry_url, self.allow_loopback_http) {
                if let Ok(payload) = serde_json::to_vec(&report) {
                    let tls = Arc::clone(&self.tls_config);
                    let timeout = self.request_timeout;
                    let allow_loopback = self.allow_loopback_http;
                    if let Ok(status) = self.run_blocking(async move {
                        Self::http_post_json(reports_url, payload, tls, timeout, allow_loopback)
                            .await
                    }) {
                        return Ok(ReportSubmissionOutcome::SentRemote { status });
                    }
                }
            }
        }
        self.queue_report_offline(&report)
    }

    pub async fn submit_report_async(
        &self,
        plugin_id: &str,
        reason: ReportReason,
        details: &str,
    ) -> Result<ReportSubmissionOutcome, DataError> {
        let report = self.build_report(plugin_id, reason, details)?;
        if let Some(registry_url) = self.registry_url() {
            if let Ok(reports_url) = derive_reports_url(&registry_url, self.allow_loopback_http) {
                if let Ok(payload) = serde_json::to_vec(&report) {
                    if let Ok(status) = Self::http_post_json(
                        reports_url,
                        payload,
                        Arc::clone(&self.tls_config),
                        self.request_timeout,
                        self.allow_loopback_http,
                    )
                    .await
                    {
                        return Ok(ReportSubmissionOutcome::SentRemote { status });
                    }
                }
            }
        }
        self.queue_report_offline(&report)
    }

    pub fn validate_and_package_submission(
        &self,
        submission_dir: &Path,
    ) -> Result<PackagedSubmission, DataError> {
        let manifest_path = resolve_contained_file(submission_dir, "sunrise.manifest.json")?;
        let manifest_bytes = fs::read(manifest_path)?;
        let manifest: SubmissionManifest = serde_json::from_slice(&manifest_bytes)?;

        validate_plugin_id(&manifest.id)?;
        if manifest.name.trim().is_empty() {
            return Err(DataError::InvalidArgument("plugin name empty".to_owned()));
        }
        if parse_semver(&manifest.version).is_none() {
            return Err(DataError::InvalidArgument(format!(
                "invalid semver version: {}",
                manifest.version
            )));
        }
        if manifest.description.trim().is_empty() {
            return Err(DataError::InvalidArgument(
                "plugin description empty".to_owned(),
            ));
        }
        let discord_server = normalize_optional_field(manifest.discord_server);
        validate_metadata_and_invite(discord_server.as_deref(), &manifest.authors)?;
        for perm in &manifest.permissions {
            let trimmed = perm.trim();
            if trimmed.is_empty()
                || !trimmed
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
            {
                return Err(DataError::InvalidArgument(format!(
                    "invalid permission identifier: {perm}"
                )));
            }
        }

        let entry_rel = manifest.entry.as_deref().unwrap_or("plugin.js");
        let entry_path = resolve_contained_file(submission_dir, entry_rel)?;
        let entry_meta = fs::metadata(&entry_path)?;
        if entry_meta.len() as usize > self.max_download_bytes {
            return Err(DataError::QuotaExceeded(format!(
                "submission bundle exceeds limit: {} > {}",
                entry_meta.len(),
                self.max_download_bytes
            )));
        }
        let bundle_bytes = fs::read(&entry_path)?;
        if bundle_bytes.is_empty() {
            return Err(DataError::InvalidArgument("plugin bundle is empty".to_owned()));
        }

        let readme_markdown = match manifest.readme.as_deref() {
            Some(rel) => {
                let path = resolve_contained_file(submission_dir, rel)?;
                fs::read_to_string(path)?
            }
            None => {
                let default_readme = submission_dir.join("README.md");
                if default_readme.is_file() {
                    let path = resolve_contained_file(submission_dir, "README.md")?;
                    fs::read_to_string(path)?
                } else {
                    String::new()
                }
            }
        };

        let mut asset_payloads = Vec::with_capacity(manifest.assets.len());
        let mut entry_assets = Vec::with_capacity(manifest.assets.len());
        for rel in &manifest.assets {
            let clean_rel = validate_relative_path(rel)?;
            let src_path = resolve_contained_file(submission_dir, rel)?;
            let bytes = fs::read(src_path)?;
            let normalized = clean_rel.to_string_lossy().replace('\\', "/");
            entry_assets.push(MarketplaceAsset {
                path: normalized.clone(),
                sha256: compute_sha256_hex(&bytes),
                source: format!("packages/{}/{normalized}", manifest.id),
            });
            asset_payloads.push((normalized, bytes));
        }

        let dev_identity = self.load_developer_identity()?;
        let dev_pubkey = dev_identity
            .as_ref()
            .map(|id| id.pubkey_hex.to_ascii_lowercase());
        let author = if !manifest.author.trim().is_empty() {
            manifest.author.trim().to_owned()
        } else {
            manifest
                .authors
                .first()
                .map(|a| a.name.clone())
                .unwrap_or_default()
        };
        let min_sunrise_version = if manifest.min_sunrise_version.trim().is_empty() {
            DEFAULT_SUNRISE_VERSION.to_owned()
        } else {
            if parse_semver(&manifest.min_sunrise_version).is_none() {
                return Err(DataError::InvalidArgument(format!(
                    "invalid min_sunrise_version: {}",
                    manifest.min_sunrise_version
                )));
            }
            manifest.min_sunrise_version.trim().to_owned()
        };

        let mut entry = MarketplaceEntry {
            id: manifest.id.clone(),
            name: manifest.name.trim().to_owned(),
            version: manifest.version.trim().to_owned(),
            author,
            authors: manifest.authors,
            description: manifest.description.trim().to_owned(),
            readme_markdown: readme_markdown.clone(),
            category: manifest.category,
            permissions: manifest.permissions,
            subscribed_events: manifest.subscribed_events,
            sha256: compute_sha256_hex(&bundle_bytes),
            signature_ed25519: None,
            owner_pubkey: dev_pubkey,
            discord_server,
            bundle_path_or_url: format!("packages/{}/{}.js", manifest.id, manifest.id),
            assets: entry_assets,
            min_sunrise_version,
        };
        if let Some(identity) = dev_identity {
            let signing_key = identity.to_signing_key()?;
            entry.signature_ed25519 = Some(sign_entry_ed25519(&entry, &signing_key));
        }

        let output_dir = self.submissions_root().join(&entry.id);
        fs::create_dir_all(&output_dir)?;
        atomic_write_file(&output_dir.join(format!("{}.js", entry.id)), &bundle_bytes)?;
        atomic_write_file(&output_dir.join("sunrise.manifest.json"), &manifest_bytes)?;
        if !readme_markdown.is_empty() {
            atomic_write_file(&output_dir.join("README.md"), readme_markdown.as_bytes())?;
        }
        for (rel, bytes) in &asset_payloads {
            atomic_write_file(&output_dir.join(validate_relative_path(rel)?), bytes)?;
        }
        atomic_write_file(
            &output_dir.join("entry.json"),
            &serde_json::to_vec_pretty(&entry)?,
        )?;

        Ok(PackagedSubmission {
            entry,
            bundle_bytes,
            readme_markdown,
            asset_payloads,
            output_dir,
        })
    }

    pub fn update_owned_listing(
        &self,
        patch: MarketplaceEntryPatch,
    ) -> Result<MarketplaceEntry, DataError> {
        validate_plugin_id(&patch.id)?;
        let identity = self.load_developer_identity()?.ok_or_else(|| {
            DataError::Storage("no local developer identity configured".to_owned())
        })?;
        let signing_key = identity.to_signing_key()?;

        let mut index = self.load_local_index()?;
        let pos = index
            .plugins
            .iter()
            .position(|e| e.id == patch.id)
            .ok_or_else(|| {
                DataError::InvalidArgument(format!("plugin not found in local catalog: {}", patch.id))
            })?;
        let mut entry = index.plugins[pos].clone();
        if !entry
            .owner_pubkey
            .as_deref()
            .map(|o| o.trim().eq_ignore_ascii_case(&identity.pubkey_hex))
            .unwrap_or(false)
        {
            return Err(DataError::DisallowedHost(format!(
                "local developer key does not own plugin {}",
                patch.id
            )));
        }

        if let Some(name) = patch.name {
            if name.trim().is_empty() {
                return Err(DataError::InvalidArgument("plugin name empty".to_owned()));
            }
            entry.name = name.trim().to_owned();
        }
        if let Some(version) = patch.version {
            if parse_semver(&version).is_none() {
                return Err(DataError::InvalidArgument(format!(
                    "invalid semver version: {version}"
                )));
            }
            entry.version = version.trim().to_owned();
        }
        if let Some(desc) = patch.description {
            if desc.trim().is_empty() {
                return Err(DataError::InvalidArgument(
                    "plugin description empty".to_owned(),
                ));
            }
            entry.description = desc.trim().to_owned();
        }
        if let Some(readme) = patch.readme_markdown {
            entry.readme_markdown = readme;
        }
        if let Some(authors) = patch.authors {
            entry.author = authors.first().map(|a| a.name.clone()).unwrap_or_default();
            entry.authors = authors;
        }
        if let Some(discord) = patch.discord_server {
            entry.discord_server = normalize_optional_field(discord);
        }

        validate_metadata_and_invite(entry.discord_server.as_deref(), &entry.authors)?;

        entry.signature_ed25519 = Some(sign_entry_ed25519(&entry, &signing_key));
        index.plugins[pos] = entry.clone();
        self.validate_index(&index)?;

        let bytes = serde_json::to_vec_pretty(&index)?;
        atomic_write_file(&self.local_catalog_dir.join("index.json"), &bytes)?;
        *self.cached_index.write() = Some(index);
        Ok(entry)
    }
}
