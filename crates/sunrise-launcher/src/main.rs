use clap::Parser;
use serde::Serialize;
use std::collections::BTreeMap;
use sunrise_abi::{BootPhase, BootStage, BootState};
use sunrise_launcher::cli::{Cli, Command};
use sunrise_launcher::error::LauncherError;
use sunrise_launcher::injector::SpawnRequest;
use sunrise_launcher::phoenix_locator::{
    boot_state_path, default_discord_base_dir, default_sunrise_data_dir, quarantine_store_path,
    resolve_core_dll, resolve_phoenix_in_dir,
};
use sunrise_launcher::sandbox::{
    SandboxPrepareOptions, SandboxSmokeOptions, prepare_sandbox, run_sandbox_smoke,
};
use sunrise_launcher::verify::verify_binary;
use sunrise_launcher::watchdog::{QuarantineStore, WatchdogConfig, run_watched_launch};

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

fn run() -> Result<(), LauncherError> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_target(false)
        .init();

    let cli = Cli::parse();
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
            let exe_path = match exe {
                Some(p) => p,
                None => {
                    let base = default_discord_base_dir()
                        .ok_or_else(|| LauncherError::PhoenixNotFound("LOCALAPPDATA".to_owned()))?;
                    resolve_phoenix_in_dir(&base)?.exe_path
                }
            };
            let resolved_data = data_dir.unwrap_or_else(default_sunrise_data_dir);
            let dll_path = resolve_core_dll(dll.as_deref()).ok();
            let mut config = WatchdogConfig::default();
            config.force_safe_mode = safe_mode;
            if let Some(ms) = early_window_ms {
                config.early_window_ms = ms;
            }

            let mut env_overrides = BTreeMap::new();
            env_overrides.insert(
                "SUNRISE_DATA_DIR".to_owned(),
                resolved_data.to_string_lossy().into_owned(),
            );
            if let Ok(self_exe) = std::env::current_exe() {
                env_overrides.insert(
                    "SUNRISE_LAUNCHER_EXE".to_owned(),
                    self_exe.to_string_lossy().into_owned(),
                );
            }
            if background {
                env_overrides.insert("SUNRISE_BACKGROUND".to_owned(), "1".to_owned());
            }

            let req = SpawnRequest {
                exe_path,
                args,
                working_dir: None,
                env_overrides,
                inherit_env: true,
                dll_path,
                use_job_object: false,
                background,
            };
            let outcome = run_watched_launch(
                &req,
                &boot_state_path(&resolved_data),
                &quarantine_store_path(&resolved_data),
                &config,
            )?;
            println!(
                "launched pid={} stage={:?} attempts={} injected={}",
                outcome.pid, outcome.final_stage, outcome.attempts, outcome.injected
            );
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

fn main() {
    if let Err(err) = run() {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}
