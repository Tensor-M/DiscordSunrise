use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sunrise_abi::is_sandbox_isolated;
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{
    BCRYPT_ALG_HANDLE, BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB,
    CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows::core::PCWSTR;

use crate::error::DataError;
use crate::storage::{atomic_write_file, validate_segment};

const SANDBOX_MAGIC: &[u8; 4] = b"SSV1";
const SANDBOX_KEY_FILE: &str = ".sandbox-vault.key";

pub const MAX_SECRET_KEY_BYTES: usize = 256;
pub const DEFAULT_MAX_SECRET_VALUE_BYTES: usize = 64 * 1024;
pub const DEFAULT_MAX_SECRETS_PER_NAMESPACE: usize = 128;
pub const DEFAULT_MAX_NAMESPACE_SECRET_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Default, Serialize, Deserialize)]
struct NamespaceQuotaIndex {
    entries: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultBackend {
    Dpapi,
    SandboxFile,
}

pub struct PlatformSecretVault {
    root_dir: PathBuf,
    backend: VaultBackend,
    sandbox_key: Option<[u8; 32]>,
    max_secret_value_bytes: usize,
    max_secrets_per_namespace: usize,
    max_namespace_bytes: u64,
    quota_lock: Mutex<()>,
}

impl PlatformSecretVault {
    pub fn from_env(root_dir: impl Into<PathBuf>) -> Result<Self, DataError> {
        if is_sandbox_isolated() {
            Self::sandbox(root_dir)
        } else {
            Self::dpapi(root_dir)
        }
    }

    pub fn dpapi(root_dir: impl Into<PathBuf>) -> Result<Self, DataError> {
        let root_dir = root_dir.into();
        fs::create_dir_all(&root_dir)?;
        Ok(Self {
            root_dir,
            backend: VaultBackend::Dpapi,
            sandbox_key: None,
            max_secret_value_bytes: DEFAULT_MAX_SECRET_VALUE_BYTES,
            max_secrets_per_namespace: DEFAULT_MAX_SECRETS_PER_NAMESPACE,
            max_namespace_bytes: DEFAULT_MAX_NAMESPACE_SECRET_BYTES,
            quota_lock: Mutex::new(()),
        })
    }

    pub fn sandbox(root_dir: impl Into<PathBuf>) -> Result<Self, DataError> {
        let root_dir = root_dir.into();
        fs::create_dir_all(&root_dir)?;
        let key_path = root_dir.join(SANDBOX_KEY_FILE);
        let key = if key_path.exists() {
            let raw = fs::read(&key_path)?;
            if raw.len() != 32 {
                return Err(DataError::Vault("invalid sandbox vault key length".to_string()));
            }
            let mut buf = [0u8; 32];
            buf.copy_from_slice(&raw);
            buf
        } else {
            let mut buf = [0u8; 32];
            fill_os_random(&mut buf)?;
            atomic_write_file(&key_path, &buf)?;
            buf
        };
        Ok(Self {
            root_dir,
            backend: VaultBackend::SandboxFile,
            sandbox_key: Some(key),
            max_secret_value_bytes: DEFAULT_MAX_SECRET_VALUE_BYTES,
            max_secrets_per_namespace: DEFAULT_MAX_SECRETS_PER_NAMESPACE,
            max_namespace_bytes: DEFAULT_MAX_NAMESPACE_SECRET_BYTES,
            quota_lock: Mutex::new(()),
        })
    }

    pub fn with_quotas(
        mut self,
        max_secret_value_bytes: usize,
        max_secrets_per_namespace: usize,
        max_namespace_bytes: u64,
    ) -> Self {
        self.max_secret_value_bytes = max_secret_value_bytes;
        self.max_secrets_per_namespace = max_secrets_per_namespace;
        self.max_namespace_bytes = max_namespace_bytes;
        self
    }

    pub fn backend(&self) -> VaultBackend {
        self.backend
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn entry_file_name(&self, namespace: &str, key: &str) -> Result<String, DataError> {
        validate_segment("namespace", namespace)?;
        if key.is_empty() || key.contains('\0') || key.len() > MAX_SECRET_KEY_BYTES {
            return Err(DataError::InvalidArgument(format!("invalid secret key: {key}")));
        }
        let mut hasher = Sha256::new();
        hasher.update(namespace.as_bytes());
        hasher.update([0u8]);
        hasher.update(key.as_bytes());
        let name = hex::encode(hasher.finalize());
        let ext = match self.backend {
            VaultBackend::Dpapi => "dpapi",
            VaultBackend::SandboxFile => "ssv",
        };
        Ok(format!("{name}.{ext}"))
    }

    pub fn entry_path(&self, namespace: &str, key: &str) -> Result<PathBuf, DataError> {
        Ok(self.root_dir.join(self.entry_file_name(namespace, key)?))
    }

    fn namespace_index_path(&self, namespace: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(namespace.as_bytes());
        let name = hex::encode(hasher.finalize());
        self.root_dir.join(format!(".ns-{name}.json"))
    }

    fn load_namespace_index(&self, namespace: &str) -> Result<NamespaceQuotaIndex, DataError> {
        let index_path = self.namespace_index_path(namespace);
        if !index_path.exists() {
            return Ok(NamespaceQuotaIndex::default());
        }
        let raw = fs::read_to_string(&index_path)?;
        let mut index: NamespaceQuotaIndex = serde_json::from_str(&raw)
            .map_err(|err| DataError::Vault(format!("corrupt vault quota index: {err}")))?;
        index
            .entries
            .retain(|file_name, _| self.root_dir.join(file_name).exists());
        Ok(index)
    }

    fn save_namespace_index(
        &self,
        namespace: &str,
        index: &NamespaceQuotaIndex,
    ) -> Result<(), DataError> {
        let index_path = self.namespace_index_path(namespace);
        let bytes = serde_json::to_vec(index)?;
        atomic_write_file(&index_path, &bytes)
    }

    fn aad_bytes(namespace: &str, key: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(28 + namespace.len() + key.len());
        out.extend_from_slice(b"DiscordSunrise.SecretVault.v1:");
        out.extend_from_slice(namespace.as_bytes());
        out.push(0);
        out.extend_from_slice(key.as_bytes());
        out
    }

    pub fn set(&self, namespace: &str, key: &str, value: &str) -> Result<(), DataError> {
        let entry_name = self.entry_file_name(namespace, key)?;
        if value.len() > self.max_secret_value_bytes {
            return Err(DataError::QuotaExceeded(format!(
                "secret value for {namespace}: {} > {} bytes",
                value.len(),
                self.max_secret_value_bytes
            )));
        }
        let path = self.root_dir.join(&entry_name);
        let aad = Self::aad_bytes(namespace, key);
        let blob = match self.backend {
            VaultBackend::Dpapi => dpapi_protect(value.as_bytes(), &aad)?,
            VaultBackend::SandboxFile => {
                let master = self
                    .sandbox_key
                    .as_ref()
                    .ok_or_else(|| DataError::Vault("missing sandbox key".to_string()))?;
                sandbox_encrypt(master, &aad, value.as_bytes())?
            }
        };

        let _guard = self.quota_lock.lock();
        let mut index = self.load_namespace_index(namespace)?;
        let prev_bytes = index.entries.get(&entry_name).copied().unwrap_or(0);
        let is_existing = index.entries.contains_key(&entry_name);
        let projected_count = if is_existing {
            index.entries.len()
        } else {
            index.entries.len().saturating_add(1)
        };
        if projected_count > self.max_secrets_per_namespace {
            return Err(DataError::QuotaExceeded(format!(
                "secret count for {namespace}: {projected_count} > {} entries",
                self.max_secrets_per_namespace
            )));
        }
        let current_bytes = index
            .entries
            .values()
            .copied()
            .fold(0u64, u64::saturating_add);
        let projected_bytes = current_bytes
            .saturating_sub(prev_bytes)
            .saturating_add(blob.len() as u64);
        if projected_bytes > self.max_namespace_bytes {
            return Err(DataError::QuotaExceeded(format!(
                "secret storage for {namespace}: {projected_bytes} > {} bytes",
                self.max_namespace_bytes
            )));
        }

        atomic_write_file(&path, &blob)?;
        index.entries.insert(entry_name, blob.len() as u64);
        self.save_namespace_index(namespace, &index)
    }

    pub fn get(&self, namespace: &str, key: &str) -> Result<Option<String>, DataError> {
        let path = self.entry_path(namespace, key)?;
        if !path.exists() {
            return Ok(None);
        }
        let blob = fs::read(&path)?;
        let aad = Self::aad_bytes(namespace, key);
        let plain = match self.backend {
            VaultBackend::Dpapi => dpapi_unprotect(&blob, &aad)?,
            VaultBackend::SandboxFile => {
                let master = self
                    .sandbox_key
                    .as_ref()
                    .ok_or_else(|| DataError::Vault("missing sandbox key".to_string()))?;
                sandbox_decrypt(master, &aad, &blob)?
            }
        };
        let text = String::from_utf8(plain)
            .map_err(|err| DataError::Vault(format!("invalid secret utf-8: {err}")))?;
        Ok(Some(text))
    }

    pub fn delete(&self, namespace: &str, key: &str) -> Result<(), DataError> {
        let entry_name = self.entry_file_name(namespace, key)?;
        let path = self.root_dir.join(&entry_name);
        let _guard = self.quota_lock.lock();
        let existed = path.exists();
        if existed {
            fs::remove_file(&path)?;
        }
        let index_path = self.namespace_index_path(namespace);
        if index_path.exists() {
            let mut index = self.load_namespace_index(namespace)?;
            let removed = index.entries.remove(&entry_name).is_some();
            if existed || removed {
                self.save_namespace_index(namespace, &index)?;
            }
        }
        Ok(())
    }
}

fn fill_os_random(out: &mut [u8]) -> Result<(), DataError> {
    let status = unsafe {
        BCryptGenRandom(
            BCRYPT_ALG_HANDLE::default(),
            out,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status.0 != 0 {
        return Err(DataError::Vault(format!("BCryptGenRandom failed: 0x{:x}", status.0)));
    }
    Ok(())
}

fn dpapi_protect(plain: &[u8], entropy: &[u8]) -> Result<Vec<u8>, DataError> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_ptr() as *mut u8,
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptProtectData(
            &in_blob,
            PCWSTR::null(),
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|err| DataError::Vault(format!("CryptProtectData failed: {err}")))?;
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let copy = slice.to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData.cast()));
        Ok(copy)
    }
}

fn dpapi_unprotect(cipher: &[u8], entropy: &[u8]) -> Result<Vec<u8>, DataError> {
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: cipher.len() as u32,
        pbData: cipher.as_ptr() as *mut u8,
    };
    let entropy_blob = CRYPT_INTEGER_BLOB {
        cbData: entropy.len() as u32,
        pbData: entropy.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB::default();
    unsafe {
        CryptUnprotectData(
            &in_blob,
            None,
            Some(&entropy_blob),
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
        .map_err(|err| DataError::Vault(format!("CryptUnprotectData failed: {err}")))?;
        let slice = std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize);
        let copy = slice.to_vec();
        let _ = LocalFree(HLOCAL(out_blob.pbData.cast()));
        Ok(copy)
    }
}

fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let mut h = Sha256::new();
        h.update(key);
        key_block[..32].copy_from_slice(&h.finalize());
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for idx in 0..64 {
        ipad[idx] ^= key_block[idx];
        opad[idx] ^= key_block[idx];
    }

    let mut inner = Sha256::new();
    inner.update(ipad);
    for part in parts {
        inner.update(part);
    }
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn apply_keystream(enc_key: &[u8; 32], nonce: &[u8; 16], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut counter = 0u64;
    for chunk in data.chunks(32) {
        let mut hasher = Sha256::new();
        hasher.update(enc_key);
        hasher.update(nonce);
        hasher.update(counter.to_le_bytes());
        let stream = hasher.finalize();
        for (byte, mask) in chunk.iter().zip(stream.iter()) {
            out.push(byte ^ mask);
        }
        counter = counter.saturating_add(1);
    }
    out
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn sandbox_encrypt(master: &[u8; 32], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, DataError> {
    let enc_key = hmac_sha256(master, &[b"enc"]);
    let mac_key = hmac_sha256(master, &[b"mac"]);
    let mut nonce = [0u8; 16];
    fill_os_random(&mut nonce)?;
    let cipher = apply_keystream(&enc_key, &nonce, plain);
    let aad_len = (aad.len() as u32).to_le_bytes();
    let tag = hmac_sha256(&mac_key, &[SANDBOX_MAGIC, &nonce, &aad_len, aad, &cipher]);
    let mut out = Vec::with_capacity(4 + 16 + cipher.len() + 32);
    out.extend_from_slice(SANDBOX_MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&cipher);
    out.extend_from_slice(&tag);
    Ok(out)
}

fn sandbox_decrypt(master: &[u8; 32], aad: &[u8], blob: &[u8]) -> Result<Vec<u8>, DataError> {
    if blob.len() < 4 + 16 + 32 || &blob[..4] != SANDBOX_MAGIC {
        return Err(DataError::Vault("corrupt sandbox secret blob".to_string()));
    }
    let mut nonce = [0u8; 16];
    nonce.copy_from_slice(&blob[4..20]);
    let tag_start = blob.len() - 32;
    let cipher = &blob[20..tag_start];
    let tag = &blob[tag_start..];
    let mac_key = hmac_sha256(master, &[b"mac"]);
    let aad_len = (aad.len() as u32).to_le_bytes();
    let expected = hmac_sha256(&mac_key, &[SANDBOX_MAGIC, &nonce, &aad_len, aad, cipher]);
    if !ct_eq(tag, &expected) {
        return Err(DataError::Vault("sandbox secret authentication failed".to_string()));
    }
    let enc_key = hmac_sha256(master, &[b"enc"]);
    Ok(apply_keystream(&enc_key, &nonce, cipher))
}
