use ed25519_dalek::SigningKey;
use std::path::Path;
use std::process::Command;
use sunrise_hooks::PeImage;
use sunrise_hooks::update::{
    Update, delete_saved_update, get_saved_app, get_saved_update, get_update_source, sign_update,
};

use crate::error::LauncherError;
use crate::links::Places;

pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn find_update(places: &Places) -> Option<Update> {
    get_saved_update(&places.sunrise_dir, &get_update_source()?.key, VERSION)
}

pub fn install_update(places: &Places, key: &[u8; 32]) -> bool {
    let dir = &places.sunrise_dir;
    let Some(update) = get_saved_update(dir, key, VERSION) else {
        return false;
    };
    let is_installed = get_saved_app(dir, &update).is_some_and(|app| {
        let result = Command::new(app).arg("install").status();
        result.is_ok_and(|status| status.success())
    });
    delete_saved_update(dir);
    is_installed
}

pub fn read_key(path: &Path) -> Result<SigningKey, LauncherError> {
    let text = std::fs::read_to_string(path)?;
    let mut secret = [0; 32];
    hex::decode_to_slice(text.trim(), &mut secret)
        .map_err(|err| LauncherError::InvalidArg(format!("{}: {err}", path.display())))?;
    Ok(SigningKey::from_bytes(&secret))
}

pub fn sign_app(app: &Path, url: &str, key: &Path) -> Result<Update, LauncherError> {
    let version = PeImage::open_readonly(app)?.extract_file_version();
    Ok(sign_update(&version, url, &std::fs::read(app)?, &read_key(key)?))
}
