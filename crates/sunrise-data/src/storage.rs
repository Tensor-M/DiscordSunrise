use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::DashMap;
use redb::{Database, ReadableTable, TableDefinition};
use serde_json::Value;

use crate::error::DataError;

pub const DEFAULT_PLUGIN_QUOTA_BYTES: u64 = 16 * 1024 * 1024;

const KV_TABLE: TableDefinition<&str, &[u8]> = TableDefinition::new("sunrise_kv");
const NS_USAGE_TABLE: TableDefinition<&str, u64> = TableDefinition::new("sunrise_ns_usage");
const EXPIRY_INDEX_TABLE: TableDefinition<(&str, u64, &str), u64> =
    TableDefinition::new("sunrise_kv_expiry_idx");
const META_TABLE: TableDefinition<&str, u64> = TableDefinition::new("sunrise_kv_meta");
const EXPIRY_INDEX_VERSION_KEY: &str = "expiry_index_version";
const EXPIRY_INDEX_VERSION: u64 = 1;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn validate_segment(label: &str, value: &str) -> Result<(), DataError> {
    if value.is_empty()
        || value.contains('\0')
        || value.contains('/')
        || value.contains('\\')
        || value.contains("..")
    {
        return Err(DataError::InvalidArgument(format!("invalid {label}: {value}")));
    }
    Ok(())
}

pub fn atomic_write_file(target: &Path, bytes: &[u8]) -> Result<(), DataError> {
    let parent = target
        .parent()
        .ok_or_else(|| DataError::Storage("target path missing parent".to_string()))?;
    fs::create_dir_all(parent)?;
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp_path = parent.join(format!(".{file_name}.tmp.{pid}.{seq}"));
    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(DataError::Io(err));
    }
    Ok(())
}

pub struct JsonConfigStore {
    root_dir: PathBuf,
}

impl JsonConfigStore {
    pub fn new(root_dir: impl Into<PathBuf>) -> Result<Self, DataError> {
        let root_dir = root_dir.into();
        fs::create_dir_all(&root_dir)?;
        Ok(Self { root_dir })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn config_path(&self, plugin_id: &str) -> Result<PathBuf, DataError> {
        validate_segment("plugin_id", plugin_id)?;
        Ok(self.root_dir.join(format!("{plugin_id}.json")))
    }

    pub fn get(&self, plugin_id: &str) -> Result<Option<String>, DataError> {
        let path = self.config_path(plugin_id)?;
        if !path.exists() {
            return Ok(None);
        }
        let text = fs::read_to_string(path)?;
        Ok(Some(text))
    }

    pub fn set(&self, plugin_id: &str, config_json: &str) -> Result<(), DataError> {
        serde_json::from_str::<Value>(config_json)?;
        let path = self.config_path(plugin_id)?;
        atomic_write_file(&path, config_json.as_bytes())
    }

    pub fn delete(&self, plugin_id: &str) -> Result<(), DataError> {
        let path = self.config_path(plugin_id)?;
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

fn system_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn encode_kv_entry(expires_at: u64, value_json: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + value_json.len());
    out.extend_from_slice(&expires_at.to_le_bytes());
    out.extend_from_slice(value_json.as_bytes());
    out
}

fn decode_kv_header(raw: &[u8]) -> Result<(u64, usize), DataError> {
    if raw.len() < 8 {
        return Err(DataError::Storage("corrupt kv record header".to_string()));
    }
    let mut ts_bytes = [0u8; 8];
    ts_bytes.copy_from_slice(&raw[..8]);
    let expires_at = u64::from_le_bytes(ts_bytes);
    Ok((expires_at, raw.len() - 8))
}

fn decode_kv_entry(raw: &[u8]) -> Result<(u64, &str), DataError> {
    let (expires_at, _) = decode_kv_header(raw)?;
    let value = std::str::from_utf8(&raw[8..])
        .map_err(|err| DataError::Storage(format!("corrupt kv utf-8: {err}")))?;
    Ok((expires_at, value))
}

fn is_expired(expires_at: u64, now_secs: u64) -> bool {
    expires_at != 0 && now_secs >= expires_at
}

fn composite_key(namespace: &str, key: &str) -> Result<String, DataError> {
    validate_segment("namespace", namespace)?;
    if key.is_empty() || key.contains('\0') {
        return Err(DataError::InvalidArgument(format!("invalid key: {key}")));
    }
    Ok(format!("{namespace}\0{key}"))
}

fn entry_size_len(key: &str, value_len: usize) -> u64 {
    (key.len() + value_len) as u64
}

fn entry_size(key: &str, value_json: &str) -> u64 {
    entry_size_len(key, value_json.len())
}

pub struct RedbKvStore {
    db: Database,
    default_quota_bytes: u64,
    namespace_quotas: DashMap<String, u64>,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl RedbKvStore {
    pub fn open(path: impl AsRef<Path>, default_quota_bytes: u64) -> Result<Self, DataError> {
        Self::open_with_clock(path, default_quota_bytes, Arc::new(system_unix_secs))
    }

    pub fn open_with_clock(
        path: impl AsRef<Path>,
        default_quota_bytes: u64,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Result<Self, DataError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let db = Database::create(path).map_err(|err| DataError::Storage(err.to_string()))?;
        let write_txn = db
            .begin_write()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        {
            let kv = write_txn
                .open_table(KV_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut usage_tbl = write_txn
                .open_table(NS_USAGE_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut expiry_idx = write_txn
                .open_table(EXPIRY_INDEX_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut meta = write_txn
                .open_table(META_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;

            let indexed = meta
                .get(EXPIRY_INDEX_VERSION_KEY)
                .map_err(|err| DataError::Storage(err.to_string()))?
                .map(|g| g.value())
                .unwrap_or(0)
                >= EXPIRY_INDEX_VERSION;
            if !indexed {
                let mut ns_totals: BTreeMap<String, u64> = BTreeMap::new();
                let iter = kv
                    .iter()
                    .map_err(|err| DataError::Storage(err.to_string()))?;
                for item in iter {
                    let (k, v) = item.map_err(|err| DataError::Storage(err.to_string()))?;
                    let Some((ns, logical_key)) = k.value().split_once('\0') else {
                        continue;
                    };
                    let (expires_at, val_len) = decode_kv_header(v.value())?;
                    let sz = entry_size_len(logical_key, val_len);
                    let total = ns_totals.entry(ns.to_string()).or_insert(0);
                    *total = total.saturating_add(sz);
                    if expires_at != 0 {
                        expiry_idx
                            .insert((ns, expires_at, logical_key), sz)
                            .map_err(|err| DataError::Storage(err.to_string()))?;
                    }
                }
                for (ns, total) in ns_totals {
                    usage_tbl
                        .insert(ns.as_str(), total)
                        .map_err(|err| DataError::Storage(err.to_string()))?;
                }
                meta.insert(EXPIRY_INDEX_VERSION_KEY, EXPIRY_INDEX_VERSION)
                    .map_err(|err| DataError::Storage(err.to_string()))?;
            }
        }
        write_txn
            .commit()
            .map_err(|err| DataError::Storage(err.to_string()))?;

        Ok(Self {
            db,
            default_quota_bytes,
            namespace_quotas: DashMap::new(),
            clock,
        })
    }

    pub fn set_namespace_quota(&self, namespace: &str, max_bytes: u64) -> Result<(), DataError> {
        validate_segment("namespace", namespace)?;
        self.namespace_quotas
            .insert(namespace.to_string(), max_bytes);
        Ok(())
    }

    pub fn namespace_quota(&self, namespace: &str) -> u64 {
        self.namespace_quotas
            .get(namespace)
            .map(|v| *v)
            .unwrap_or(self.default_quota_bytes)
    }

    fn now_secs(&self) -> u64 {
        (self.clock)()
    }

    fn sweep_namespace_expired(
        kv: &mut redb::Table<&str, &[u8]>,
        usage_tbl: &mut redb::Table<&str, u64>,
        expiry_idx: &mut redb::Table<(&str, u64, &str), u64>,
        namespace: &str,
        now_secs: u64,
    ) -> Result<usize, DataError> {
        let mut expired: Vec<(u64, String, u64)> = Vec::new();
        {
            let iter = expiry_idx
                .range((namespace, 1u64, "")..)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            for item in iter {
                let (k, v) = item.map_err(|err| DataError::Storage(err.to_string()))?;
                let (ns, exp, logical_key) = k.value();
                if ns != namespace || exp > now_secs {
                    break;
                }
                expired.push((exp, logical_key.to_string(), v.value()));
            }
        }
        let mut reclaimed = 0u64;
        for (exp, logical_key, sz) in &expired {
            let comp = format!("{namespace}\0{logical_key}");
            kv.remove(comp.as_str())
                .map_err(|err| DataError::Storage(err.to_string()))?;
            expiry_idx
                .remove((namespace, *exp, logical_key.as_str()))
                .map_err(|err| DataError::Storage(err.to_string()))?;
            reclaimed = reclaimed.saturating_add(*sz);
        }
        if !expired.is_empty() {
            let current = usage_tbl
                .get(namespace)
                .map_err(|err| DataError::Storage(err.to_string()))?
                .map(|g| g.value())
                .unwrap_or(0);
            let next = current.saturating_sub(reclaimed);
            usage_tbl
                .insert(namespace, next)
                .map_err(|err| DataError::Storage(err.to_string()))?;
        }
        Ok(expired.len())
    }

    pub fn get(&self, namespace: &str, key: &str) -> Result<Option<String>, DataError> {
        let comp = composite_key(namespace, key)?;
        let now = self.now_secs();
        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let table = read_txn
            .open_table(KV_TABLE)
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let guard = table
            .get(comp.as_str())
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let Some(value_guard) = guard else {
            return Ok(None);
        };
        let (expires_at, value_str) = decode_kv_entry(value_guard.value())?;
        if is_expired(expires_at, now) {
            drop(value_guard);
            drop(table);
            drop(read_txn);
            let _ = self.delete(namespace, key);
            return Ok(None);
        }
        Ok(Some(value_str.to_string()))
    }

    pub fn set(
        &self,
        namespace: &str,
        key: &str,
        value_json: &str,
        ttl_secs: Option<u64>,
    ) -> Result<(), DataError> {
        let comp = composite_key(namespace, key)?;
        let now = self.now_secs();
        let expires_at = match ttl_secs {
            Some(secs) if secs > 0 => now.saturating_add(secs),
            Some(_) => now.max(1),
            None => 0,
        };
        let quota = self.namespace_quota(namespace);
        let new_size = entry_size(key, value_json);
        let encoded = encode_kv_entry(expires_at, value_json);

        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        {
            let mut kv = write_txn
                .open_table(KV_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut usage_tbl = write_txn
                .open_table(NS_USAGE_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut expiry_idx = write_txn
                .open_table(EXPIRY_INDEX_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;

            Self::sweep_namespace_expired(
                &mut kv,
                &mut usage_tbl,
                &mut expiry_idx,
                namespace,
                now,
            )?;

            let prev = kv
                .get(comp.as_str())
                .map_err(|err| DataError::Storage(err.to_string()))?
                .map(|g| {
                    decode_kv_header(g.value())
                        .map(|(exp, val_len)| (exp, entry_size_len(key, val_len)))
                })
                .transpose()?;
            let (prev_expires_at, prev_size) = prev.unwrap_or((0, 0));
            let current_usage = usage_tbl
                .get(namespace)
                .map_err(|err| DataError::Storage(err.to_string()))?
                .map(|g| g.value())
                .unwrap_or(0);
            let projected = current_usage
                .saturating_sub(prev_size)
                .saturating_add(new_size);
            if projected > quota {
                return Err(DataError::QuotaExceeded(format!(
                    "namespace {namespace}: {projected} > {quota} bytes"
                )));
            }

            if prev_expires_at != 0 && prev_expires_at != expires_at {
                expiry_idx
                    .remove((namespace, prev_expires_at, key))
                    .map_err(|err| DataError::Storage(err.to_string()))?;
            }
            if expires_at != 0 {
                expiry_idx
                    .insert((namespace, expires_at, key), new_size)
                    .map_err(|err| DataError::Storage(err.to_string()))?;
            }

            kv.insert(comp.as_str(), encoded.as_slice())
                .map_err(|err| DataError::Storage(err.to_string()))?;
            usage_tbl
                .insert(namespace, projected)
                .map_err(|err| DataError::Storage(err.to_string()))?;
        }
        write_txn
            .commit()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        Ok(())
    }

    pub fn delete(&self, namespace: &str, key: &str) -> Result<(), DataError> {
        let comp = composite_key(namespace, key)?;
        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        {
            let mut kv = write_txn
                .open_table(KV_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut usage_tbl = write_txn
                .open_table(NS_USAGE_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut expiry_idx = write_txn
                .open_table(EXPIRY_INDEX_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let removed = kv
                .remove(comp.as_str())
                .map_err(|err| DataError::Storage(err.to_string()))?
                .map(|g| {
                    decode_kv_header(g.value())
                        .map(|(exp, val_len)| (exp, entry_size_len(key, val_len)))
                })
                .transpose()?;
            if let Some((removed_expires_at, removed_size)) = removed {
                if removed_expires_at != 0 {
                    expiry_idx
                        .remove((namespace, removed_expires_at, key))
                        .map_err(|err| DataError::Storage(err.to_string()))?;
                }
                if removed_size > 0 {
                    let current = usage_tbl
                        .get(namespace)
                        .map_err(|err| DataError::Storage(err.to_string()))?
                        .map(|g| g.value())
                        .unwrap_or(0);
                    usage_tbl
                        .insert(namespace, current.saturating_sub(removed_size))
                        .map_err(|err| DataError::Storage(err.to_string()))?;
                }
            }
        }
        write_txn
            .commit()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        Ok(())
    }

    pub fn list_keys(&self, namespace: &str, prefix: &str) -> Result<Vec<String>, DataError> {
        validate_segment("namespace", namespace)?;
        let now = self.now_secs();
        let ns_prefix = format!("{namespace}\0");
        let range_start = format!("{ns_prefix}{prefix}");
        let range_end = format!("{namespace}\x01");
        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let kv = read_txn
            .open_table(KV_TABLE)
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let mut keys = Vec::new();
        let iter = kv
            .range(range_start.as_str()..range_end.as_str())
            .map_err(|err| DataError::Storage(err.to_string()))?;
        for item in iter {
            let (k, v) = item.map_err(|err| DataError::Storage(err.to_string()))?;
            let Some(logical_key) = k.value().strip_prefix(&ns_prefix) else {
                continue;
            };
            if !logical_key.starts_with(prefix) {
                break;
            }
            let (expires_at, _) = decode_kv_header(v.value())?;
            if !is_expired(expires_at, now) {
                keys.push(logical_key.to_string());
            }
        }
        Ok(keys)
    }

    pub fn bytes_used(&self, namespace: &str) -> Result<u64, DataError> {
        validate_segment("namespace", namespace)?;
        let now = self.now_secs();
        let read_txn = self
            .db
            .begin_read()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let usage_tbl = read_txn
            .open_table(NS_USAGE_TABLE)
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let usage = usage_tbl
            .get(namespace)
            .map_err(|err| DataError::Storage(err.to_string()))?
            .map(|g| g.value())
            .unwrap_or(0);
        if usage == 0 {
            return Ok(0);
        }
        let expiry_idx = read_txn
            .open_table(EXPIRY_INDEX_TABLE)
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let mut expired_bytes = 0u64;
        let iter = expiry_idx
            .range((namespace, 1u64, "")..)
            .map_err(|err| DataError::Storage(err.to_string()))?;
        for item in iter {
            let (k, v) = item.map_err(|err| DataError::Storage(err.to_string()))?;
            let (ns, exp, _) = k.value();
            if ns != namespace || exp > now {
                break;
            }
            expired_bytes = expired_bytes.saturating_add(v.value());
        }
        Ok(usage.saturating_sub(expired_bytes))
    }

    pub fn purge_expired(&self) -> Result<usize, DataError> {
        let now = self.now_secs();
        let write_txn = self
            .db
            .begin_write()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        let removed_count = {
            let mut kv = write_txn
                .open_table(KV_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut usage_tbl = write_txn
                .open_table(NS_USAGE_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let mut expiry_idx = write_txn
                .open_table(EXPIRY_INDEX_TABLE)
                .map_err(|err| DataError::Storage(err.to_string()))?;
            let namespaces: Vec<String> = {
                let iter = usage_tbl
                    .iter()
                    .map_err(|err| DataError::Storage(err.to_string()))?;
                let mut out = Vec::new();
                for item in iter {
                    let (k, _) = item.map_err(|err| DataError::Storage(err.to_string()))?;
                    out.push(k.value().to_string());
                }
                out
            };
            let mut total_removed = 0usize;
            for ns in &namespaces {
                total_removed += Self::sweep_namespace_expired(
                    &mut kv,
                    &mut usage_tbl,
                    &mut expiry_idx,
                    ns,
                    now,
                )?;
            }
            total_removed
        };
        write_txn
            .commit()
            .map_err(|err| DataError::Storage(err.to_string()))?;
        Ok(removed_count)
    }
}
