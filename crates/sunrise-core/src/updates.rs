use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use sunrise_abi::{NoticeLevel, NoticeRequest, PluginNotifier, ShadowStoreReader};
use sunrise_data::{DownloadOptions, download_with_options};
use sunrise_gpui::title_bar::{register_update_callback, set_update_ready};
use sunrise_hooks::update::{
    Update, UpdateSource, get_saved_app, get_saved_update, get_update_source, is_newer, read_update, save_update,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::bridge::SunriseHostBridge;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const FIRST_CHECK: Duration = Duration::from_secs(15);
const CHECK_EVERY: Duration = Duration::from_secs(3 * 60 * 60);
const INFO_TIMEOUT: Duration = Duration::from_secs(30);
const APP_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MAX_INFO_BYTES: usize = 64 * 1024;
const MAX_APP_BYTES: usize = 256 * 1024 * 1024;
const UPDATE_REDIRECT_HOSTS: &[&str] = &[
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

pub fn watch_for_updates(bridge: Arc<SunriseHostBridge>, data_dir: PathBuf) {
    let app = data_dir.join("sunrise.exe");
    let Some(source) = get_update_source().filter(|_| app.is_file()) else {
        return;
    };
    let asked_about_call = AtomicBool::new(false);
    register_update_callback(move || {
        if is_in_call(&bridge) && !asked_about_call.swap(true, Ordering::AcqRel) {
            show_message(&bridge, NoticeLevel::Info, "Click again to leave your call and update");
        } else if let Err(err) = restart_discord(&app) {
            tracing::warn!(error = %err, "could not restart Discord for the update");
            show_message(&bridge, NoticeLevel::Error, "Could not update Sunrise");
        }
    });
    let _ = std::thread::Builder::new()
        .name("sunrise-updates".to_owned())
        .spawn(move || {
            set_update_ready(saved_update(&data_dir, &source).is_some());
            std::thread::sleep(FIRST_CHECK);
            loop {
                match download_update(&data_dir, &source) {
                    Ok(Some(update)) => {
                        tracing::info!(version = %update.version, "a Sunrise update is ready");
                        set_update_ready(true);
                    }
                    Ok(None) => {}
                    Err(err) => tracing::warn!(error = %err, "could not check for updates"),
                }
                std::thread::sleep(CHECK_EVERY);
            }
        });
}

fn saved_update(data_dir: &Path, source: &UpdateSource) -> Option<Update> {
    let update = get_saved_update(data_dir, &source.key, VERSION)?;
    get_saved_app(data_dir, &update).map(|_| update)
}

fn download_update(
    data_dir: &Path,
    source: &UpdateSource,
) -> Result<Option<Update>, Box<dyn std::error::Error>> {
    let update_download_options = |max_bytes: usize, timeout: Duration| {
        let mut opts = DownloadOptions::new(max_bytes, timeout);
        opts.allowed_redirect_hosts = UPDATE_REDIRECT_HOSTS
            .iter()
            .map(|host| (*host).to_owned())
            .collect();
        opts
    };
    let json = download_with_options(
        source.url,
        &update_download_options(MAX_INFO_BYTES, INFO_TIMEOUT),
    )?;
    let update = read_update(&json, &source.key)?;
    if !is_newer(&update.version, VERSION) {
        return Ok(None);
    }
    if saved_update(data_dir, source).as_ref() != Some(&update) {
        let app = download_with_options(
            &update.url,
            &update_download_options(MAX_APP_BYTES, APP_TIMEOUT),
        )?;
        save_update(data_dir, &update, &app)?;
    }
    Ok(Some(update))
}

fn restart_discord(app: &Path) -> std::io::Result<()> {
    Command::new(app)
        .arg("restart")
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()?;
    Ok(())
}

pub fn is_in_call(bridge: &SunriseHostBridge) -> bool {
    let store = bridge.shadow_store();
    store
        .current_user_id()
        .and_then(|user| store.get_voice_state(user))
        .is_some_and(|voice| voice.channel_id.is_some())
}

fn show_message(bridge: &SunriseHostBridge, level: NoticeLevel, message: &str) {
    bridge.show_notice(NoticeRequest {
        plugin_id: "update".to_owned(),
        level,
        message: message.to_owned(),
        duration_ms: 0,
    });
}
