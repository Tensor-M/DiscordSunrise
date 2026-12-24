use clap::Parser;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use sunrise_abi::{
    BootPhase, BootStage, BootState, FORBIDDEN_SANDBOX_FILES, SANDBOX_ENV_VAR, SandboxPaths,
};
use sunrise_launcher::cli::{Cli, Command};
use sunrise_launcher::injector::{
    SpawnRequest, build_startup_info, build_unicode_env_block, build_windows_command_line,
    spawn_process,
};
use sunrise_launcher::phoenix_locator::{
    parse_launcher_distribution, parse_phoenix_state_version, resolve_core_dll,
    resolve_phoenix_in_dir,
};
use sunrise_launcher::privacy::{
    ENV_DISABLE_CRASH_REPORTS, ENV_DISABLE_TELEMETRY, PRIVACY_ENV_DEFAULTS,
    apply_privacy_env_defaults, validate_privacy_env,
};
use sunrise_launcher::sandbox::{
    SandboxPrepareOptions, build_isolated_sandbox_args, build_isolated_sandbox_env,
    prepare_sandbox, should_skip_sandbox_file, validate_sandbox_exe_target,
    validate_sandbox_launch_contract, validate_sandbox_launch_with_store,
};
use sunrise_launcher::watchdog::{
    BootStateFile, QuarantineStore, WatchdogDecision, evaluate_boot_outcome,
};
use tempfile::tempdir;

#[test]
fn phoenix_locator_prefers_install_state_and_falls_back_to_semver() {
    let tmp = tempdir().unwrap();
    let base = tmp.path();

    for ver in ["2.0.101321", "2.0.101652", "2.0.101989"] {
        let dir = base.join(format!("phoenix-{ver}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Discord.exe"), b"stub").unwrap();
    }

    let found_semver = resolve_phoenix_in_dir(base).unwrap();
    assert_eq!(found_semver.version, "2.0.101989");
    assert_eq!(found_semver.source, "semver-scan");

    fs::create_dir_all(base.join("install-state")).unwrap();
    fs::write(base.join("launcher_settings.toml"), "distribution = \"phoenix\"\n").unwrap();
    fs::write(base.join("install-state").join("phoenix.toml"), "next = \"2.0.101652\"\n").unwrap();

    assert_eq!(
        parse_launcher_distribution("distribution = \"phoenix\"\n").unwrap().as_deref(),
        Some("phoenix")
    );
    assert_eq!(
        parse_phoenix_state_version("next = \"2.0.101652\"\n").unwrap().as_deref(),
        Some("2.0.101652")
    );

    let found_state = resolve_phoenix_in_dir(base).unwrap();
    assert_eq!(found_state.version, "2.0.101652");
    assert_eq!(found_state.source, "launcher_settings+install-state");

    assert!(resolve_core_dll(Some(&base.join("missing.dll"))).is_err());
}

#[test]
fn command_line_and_env_block_formatting() {
    let wide_cmd = build_windows_command_line(
        Path::new(r"C:\Program Files\App\test.exe"),
        &[
            "--multi-instance".to_owned(),
            "--label".to_owned(),
            r#"a "quoted" path\"#.to_owned(),
        ],
    );
    assert_eq!(wide_cmd.last(), Some(&0));
    let cmd_str = String::from_utf16(&wide_cmd[..wide_cmd.len() - 1]).unwrap();
    assert!(cmd_str.starts_with(r#""C:\Program Files\App\test.exe""#));
    assert!(cmd_str.contains("--multi-instance"));
    assert!(cmd_str.contains(r#""a \"quoted\" path\\""#));

    let mut base = BTreeMap::new();
    base.insert("Path".to_owned(), r"C:\Windows".to_owned());
    base.insert("LIBDISCORD_DATA_DIR".to_owned(), r"C:\Wrong".to_owned());
    let mut overrides = BTreeMap::new();
    overrides.insert("libdiscord_data_dir".to_owned(), r"C:\Sandbox\data".to_owned());
    overrides.insert(SANDBOX_ENV_VAR.to_owned(), "1".to_owned());

    let block = build_unicode_env_block(&base, &overrides);
    assert!(block.ends_with(&[0, 0]));
    let text = String::from_utf16(&block[..block.len() - 2]).unwrap();
    let entries: Vec<&str> = text.split('\0').collect();
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().any(|e| e.eq_ignore_ascii_case(r"libdiscord_data_dir=C:\Sandbox\data")));
    assert!(entries.iter().any(|e| *e == "SUNRISE_SANDBOX_ISOLATE=1"));
}

#[test]
fn job_object_spawn_and_handle_termination() {
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let cmd_exe = PathBuf::from(system_root).join("System32").join("cmd.exe");
    let req = SpawnRequest {
        exe_path: cmd_exe,
        args: vec![
            "/c".to_owned(),
            "ping -n 10 127.0.0.1 >nul".to_owned(),
        ],
        working_dir: None,
        env_overrides: BTreeMap::new(),
        inherit_env: true,
        dll_path: None,
        use_job_object: true,
        background: true,
    };
    let spawned = spawn_process(&req).unwrap();
    assert!(!spawned.injected);
    assert!(spawned.pid > 0);
    assert!(spawned.terminate_and_wait(0, 5_000).unwrap());
    assert!(spawned.try_exit_code().is_some());
}

#[test]
fn watchdog_escalation_and_quarantine_persistence() {
    let tmp = tempdir().unwrap();
    let mmap_path = tmp.path().join("boot-state.mmap");
    let q_path = tmp.path().join("quarantine.json");

    let mut bf = BootStateFile::open_or_create(
        &mmap_path,
        1234,
        BootStage::NormalBoot,
        0,
        &["old_hook".to_owned()],
    )
    .unwrap();
    let mut state = bf.read().unwrap();
    assert!(state.is_hook_quarantined("old_hook"));
    state.set_active_hook(5, "taffy_node_style");
    state.record_fault(0xC000_0005, 0x1400_5000, 0x5000);
    bf.write(&state).unwrap();

    let reread = bf.read().unwrap();
    assert_eq!(reread.boot_phase(), BootPhase::Crashed);
    assert_eq!(reread.fault_hook_str(), "taffy_node_style");

    let d1 = evaluate_boot_outcome(BootStage::NormalBoot, 0, Some(1), 2000, Some(&reread), 15_000);
    assert_eq!(
        d1,
        WatchdogDecision::Retry {
            next_stage: BootStage::PartialSafeMode,
            failures: 1,
            quarantined_hook: Some("taffy_node_style".to_owned()),
            reason: "fault recorded in boot-state (exit 1)".to_owned(),
        }
    );

    let d2 = evaluate_boot_outcome(BootStage::PartialSafeMode, 1, Some(1), 2000, Some(&reread), 15_000);
    assert!(matches!(d2, WatchdogDecision::Retry { next_stage: BootStage::MinimalMode, failures: 2, .. }));

    let d4 = evaluate_boot_outcome(BootStage::MinimalMode, 3, Some(1), 2000, Some(&reread), 15_000);
    assert!(matches!(d4, WatchdogDecision::VanillaFallback { failures: 4, .. }));

    let mut healthy = BootState::new(1234, 0);
    healthy.first_frame_seen = 1;
    healthy.phase = BootPhase::Healthy as u32;
    assert_eq!(
        evaluate_boot_outcome(BootStage::NormalBoot, 0, None, 16_000, Some(&healthy), 15_000),
        WatchdogDecision::Healthy
    );
    assert_eq!(
        evaluate_boot_outcome(BootStage::NormalBoot, 0, Some(0), 5_000, Some(&healthy), 15_000),
        WatchdogDecision::CleanExit
    );

    let mut store = QuarantineStore::default();
    store.record_quarantine("taffy_node_style");
    store.consecutive_failures = 1;
    store.last_stage = BootStage::PartialSafeMode;
    store.save_atomic(&q_path).unwrap();
    let loaded = QuarantineStore::load(&q_path);
    assert_eq!(loaded, store);
}

#[test]
fn sandbox_prepare_and_guard_enforcement() {
    let tmp = tempdir().unwrap();
    let src = tmp.path().join("src_phoenix");
    let sb = tmp.path().join("sandbox");
    fs::create_dir_all(src.join("assets")).unwrap();
    fs::write(src.join("Discord.exe"), b"binary").unwrap();
    fs::write(src.join("assets").join("ok.bin"), b"asset").unwrap();
    fs::write(src.join("discord_wer.dll"), b"wer").unwrap();
    fs::write(src.join("DiscordSystemHelper.exe"), b"helper").unwrap();
    fs::write(src.join("accounts.json"), b"{}").unwrap();
    fs::write(src.join("session.json"), b"{}").unwrap();

    assert!(should_skip_sandbox_file("discord_wer.dll"));
    assert!(should_skip_sandbox_file("DiscordSystemHelper.exe"));
    assert!(should_skip_sandbox_file("ACCOUNTS.JSON"));
    assert!(!should_skip_sandbox_file("Discord.exe"));

    let report = prepare_sandbox(&SandboxPrepareOptions {
        source_dir: src,
        sandbox_root: sb.clone(),
        version_dir: "phoenix-2.0.101989".to_owned(),
        overwrite_binary: true,
    })
    .unwrap();
    assert_eq!(report.copied_files, 2);
    assert_eq!(report.skipped_files.len(), 4);
    for forbidden in FORBIDDEN_SANDBOX_FILES {
        assert!(!report.sandbox_paths.binary_dir.join(forbidden).exists());
    }
    assert!(!report.sandbox_paths.binary_dir.join("accounts.json").exists());
    assert!(!report.sandbox_paths.binary_dir.join("session.json").exists());

    let live_root = PathBuf::from(r"C:\Users\User\AppData\Local\Discord");
    let live_exe = live_root.join("phoenix-2.0.101989").join("Discord.exe");
    assert!(validate_sandbox_exe_target(&live_exe, &[live_root.clone()]).is_err());

    let sb_exe = report.sandbox_paths.binary_dir.join("Discord.exe");
    assert!(validate_sandbox_exe_target(&sb_exe, &[live_root.clone()]).is_ok());

    let bad_wer = report.sandbox_paths.binary_dir.join("discord_wer.dll");
    fs::write(&bad_wer, b"x").unwrap();
    assert!(validate_sandbox_exe_target(&sb_exe, &[live_root.clone()]).is_err());
    fs::remove_file(&bad_wer).unwrap();

    let paths = SandboxPaths::from_root(&sb, "phoenix-2.0.101989");
    let args = build_isolated_sandbox_args(1280, 720);
    assert!(!args.iter().any(|a| a == "--logout"));
    let mut env = build_isolated_sandbox_env(&paths);
    assert!(paths.known_folders_dir.join("5e6c858f-0e22-4760-9afe-ea3317b67173").is_dir());
    assert_eq!(
        env.get("USERPROFILE").map(String::as_str),
        Some(
            paths
                .known_folders_dir
                .join("5e6c858f-0e22-4760-9afe-ea3317b67173")
                .to_string_lossy()
                .as_ref()
        )
    );
    assert_eq!(
        env.get("DISCORD_DATA_DIR").map(String::as_str),
        Some(paths.data_dir.to_string_lossy().as_ref())
    );
    assert_eq!(
        env.get("DISCORD_ROAMING_DIR").map(String::as_str),
        Some(paths.roaming_dir.to_string_lossy().as_ref())
    );
    for &(key, expected) in PRIVACY_ENV_DEFAULTS {
        assert_eq!(env.get(key).map(String::as_str), Some(expected));
    }
    assert_eq!(env.get(ENV_DISABLE_TELEMETRY).map(String::as_str), Some("1"));
    assert_eq!(env.get(ENV_DISABLE_CRASH_REPORTS).map(String::as_str), Some("1"));
    assert!(!env.contains_key("LIBDISCORD_MUX_COLLECTOR"));
    assert!(validate_sandbox_launch_contract(&args, &env, &sb, &[live_root.clone()]).is_ok());

    env.insert("LIBDISCORD_MUX_COLLECTOR".to_owned(), "http://127.0.0.1:4318".to_owned());
    assert!(!validate_privacy_env(&env));
    assert!(validate_sandbox_launch_contract(&args, &env, &sb, &[live_root.clone()]).is_err());
    apply_privacy_env_defaults(&mut env);
    assert!(!env.contains_key("LIBDISCORD_MUX_COLLECTOR"));

    let mut bad_userprofile = env.clone();
    bad_userprofile.insert("USERPROFILE".to_owned(), r"C:\Users\User".to_owned());
    assert!(validate_sandbox_launch_contract(&args, &bad_userprofile, &sb, &[live_root.clone()]).is_err());

    let mut missing_data_dir = env.clone();
    missing_data_dir.remove("DISCORD_DATA_DIR");
    assert!(validate_sandbox_launch_contract(&args, &missing_data_dir, &sb, &[live_root.clone()]).is_err());

    let mut missing_roaming_dir = env.clone();
    missing_roaming_dir.remove("DISCORD_ROAMING_DIR");
    assert!(validate_sandbox_launch_contract(&args, &missing_roaming_dir, &sb, &[live_root.clone()]).is_err());

    let mut bad_args = args.clone();
    if let Some(pos) = bad_args.iter().position(|a| a == "file") {
        bad_args[pos] = "auto".to_owned();
    }
    assert!(validate_sandbox_launch_contract(&bad_args, &env, &sb, &[live_root.clone()]).is_err());

    let mut missing_store = args.clone();
    missing_store.retain(|a| a != "--no-store");
    assert!(validate_sandbox_launch_contract(&missing_store, &env, &sb, &[live_root.clone()]).is_err());

    let mut bad_env = env.clone();
    bad_env.insert(SANDBOX_ENV_VAR.to_owned(), "0".to_owned());
    assert!(validate_sandbox_launch_contract(&args, &bad_env, &sb, &[live_root.clone()]).is_err());

    let mut escaped_env = env.clone();
    escaped_env.insert(
        "LIBDISCORD_DATA_DIR".to_owned(),
        live_root.join("data").to_string_lossy().into_owned(),
    );
    assert!(validate_sandbox_launch_contract(&args, &escaped_env, &sb, &[live_root]).is_err());
}

#[test]
fn discord_keeps_a_local_store_only_if_asked_to_and_only_inside_the_sandbox() {
    let smoke = |more: &[&str]| {
        let args = ["sunrise-launcher", "sandbox-smoke"].iter().chain(more);
        match Cli::try_parse_from(args).unwrap().command {
            Command::SandboxSmoke { with_store, .. } => with_store,
            _ => unreachable!(),
        }
    };
    assert!(!smoke(&[]) && smoke(&["--with-store"]));

    let dir = tempfile::tempdir().unwrap();
    let paths = SandboxPaths::from_root(dir.path(), "phoenix-2.0.101989");
    let env = build_isolated_sandbox_env(&paths);
    let default = build_isolated_sandbox_args(1280, 720);
    assert!(default.iter().any(|arg| arg == "--no-store"));
    let args: Vec<String> = default.iter().filter(|arg| *arg != "--no-store").cloned().collect();

    let dll = dir.path().join("sunrise_core.dll");
    let live = dir.path().join("live");
    let check = |args: &[String], env: &BTreeMap<String, String>, dll: Option<&Path>| {
        validate_sandbox_launch_with_store(args, env, dll, dir.path(), &[live.clone()]).is_ok()
    };
    assert!(check(&args, &env, Some(&dll)));
    assert!(!check(&default, &env, Some(&dll)));
    assert!(!check(&args, &env, None), "without the DLL nothing blocks the credential store");

    for left_out in ["--secrets", "file", "--multi-instance"] {
        let args: Vec<String> = args.iter().filter(|arg| *arg != left_out).cloned().collect();
        assert!(!check(&args, &env, Some(&dll)), "{left_out}");
    }
    for name in ["DATA_DIR", "ROAMING_DIR"].iter().flat_map(|dir| {
        [format!("DISCORD_{dir}"), format!("LIBDISCORD_{dir}")]
    }) {
        let mut without = env.clone();
        without.remove(&name);
        assert!(!check(&args, &without, Some(&dll)), "{name}");
        for elsewhere in [dir.path().join("other"), live.join("data"), PathBuf::from(r"C:\Elsewhere")] {
            let mut moved = env.clone();
            moved.insert(name.clone(), elsewhere.to_string_lossy().into_owned());
            assert!(!check(&args, &moved, Some(&dll)), "{name}");
        }
    }
}

#[test]
fn cli_parses_all_subcommands() {
    assert!(matches!(
        Cli::try_parse_from(["sunrise-launcher", "verify-binary", r"C:\Discord.exe", "--pretty"])
            .unwrap()
            .command,
        Command::VerifyBinary { pretty: true, .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["sunrise-launcher", "sandbox-prepare"]).unwrap().command,
        Command::SandboxPrepare { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["sunrise-launcher", "sandbox-smoke", "--timeout-ms", "5000"])
            .unwrap()
            .command,
        Command::SandboxSmoke { timeout_ms: 5000, .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["sunrise-launcher", "status"]).unwrap().command,
        Command::Status { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["sunrise-launcher", "reset-quarantine"]).unwrap().command,
        Command::ResetQuarantine { .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["sunrise-launcher", "launch", "--safe-mode", "--background"]).unwrap().command,
        Command::Launch { safe_mode: true, background: true, .. }
    ));
    assert!(matches!(
        Cli::try_parse_from(["sunrise-launcher", "sandbox-smoke", "--background"]).unwrap().command,
        Command::SandboxSmoke { background: true, .. }
    ));
    let bg_si = build_startup_info(true);
    assert_eq!(bg_si.dwFlags.0, 0x0000_0001);
    assert_eq!(bg_si.wShowWindow, 4);
    let fg_si = build_startup_info(false);
    assert_eq!(fg_si.dwFlags.0, 0);
}

#[test]
fn boot_state_file_atomic_set_process_id_preserves_fault_telemetry() {
    let tmp = tempdir().unwrap();
    let mmap_path = tmp.path().join("boot-state.mmap");

    let bf = BootStateFile::open_or_create(
        &mmap_path,
        0,
        BootStage::NormalBoot,
        0,
        &["existing_quarantine".to_owned()],
    )
    .unwrap();

    // Simulate concurrent crash telemetry written by sunrise_core / VEH before set_process_id.
    unsafe {
        let view = sunrise_abi::AtomicBootState::from_ptr(bf.raw_ptr()).unwrap();
        view.set_active_hook(6, "gateway_dispatch_single");
        BootState::record_fault_atomic(bf.raw_ptr(), 0xC000_0005, 0x1400_2222, 0x2222);
    }

    bf.set_process_id(54_321).unwrap();

    let after = bf.read().unwrap();
    assert_eq!(after.process_id, 54_321);
    assert_eq!(after.boot_phase(), BootPhase::Crashed);
    assert_eq!(after.fault_hook_id, 6);
    assert_eq!(after.fault_hook_str(), "gateway_dispatch_single");
    assert_eq!(after.fault_code, 0xC000_0005);
    assert!(after.is_hook_quarantined("existing_quarantine"));
}

#[test]
fn spawn_process_with_pre_resume_records_pid_and_terminates_on_setup_failure() {
    use sunrise_launcher::error::LauncherError;
    use sunrise_launcher::injector::spawn_process_with_pre_resume;

    let tmp = tempdir().unwrap();
    let mmap_path = tmp.path().join("boot-state.mmap");
    let bf = BootStateFile::open_or_create(&mmap_path, 0, BootStage::NormalBoot, 0, &[]).unwrap();

    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let cmd_exe = PathBuf::from(system_root).join("System32").join("cmd.exe");
    let req = SpawnRequest {
        exe_path: cmd_exe.clone(),
        args: vec!["/c".to_owned(), "ping -n 10 127.0.0.1 >nul".to_owned()],
        working_dir: None,
        env_overrides: BTreeMap::new(),
        inherit_env: true,
        dll_path: None,
        use_job_object: false,
        background: true,
    };

    // Case 1: Pre-resume callback records PID before ResumeThread.
    let mut recorded_pid = 0u32;
    let spawned = spawn_process_with_pre_resume(&req, |pid| {
        recorded_pid = pid;
        bf.set_process_id(pid)
    })
    .unwrap();
    assert!(recorded_pid > 0);
    assert_eq!(recorded_pid, spawned.pid);
    assert_eq!(bf.read().unwrap().process_id, spawned.pid);
    assert!(spawned.terminate_and_wait(0, 5_000).unwrap());

    // Case 2: Pre-resume callback error terminates suspended child even with use_job_object=false.
    let mut failed_pid = 0u32;
    let err = spawn_process_with_pre_resume(&req, |pid| {
        failed_pid = pid;
        Err(LauncherError::Io(std::io::Error::other(
            "simulated pre-resume setup failure",
        )))
    });
    assert!(err.is_err());
    assert!(failed_pid > 0);
}

