pub mod ca;
mod current_call;
pub mod error;
pub mod fetch;
pub(crate) mod http_client;
pub mod marketplace;
pub mod proto;
pub mod proxy;
pub mod rest;
mod presences;
mod server_mutes;
pub mod shadow_store;
pub mod storage;
pub mod stream_codec;
pub mod telemetry_blocker;
pub mod vault;

use std::path::Path;
use std::sync::Arc;

use sunrise_abi::{BridgeError, StorageProvider};

pub use ca::{
    ALLOWED_PROXY_HOSTS, EphemeralCa, LeafCertBundle, is_allowed_proxy_host,
    is_valid_dns_hostname, normalize_dns_host, sha256_bytes,
};
pub use error::DataError;
pub use fetch::{FETCH_TIMEOUT, FetchOptions, FetchReply, PluginHttp};
pub use marketplace::{
    CATALOG_URL, DEFAULT_MAX_DOWNLOAD_BYTES, DEFAULT_REQUEST_TIMEOUT_SECS, DEFAULT_SUNRISE_VERSION,
    INSTALLED_SCHEMA_VERSION, InstalledPluginPackage, InstalledPluginRecord, InstalledRegistry,
    MARKETPLACE_SCHEMA_VERSION, MarketplaceAsset, MarketplaceAuthor, MarketplaceCategory,
    MarketplaceClient, MarketplaceConfig, MarketplaceEntry, MarketplaceIndex, MarketplacePackage,
    MarketplaceSource, PooledDownloader,
    compute_sha256_hex, download, download_async, download_runtime_handle, filter_entries,
    parse_sha256_hex, sanitize_discord_invite,
    validate_plugin_id, validate_relative_path, verify_sha256_hex, version_satisfies,
};
pub use proto::{
    DEFAULT_SYNTHETIC_QUEUE_CAP, EventPredicate, GatewayDirection, GatewayHook, GatewayMeta,
    GatewayPipeline, GatewayPipelineMetrics, HIGH_FREQUENCY_EVENTS, HookRegistrationId,
    extract_gateway_meta, is_high_frequency_event, parse_snowflake_value,
};
pub use proxy::{LoopbackProxy, LoopbackProxyConfig, UpstreamOverride};
pub use rest::{
    BucketState, HttpRestTransport, RateLimitTracker, RestAllowlist, RestHookId, RestHookOutcome,
    RestPipeline, RestResponseHookOutcome, RestTransport, TokenBlindRestClient, TransportDone,
    is_scrubbed_header, route_bucket_key, scrub_btree_headers, scrub_header_map,
    scrub_request_for_plugin, scrub_response_for_plugin,
};
pub use shadow_store::{
    DEFAULT_DELETED_TOMBSTONE_CAP, DEFAULT_EDIT_HISTORY_CAP, DEFAULT_MESSAGE_LRU_CAPACITY,
    ShadowStore,
};
pub use storage::{
    DEFAULT_MAX_CONFIG_BYTES, DEFAULT_PLUGIN_QUOTA_BYTES, JsonConfigStore, MAX_SEGMENT_BYTES,
    RedbKvStore, atomic_write_file, validate_segment,
};
pub use stream_codec::{
    GatewayCompression, GatewayStreamRelay, InboundWireResult, SeqTracker, ZLIB_FLUSH_SUFFIX,
    ZlibStreamCompressor, ZlibStreamDecompressor, ZstdStreamCompressor, ZstdStreamDecompressor,
};
pub use telemetry_blocker::{
    BLOCKED_TELEMETRY_HOSTS, BLOCKED_TELEMETRY_PATH_PREFIXES, BlockedCategory, TelemetryBlockStats,
    TelemetryBlocker,
};
pub use vault::{
    DEFAULT_MAX_NAMESPACE_SECRET_BYTES, DEFAULT_MAX_SECRET_VALUE_BYTES,
    DEFAULT_MAX_SECRETS_PER_NAMESPACE, MAX_SECRET_KEY_BYTES, PlatformSecretVault, VaultBackend,
};

pub struct SunriseStorageBundle {
    pub configs: Arc<JsonConfigStore>,
    pub kv: Arc<RedbKvStore>,
    pub vault: Arc<PlatformSecretVault>,
}

impl SunriseStorageBundle {
    pub fn open(root_dir: impl AsRef<Path>, default_quota_bytes: u64) -> Result<Self, DataError> {
        let root = root_dir.as_ref();
        let configs = Arc::new(JsonConfigStore::new(root.join("config"))?);
        let kv = Arc::new(RedbKvStore::open(
            root.join("sunrise_kv.redb"),
            default_quota_bytes,
        )?);
        let vault = Arc::new(PlatformSecretVault::from_env(root.join("secrets"))?);
        Ok(Self { configs, kv, vault })
    }
}

impl StorageProvider for SunriseStorageBundle {
    fn kv_get(&self, namespace: &str, key: &str) -> Result<Option<String>, BridgeError> {
        self.kv.get(namespace, key).map_err(Into::into)
    }

    fn kv_set(
        &self,
        namespace: &str,
        key: &str,
        value_json: &str,
        ttl_secs: Option<u64>,
    ) -> Result<(), BridgeError> {
        self.kv
            .set(namespace, key, value_json, ttl_secs)
            .map_err(Into::into)
    }

    fn kv_delete(&self, namespace: &str, key: &str) -> Result<(), BridgeError> {
        self.kv.delete(namespace, key).map_err(Into::into)
    }

    fn kv_list_keys(&self, namespace: &str, prefix: &str) -> Result<Vec<String>, BridgeError> {
        self.kv.list_keys(namespace, prefix).map_err(Into::into)
    }

    fn kv_bytes_used(&self, namespace: &str) -> Result<u64, BridgeError> {
        self.kv.bytes_used(namespace).map_err(Into::into)
    }

    fn config_get(&self, plugin_id: &str) -> Result<Option<String>, BridgeError> {
        self.configs.get(plugin_id).map_err(Into::into)
    }

    fn config_set(&self, plugin_id: &str, config_json: &str) -> Result<(), BridgeError> {
        self.configs
            .set(plugin_id, config_json)
            .map_err(Into::into)
    }

    fn secret_get(&self, namespace: &str, key: &str) -> Result<Option<String>, BridgeError> {
        self.vault.get(namespace, key).map_err(Into::into)
    }

    fn secret_set(&self, namespace: &str, key: &str, value: &str) -> Result<(), BridgeError> {
        self.vault.set(namespace, key, value).map_err(Into::into)
    }

    fn secret_delete(&self, namespace: &str, key: &str) -> Result<(), BridgeError> {
        self.vault.delete(namespace, key).map_err(Into::into)
    }
}

pub fn crate_name() -> &'static str {
    "sunrise-data"
}
