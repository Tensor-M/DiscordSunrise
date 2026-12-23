use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

use crate::error::HooksError;

const LATEST_UPDATE: &str =
    "https://github.com/Tensor-M/DiscordSunrise/releases/latest/download/update.json";
const SIGNED_PREFIX: &str = "sunrise-update-v1";
const UPDATE_FOLDER: &str = "update";
const UPDATE_APP: &str = "sunrise.exe";
const UPDATE_INFO: &str = "update.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Update {
    pub version: String,
    pub url: String,
    pub hash: String,
    pub signature: String,
}

pub struct UpdateSource {
    pub url: &'static str,
    pub key: [u8; 32],
}

pub fn get_update_source() -> Option<UpdateSource> {
    let mut key = [0; 32];
    hex::decode_to_slice(option_env!("SUNRISE_UPDATE_KEY")?, &mut key).ok()?;
    let url = option_env!("SUNRISE_UPDATE_URL").unwrap_or(LATEST_UPDATE);
    Some(UpdateSource { url, key })
}

fn signed_text(version: &str, url: &str, hash: &str) -> String {
    [SIGNED_PREFIX, version, url, hash].join("\0")
}

pub fn sign_update(version: &str, url: &str, app: &[u8], key: &SigningKey) -> Update {
    let hash = blake3::hash(app).to_hex().to_string();
    let signature = key.sign(signed_text(version, url, &hash).as_bytes());
    Update {
        version: version.to_owned(),
        url: url.to_owned(),
        hash,
        signature: hex::encode(signature.to_bytes()),
    }
}

pub fn read_update(json: &[u8], key: &[u8; 32]) -> Result<Update, HooksError> {
    let failed = |err: String| HooksError::Update(err);
    let update: Update = serde_json::from_slice(json).map_err(|err| failed(err.to_string()))?;
    let mut signature = [0; 64];
    hex::decode_to_slice(&update.signature, &mut signature)
        .map_err(|err| failed(err.to_string()))?;
    VerifyingKey::from_bytes(key)
        .and_then(|key| {
            let text = signed_text(&update.version, &update.url, &update.hash);
            key.verify_strict(text.as_bytes(), &Signature::from_bytes(&signature))
        })
        .map_err(|_| failed("wrong signature".to_owned()))?;
    Ok(update)
}

fn version_numbers(version: &str) -> Option<[u64; 3]> {
    let mut numbers = version.split('.').map(|part| part.parse().ok());
    let version = [numbers.next()??, numbers.next()??, numbers.next()??];
    numbers.next().is_none().then_some(version)
}

pub fn is_newer(version: &str, than: &str) -> bool {
    match (version_numbers(version), version_numbers(than)) {
        (Some(version), Some(than)) => version > than,
        _ => false,
    }
}

pub fn save_update(data_dir: &Path, update: &Update, app: &[u8]) -> Result<(), HooksError> {
    if blake3::hash(app).to_hex().as_str() != update.hash {
        return Err(HooksError::Update("wrong hash".to_owned()));
    }
    let json = serde_json::to_vec(update).map_err(|err| HooksError::Update(err.to_string()))?;
    let dir = data_dir.join(UPDATE_FOLDER);
    delete_saved_update(data_dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join(UPDATE_APP), app)?;
    std::fs::write(dir.join(UPDATE_INFO), json)?;
    Ok(())
}

pub fn get_saved_update(data_dir: &Path, key: &[u8; 32], current: &str) -> Option<Update> {
    let dir = data_dir.join(UPDATE_FOLDER);
    let json = std::fs::read(dir.join(UPDATE_INFO)).ok()?;
    let update = read_update(&json, key).ok()?;
    let is_ready = is_newer(&update.version, current) && dir.join(UPDATE_APP).is_file();
    is_ready.then_some(update)
}

pub fn get_saved_app(data_dir: &Path, update: &Update) -> Option<PathBuf> {
    let app = data_dir.join(UPDATE_FOLDER).join(UPDATE_APP);
    let hash = blake3::hash(&std::fs::read(&app).ok()?);
    (hash.to_hex().as_str() == update.hash).then_some(app)
}

pub fn delete_saved_update(data_dir: &Path) {
    let _ = std::fs::remove_dir_all(data_dir.join(UPDATE_FOLDER));
}
