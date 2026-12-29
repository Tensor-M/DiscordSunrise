use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use sunrise_abi::LocatorTable;
use sunrise_hooks::{missing_features, read_cached_locators, resolve_binary};

use crate::error::LauncherError;
use crate::links::Places;
use crate::phoenix_locator::{
    PhoenixInstall, find_phoenix_version, list_older_phoenix, locator_cache_path,
    resolve_phoenix_in_dir,
};
use crate::setup::is_installed;
use crate::watchdog::save_json;

pub const CHOICE_FILE: &str = "discord-version.json";
pub const NEXT_CACHE_FILE: &str = "locators.next.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Choice {
    newest: String,
    keeps: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub old: String,
    pub new: String,
    pub lost: Vec<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Newest,
    Old(PhoenixInstall),
    Ask(Offer),
}

fn choice_path(places: &Places) -> PathBuf {
    places.sunrise_dir.join(CHOICE_FILE)
}

fn read_choice(places: &Places) -> Option<Choice> {
    serde_json::from_slice(&std::fs::read(choice_path(places)).ok()?).ok()
}

fn find_last_used(places: &Places, newest: &str) -> Option<PhoenixInstall> {
    let used = locator_cache_path(&places.sunrise_dir);
    let mut older = list_older_phoenix(&places.discord_dir, newest).into_iter();
    older.find(|old| read_cached_locators(&old.exe_path, &used).is_some())
}

pub fn keep_old_discord(places: &Places) -> Result<(), LauncherError> {
    let newest = resolve_phoenix_in_dir(&places.discord_dir)?.version;
    let old = find_last_used(places, &newest)
        .ok_or_else(|| LauncherError::PhoenixNotFound(places.discord_dir.display().to_string()))?;
    save_json(&choice_path(places), &Choice { newest, keeps: Some(old.version) })
}

pub fn use_new_discord(places: &Places) -> Result<(), LauncherError> {
    let newest = resolve_phoenix_in_dir(&places.discord_dir)?.version;
    save_json(&choice_path(places), &Choice { newest, keeps: None })
}

pub fn find_locators(places: &Places, exe: &Path, may_search: bool) -> Option<LocatorTable> {
    if !is_installed(places) {
        return resolve_binary(exe, None).ok();
    }
    let used = locator_cache_path(&places.sunrise_dir);
    let next = places.sunrise_dir.join(NEXT_CACHE_FILE);
    let known = [&used, &next].into_iter().find_map(|cache| read_cached_locators(exe, cache));
    known.or_else(|| {
        let cache = if used.exists() { &next } else { &used };
        may_search.then(|| resolve_binary(exe, Some(cache)).ok()).flatten()
    })
}

pub fn pick_discord(places: &Places, newest: &PhoenixInstall, may_search: bool) -> Pick {
    let choice = read_choice(places);
    let kept = choice.as_ref().and_then(|choice| choice.keeps.as_deref());
    let old = match kept {
        Some(version) => find_phoenix_version(&places.discord_dir, version),
        None if choice.as_ref().is_some_and(|choice| choice.newest == newest.version) => None,
        None => find_last_used(places, &newest.version),
    };
    let Some(old) = old.filter(|old| old.version != newest.version) else {
        return Pick::Newest;
    };
    let missing = |build: &PhoenixInstall| {
        find_locators(places, &build.exe_path, may_search).map(|found| missing_features(&found))
    };
    let Some(mut lost) = missing(newest) else {
        return if kept.is_some() { Pick::Old(old) } else { Pick::Newest };
    };
    let missing_in_old = missing(&old).unwrap_or_default();
    lost.retain(|feature| !missing_in_old.contains(feature));
    match kept {
        _ if lost.is_empty() => Pick::Newest,
        Some(_) => Pick::Old(old),
        None => Pick::Ask(Offer { old: old.version, new: newest.version.clone(), lost }),
    }
}

pub fn pick_to_open(
    places: &Places,
    newest: PhoenixInstall,
) -> Result<PhoenixInstall, LauncherError> {
    match pick_discord(places, &newest, true) {
        Pick::Old(old) => Ok(old),
        Pick::Ask(_) => Err(LauncherError::AsksForVersion),
        Pick::Newest => {
            let next = places.sunrise_dir.join(NEXT_CACHE_FILE);
            if read_cached_locators(&newest.exe_path, &next).is_some() {
                let _ = std::fs::rename(next, locator_cache_path(&places.sunrise_dir));
            }
            let _ = std::fs::remove_file(choice_path(places));
            Ok(newest)
        }
    }
}
