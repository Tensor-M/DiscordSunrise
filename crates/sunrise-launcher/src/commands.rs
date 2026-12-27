use serde::Serialize;
use sunrise_abi::{BootPhase, BootStage, BootState};

use crate::cli::{Cli, Command};
use crate::discord::close_discord;
use crate::error::LauncherError;
use crate::launch::{LaunchOptions, Opened, open_discord};
use crate::links::Places;
use crate::phoenix_locator::{
    boot_state_path, default_discord_base_dir, default_sunrise_data_dir, quarantine_store_path,
    resolve_core_dll, resolve_phoenix_in_dir,
};
use crate::sandbox::{
    SandboxPrepareOptions, SandboxSmokeOptions, prepare_sandbox, run_sandbox_smoke,
};
use crate::updates::{read_key, sign_app};
use crate::verify::verify_binary;
use crate::watchdog::QuarantineStore;

#[derive(Debug, Serialize)]
struct StatusReport {
    data_dir: String,
    quarantine: QuarantineStore,
    boot_phase: Option<BootPhase>,
    boot_stage: Option<BootStage>,
    first_frame_seen: bool,
    active_hook: Option<String>,
    fault_hook: Option<String>,
    fault_code: Option<u32>,
}

fn read_boot_state_snapshot(path: &std::path::Path) -> Option<BootState> {
    let bytes = std::fs::read(path).ok()?;
    BootState::from_bytes(&bytes)
}

fn print_json<T: Serialize>(value: &T, pretty: bool) -> Result<(), LauncherError> {
    let text = if pretty {
        serde_json::to_string_pretty(value)?
    } else {
        serde_json::to_string(value)?
    };
    println!("{text}");
    Ok(())
}

fn restart_discord(places: &Places) -> Result<(), LauncherError> {
    restart_discord_with(
        || close_discord(&places.discord_dir),
        || open_discord(&LaunchOptions::default(), places).map(|_| ()),
    )
}

fn restart_discord_with<C, O>(close: C, open: O) -> Result<(), LauncherError>
where
    C: FnOnce() -> Result<(), LauncherError>,
    O: FnOnce() -> Result<(), LauncherError>,
{
    close()?;
    open()
}

pub fn run(cli: Cli) -> Result<(), LauncherError> {
    match cli.command {
        Command::Launch {
            exe,
            dll,
            data_dir,
            safe_mode,
            background,
            early_window_ms,
            args,
        } => {
            let options = LaunchOptions {
                exe,
                dll,
                data_dir,
                safe_mode,
                background,
                early_window_ms,
                args,
            };
            match open_discord(&options, &Places::find())? {
                Opened::Updated => println!("updated Sunrise"),
                Opened::WithSunrise(outcome) => println!(
                    "launched pid={} stage={:?} attempts={} injected={}",
                    outcome.pid, outcome.final_stage, outcome.attempts, outcome.injected
                ),
                Opened::WithoutSunrise { pid } => println!("launched pid={pid} injected=false"),
            }
        }
        Command::Restart => {
            let places = Places::find();
            restart_discord(&places)?;
        }
        Command::PublicKey { key } => {
            println!("{}", hex::encode(read_key(&key)?.verifying_key().to_bytes()));
        }
        Command::SignUpdate { app, url, key } => {
            print_json(&sign_app(&app, &url, &key)?, true)?;
        }
        Command::VerifyBinary {
            exe_path,
            cache,
            fallback,
            pubkey_hex,
            pretty,
        } => {
            let report = verify_binary(
                &exe_path,
                cache.as_deref(),
                fallback.as_deref(),
                pubkey_hex.as_deref(),
            )?;
            print_json(&report, pretty)?;
        }
        Command::SandboxPrepare {
            source,
            sandbox_root,
            version_dir,
            overwrite,
        } => {
            let (src, ver) = match (source, version_dir) {
                (Some(s), Some(v)) => (s, v),
                (src_opt, ver_opt) => {
                    let base = default_discord_base_dir()
                        .ok_or_else(|| LauncherError::PhoenixNotFound("LOCALAPPDATA".to_owned()))?;
                    let install = resolve_phoenix_in_dir(&base)?;
                    let src = src_opt.unwrap_or_else(|| {
                        install.exe_path.parent().unwrap_or(&base).to_path_buf()
                    });
                    let ver = ver_opt.unwrap_or_else(|| format!("phoenix-{}", install.version));
                    (src, ver)
                }
            };
            let report = prepare_sandbox(&SandboxPrepareOptions {
                source_dir: src,
                sandbox_root,
                version_dir: ver,
                overwrite_binary: overwrite,
            })?;
            print_json(&report, true)?;
        }
        Command::SandboxSmoke {
            sandbox_root,
            version_dir,
            dll,
            width,
            height,
            timeout_ms,
            background,
            with_store,
            pretty,
        } => {
            let dll_path = match dll {
                Some(p) => Some(resolve_core_dll(Some(&p))?),
                None => resolve_core_dll(None).ok(),
            };
            let report = run_sandbox_smoke(&SandboxSmokeOptions {
                sandbox_root,
                version_dir,
                dll_path,
                width,
                height,
                timeout_ms,
                background,
                with_store,
            })?;
            print_json(&report, pretty)?;
        }
        Command::Status { data_dir } => {
            let resolved = data_dir.unwrap_or_else(default_sunrise_data_dir);
            let quarantine = QuarantineStore::load(&quarantine_store_path(&resolved));
            let boot = read_boot_state_snapshot(&boot_state_path(&resolved));
            let report = StatusReport {
                data_dir: resolved.to_string_lossy().into_owned(),
                quarantine,
                boot_phase: boot.as_ref().map(BootState::boot_phase),
                boot_stage: boot.as_ref().map(BootState::boot_stage),
                first_frame_seen: boot.as_ref().map(|s| s.first_frame_seen != 0).unwrap_or(false),
                active_hook: boot
                    .as_ref()
                    .map(BootState::active_hook_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                fault_hook: boot
                    .as_ref()
                    .map(BootState::fault_hook_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
                fault_code: boot.as_ref().map(|s| s.fault_code).filter(|&c| c != 0),
            };
            print_json(&report, true)?;
        }
        Command::ResetQuarantine { data_dir } => {
            let resolved = data_dir.unwrap_or_else(default_sunrise_data_dir);
            let path = quarantine_store_path(&resolved);
            let empty = QuarantineStore::default();
            empty.save_atomic(&path)?;
            println!("cleared {}", path.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_discord_halts_relaunch_when_close_fails() {
        let mut relaunched = false;
        let err = restart_discord_with(
            || Err(LauncherError::CloseDiscord("pid 99: access denied".to_owned())),
            || {
                relaunched = true;
                Ok(())
            },
        )
        .unwrap_err();

        assert!(matches!(err, LauncherError::CloseDiscord(_)));
        assert!(!relaunched);
    }

    #[test]
    fn restart_discord_relaunches_when_close_succeeds() {
        let mut relaunched = false;
        restart_discord_with(
            || Ok(()),
            || {
                relaunched = true;
                Ok(())
            },
        )
        .unwrap();

        assert!(relaunched);
    }
}
