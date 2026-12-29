use clap::Parser;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use sunrise_abi::{
    BootPhase, BootStage, BootState, FORBIDDEN_SANDBOX_FILES, SANDBOX_ENV_VAR, SandboxPaths,
};
use sunrise_launcher::cli::{Cli, Command};
use sunrise_launcher::commands::run;
use sunrise_launcher::error::{LauncherError, win32_error_code};
use sunrise_launcher::injector::{
    SpawnRequest, build_startup_info, build_unicode_env_block, build_windows_command_line,
    spawn_process, validate_wow64_flag, validate_wow64_machine,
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
    )
    .unwrap();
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

    let block = build_unicode_env_block(&base, &overrides).unwrap();
    assert!(block.ends_with(&[0, 0]));
    let text = String::from_utf16(&block[..block.len() - 2]).unwrap();
    let entries: Vec<&str> = text.split('\0').collect();
    assert_eq!(entries.len(), 3);
    assert!(entries.iter().any(|e| e.eq_ignore_ascii_case(r"libdiscord_data_dir=C:\Sandbox\data")));
    assert!(entries.iter().any(|e| *e == "SUNRISE_SANDBOX_ISOLATE=1"));
}

#[test]
fn env_block_validation_and_edge_cases() {
    // Empty environment block must still be double-NUL terminated for CreateProcessW.
    let empty = BTreeMap::new();
    let empty_block = build_unicode_env_block(&empty, &empty).unwrap();
    assert_eq!(empty_block, vec![0u16, 0u16]);

    // Windows hidden drive-letter keys starting with '=' at index 0 must be preserved.
    let mut base = BTreeMap::new();
    base.insert("=C:".to_owned(), r"C:\Windows".to_owned());
    base.insert("=D:".to_owned(), r"D:\Work".to_owned());
    let mut overrides = BTreeMap::new();
    overrides.insert("=c:".to_owned(), r"C:\Users".to_owned());
    let drive_block = build_unicode_env_block(&base, &overrides).unwrap();
    assert!(drive_block.ends_with(&[0, 0]));
    let drive_text = String::from_utf16(&drive_block[..drive_block.len() - 2]).unwrap();
    let drive_entries: Vec<&str> = drive_text.split('\0').collect();
    assert_eq!(drive_entries.len(), 2);
    assert!(drive_entries.contains(&r"=c:=C:\Users"));
    assert!(drive_entries.contains(&r"=D:=D:\Work"));

    // Empty keys are rejected.
    let mut empty_key = BTreeMap::new();
    empty_key.insert(String::new(), "value".to_owned());
    assert!(matches!(
        build_unicode_env_block(&empty_key, &empty),
        Err(LauncherError::InvalidArg(_))
    ));
    assert!(matches!(
        build_unicode_env_block(&empty, &empty_key),
        Err(LauncherError::InvalidArg(_))
    ));

    // Embedded NULs in keys or values are rejected.
    let mut nul_key = BTreeMap::new();
    nul_key.insert("BAD\0KEY".to_owned(), "value".to_owned());
    assert!(matches!(
        build_unicode_env_block(&nul_key, &empty),
        Err(LauncherError::InvalidArg(_))
    ));
    assert!(matches!(
        build_unicode_env_block(&empty, &nul_key),
        Err(LauncherError::InvalidArg(_))
    ));

    let mut nul_val = BTreeMap::new();
    nul_val.insert("GOOD_KEY".to_owned(), "bad\0value".to_owned());
    assert!(matches!(
        build_unicode_env_block(&nul_val, &empty),
        Err(LauncherError::InvalidArg(_))
    ));
    assert!(matches!(
        build_unicode_env_block(&empty, &nul_val),
        Err(LauncherError::InvalidArg(_))
    ));

    // Non-leading '=' in keys is rejected.
    for bad_key in ["FOO=BAR", "=C:=D", "A="] {
        let mut bad = BTreeMap::new();
        bad.insert(bad_key.to_owned(), "1".to_owned());
        assert!(
            matches!(
                build_unicode_env_block(&bad, &empty),
                Err(LauncherError::InvalidArg(_))
            ),
            "expected key {bad_key:?} to be rejected in base"
        );
        assert!(
            matches!(
                build_unicode_env_block(&empty, &bad),
                Err(LauncherError::InvalidArg(_))
            ),
            "expected key {bad_key:?} to be rejected in overrides"
        );
    }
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
            next_stage: BootStage::NormalBoot,
            failures: 1,
            quarantined_hook: Some("taffy_node_style".to_owned()),
            reason: "fault recorded in boot-state (exit 1)".to_owned(),
        }
    );

    let nobody = BootState::new(1234, 0);
    let d1 = evaluate_boot_outcome(BootStage::NormalBoot, 0, Some(1), 2000, Some(&nobody), 15_000);
    assert!(matches!(d1, WatchdogDecision::Retry { next_stage: BootStage::PartialSafeMode, failures: 1, .. }));

    let mut again = reread;
    assert!(again.quarantine_active_hook());
    let d2 = evaluate_boot_outcome(BootStage::PartialSafeMode, 1, Some(1), 2000, Some(&again), 15_000);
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

    let data_dir = tmp.path().to_str().unwrap();
    let reset = ["sunrise-launcher", "reset-quarantine", "--data-dir", data_dir];
    run(Cli::try_parse_from(reset).unwrap()).unwrap();
    assert_eq!(QuarantineStore::load(&q_path), QuarantineStore::default());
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
    assert!(validate_sandbox_launch_contract(&args, &escaped_env, &sb, &[live_root.clone()]).is_err());

    let mut traversal_env = env.clone();
    traversal_env.insert(
        "LIBDISCORD_DATA_DIR".to_owned(),
        format!(r"{}\..\escaped", sb.display()),
    );
    assert!(validate_sandbox_launch_contract(&args, &traversal_env, &sb, &[live_root.clone()]).is_err());

    let prefixed_live_exe = PathBuf::from(format!(r"\\?\{}", live_exe.display()));
    assert!(validate_sandbox_exe_target(&prefixed_live_exe, &[live_root]).is_err());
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
fn command_line_and_spawn_reject_interior_nuls() {
    assert!(matches!(
        build_windows_command_line(Path::new("C:\\app\0evil.exe"), &[]),
        Err(LauncherError::InvalidArg(_))
    ));
    assert!(matches!(
        build_windows_command_line(
            Path::new(r"C:\Program Files\App\test.exe"),
            &["--ok".to_owned(), "bad\0arg".to_owned()],
        ),
        Err(LauncherError::InvalidArg(_))
    ));

    let base_req = SpawnRequest {
        exe_path: PathBuf::from(r"C:\Windows\System32\cmd.exe"),
        args: vec!["/c".to_owned(), "exit 0".to_owned()],
        working_dir: None,
        env_overrides: BTreeMap::new(),
        inherit_env: false,
        dll_path: None,
        use_job_object: false,
        background: true,
    };

    let mut nul_exe = base_req.clone();
    nul_exe.exe_path = PathBuf::from("C:\\Windows\\System32\\cmd\0.exe");
    assert!(matches!(
        spawn_process(&nul_exe),
        Err(LauncherError::InvalidArg(_))
    ));

    let mut nul_arg = base_req.clone();
    nul_arg.args = vec!["/c".to_owned(), "echo\0evil".to_owned()];
    assert!(matches!(
        spawn_process(&nul_arg),
        Err(LauncherError::InvalidArg(_))
    ));

    let mut nul_cwd = base_req.clone();
    nul_cwd.working_dir = Some(PathBuf::from("C:\\bad\0dir"));
    assert!(matches!(
        spawn_process(&nul_cwd),
        Err(LauncherError::InvalidArg(_))
    ));

    let mut nul_dll = base_req;
    nul_dll.dll_path = Some(PathBuf::from("C:\\bad\0hook.dll"));
    assert!(matches!(
        spawn_process(&nul_dll),
        Err(LauncherError::InvalidArg(_))
    ));
}

#[test]
fn win32_error_code_normalizes_facility_win32_and_preserves_other_hresults() {
    use windows::Win32::Foundation::{
        CO_E_NOTINITIALIZED, E_FAIL, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND,
    };
    use windows::core::Error;

    let access_denied: Error = ERROR_ACCESS_DENIED.into();
    assert_eq!(win32_error_code(&access_denied), ERROR_ACCESS_DENIED.0);

    let file_not_found: Error = ERROR_FILE_NOT_FOUND.into();
    assert_eq!(win32_error_code(&file_not_found), ERROR_FILE_NOT_FOUND.0);

    let e_fail = Error::from(E_FAIL);
    assert_eq!(win32_error_code(&e_fail), E_FAIL.0 as u32);

    let co_not_init = Error::from(CO_E_NOTINITIALIZED);
    assert_eq!(win32_error_code(&co_not_init), CO_E_NOTINITIALIZED.0 as u32);
}

#[test]
fn wow64_target_validation_rejects_wow64_and_accepts_native() {
    use windows::Win32::System::SystemInformation::{
        IMAGE_FILE_MACHINE_I386, IMAGE_FILE_MACHINE_UNKNOWN,
    };

    assert!(validate_wow64_machine(IMAGE_FILE_MACHINE_UNKNOWN).is_ok());
    assert!(matches!(
        validate_wow64_machine(IMAGE_FILE_MACHINE_I386),
        Err(LauncherError::UnsafeTarget(_))
    ));

    assert!(validate_wow64_flag(false).is_ok());
    assert!(matches!(
        validate_wow64_flag(true),
        Err(LauncherError::UnsafeTarget(_))
    ));

    // Integration check on 64-bit Windows: attempting APC injection into a
    // 32-bit SysWOW64 process must fail with UnsafeTarget and terminate the
    // suspended child process before VirtualAllocEx / QueueUserAPC.
    let system_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    let wow64_cmd = PathBuf::from(system_root).join("SysWOW64").join("cmd.exe");
    if wow64_cmd.is_file() {
        let tmp = tempdir().unwrap();
        let dummy_dll = tmp.path().join("dummy.dll");
        fs::write(&dummy_dll, b"stub").unwrap();
        let req = SpawnRequest {
            exe_path: wow64_cmd,
            args: vec!["/c".to_owned(), "exit 0".to_owned()],
            working_dir: None,
            env_overrides: BTreeMap::new(),
            inherit_env: true,
            dll_path: Some(dummy_dll),
            use_job_object: true,
            background: true,
        };
        assert!(matches!(
            spawn_process(&req),
            Err(LauncherError::UnsafeTarget(_))
        ));
    }
}
