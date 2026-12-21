use std::fs;
use std::path::{Path, PathBuf};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultBackend {
    Dpapi,
    SandboxFile,
}

pub struct PlatformSecretVault {
    root_dir: PathBuf,
    backend: VaultBackend,
    sandbox_key: Option<[u8; 32]>,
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
        })
    }

    pub fn backend(&self) -> VaultBackend {
        self.backend
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn entry_path(&self, namespace: &str, key: &str) -> Result<PathBuf, DataError> {
        validate_segment("namespace", namespace)?;
        if key.is_empty() || key.contains('\0') {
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
        Ok(self.root_dir.join(format!("{name}.{ext}")))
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
        let path = self.entry_path(namespace, key)?;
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
        atomic_write_file(&path, &blob)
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
        let path = self.entry_path(namespace, key)?;
        if path.exists() {
            fs::remove_file(path)?;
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
