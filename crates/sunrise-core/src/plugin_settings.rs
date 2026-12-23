//! Where plugins' settings are saved. What a plugin declares as a secret, like an API key, goes
//! to the vault. Everything else goes to a file that anyone can read.

use serde_json::{Map, Value};
use std::collections::BTreeMap;
use sunrise_abi::{PluginSettingDef, SettingOptionType};
use sunrise_data::{DataError, SunriseStorageBundle};

fn vault_key(key: &str) -> String {
    format!("setting.{key}")
}

fn read_file(storage: &SunriseStorageBundle, plugin_id: &str) -> Map<String, Value> {
    storage
        .configs
        .get(plugin_id)
        .ok()
        .flatten()
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

fn write_file(
    storage: &SunriseStorageBundle,
    plugin_id: &str,
    values: &Map<String, Value>,
) -> Result<(), DataError> {
    storage
        .configs
        .set(plugin_id, &serde_json::to_string(values)?)
}

fn read_secret(storage: &SunriseStorageBundle, plugin_id: &str, key: &str) -> Option<Value> {
    match storage.vault.get(plugin_id, &vault_key(key)) {
        Ok(json) => serde_json::from_str(&json?).ok(),
        Err(err) => {
            tracing::warn!(plugin_id, key, error = %err, "a secret setting cannot be read");
            None
        }
    }
}

fn write_secret(
    storage: &SunriseStorageBundle,
    plugin_id: &str,
    key: &str,
    value: &Value,
) -> Result<(), DataError> {
    if value.is_null() || value.as_str() == Some("") {
        return storage.vault.delete(plugin_id, &vault_key(key));
    }
    if read_secret(storage, plugin_id, key).as_ref() == Some(value) {
        return Ok(());
    }
    storage
        .vault
        .set(plugin_id, &vault_key(key), &value.to_string())
}

/// What was saved for a plugin. Secrets that an older Sunrise wrote to the file move to the vault.
pub(crate) fn load(
    storage: &SunriseStorageBundle,
    plugin_id: &str,
    defs: &[PluginSettingDef],
) -> Map<String, Value> {
    let mut file = read_file(storage, plugin_id);
    let mut secrets = Map::new();
    let mut has_moved = false;
    for def in defs {
        if def.option_type != SettingOptionType::Secret {
            continue;
        }
        let key = &def.key;
        let Some(value) = file.get(key).cloned() else {
            secrets.extend(read_secret(storage, plugin_id, key).map(|value| (key.clone(), value)));
            continue;
        };
        match write_secret(storage, plugin_id, key, &value) {
            Ok(()) => {
                file.remove(key);
                has_moved = true;
            }
            Err(err) => {
                tracing::warn!(plugin_id, key, error = %err, "a secret setting stays in the file");
            }
        }
        secrets.insert(key.clone(), value);
    }
    if has_moved && let Err(err) = write_file(storage, plugin_id, &file) {
        tracing::warn!(plugin_id, error = %err, "secret settings are still in the file");
    }
    file.extend(secrets);
    file
}

/// A secret that the vault does not take is not written anywhere else, and the error says so.
pub(crate) fn save(
    storage: &SunriseStorageBundle,
    plugin_id: &str,
    defs: &[PluginSettingDef],
    values: &BTreeMap<String, Value>,
) -> Result<(), DataError> {
    let before = read_file(storage, plugin_id);
    let mut file = Map::new();
    let mut outcome = Ok(());
    for (key, value) in values {
        let is_secret = match defs.iter().find(|def| def.key == *key) {
            Some(def) => def.option_type == SettingOptionType::Secret,
            None => read_secret(storage, plugin_id, key).is_some(),
        };
        if !is_secret {
            file.insert(key.clone(), value.clone());
        } else if let Err(err) = write_secret(storage, plugin_id, key, value) {
            // Better the old one in the file than none at all.
            file.extend(before.get(key).map(|old| (key.clone(), old.clone())));
            outcome = Err(err);
        }
    }
    write_file(storage, plugin_id, &file)?;
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const KEY: &str = "made-up-key-1234";

    fn def(key: &str, option_type: SettingOptionType) -> PluginSettingDef {
        serde_json::from_value(json!({
            "key": key,
            "label": key,
            "description": "",
            "option_type": option_type,
            "default_json": "\"\"",
            "choices": [],
            "min": null,
            "max": null,
            "step": null,
            "restart_needed": false,
        }))
        .unwrap()
    }

    fn defs() -> Vec<PluginSettingDef> {
        vec![
            def("apiKey", SettingOptionType::Secret),
            def("language", SettingOptionType::String),
        ]
    }

    fn open(dir: &tempfile::TempDir) -> SunriseStorageBundle {
        SunriseStorageBundle::open(dir.path(), 1 << 20).unwrap()
    }

    fn values(key: &str) -> BTreeMap<String, Value> {
        [("apiKey", json!(key)), ("language", json!("de"))]
            .map(|(key, value)| (key.to_owned(), value))
            .into()
    }

    /// Every file of the settings and the vault, as text.
    fn on_disk(dir: &std::path::Path) -> String {
        ["config", "secrets"]
            .iter()
            .flat_map(|folder| std::fs::read_dir(dir.join(folder)).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .map(|path| String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned())
            .collect()
    }

    /// The vault cannot replace a folder with its file.
    fn break_vault(storage: &SunriseStorageBundle) {
        let entry = storage.vault.entry_path("p", &vault_key("apiKey")).unwrap();
        std::fs::create_dir_all(entry.join("in the way")).unwrap();
    }

    #[test]
    fn secrets_are_saved_in_the_vault_only() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open(&dir);
        save(&storage, "p", &defs(), &values(KEY)).unwrap();
        assert!(!on_disk(dir.path()).contains(KEY));
        assert_eq!(Value::from(read_file(&storage, "p")), json!({ "language": "de" }));
        let loaded = load(&storage, "p", &defs());
        assert_eq!(Value::from(loaded), json!({ "apiKey": KEY, "language": "de" }));

        // The plugin is off, so nobody knows what its settings are.
        save(&storage, "p", &[], &values(KEY)).unwrap();
        assert!(!on_disk(dir.path()).contains(KEY));

        save(&storage, "p", &defs(), &values("")).unwrap();
        assert_eq!(Value::from(load(&storage, "p", &defs())), json!({ "language": "de" }));
    }

    #[test]
    fn secrets_from_older_versions_move_out_of_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open(&dir);
        let old = json!({ "apiKey": KEY, "language": "de" });
        storage.configs.set("p", &old.to_string()).unwrap();
        for _ in 0..2 {
            assert_eq!(Value::from(load(&storage, "p", &defs())), old);
            assert!(!on_disk(dir.path()).contains(KEY));
        }
    }

    #[test]
    fn a_vault_that_fails_neither_loses_nor_reveals_a_secret() {
        let dir = tempfile::tempdir().unwrap();
        let storage = open(&dir);
        break_vault(&storage);
        assert!(save(&storage, "p", &defs(), &values(KEY)).is_err());
        assert!(!on_disk(dir.path()).contains(KEY));

        let old = json!({ "apiKey": "old-key", "language": "en" });
        storage.configs.set("p", &old.to_string()).unwrap();
        assert_eq!(Value::from(load(&storage, "p", &defs())), old);
        assert!(save(&storage, "p", &defs(), &values(KEY)).is_err());
        let kept = json!({ "apiKey": "old-key", "language": "de" });
        assert_eq!(Value::from(read_file(&storage, "p")), kept);
    }
}
