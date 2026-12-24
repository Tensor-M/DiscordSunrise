use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use sunrise_abi::{
    BootPhase, BootStage, BootState, FORBIDDEN_SANDBOX_FILES, REQUIRED_SANDBOX_FLAGS,
    SANDBOX_ENV_VAR, SandboxPaths, build_sandbox_args, is_path_inside,
};

use crate::error::LauncherError;
use crate::injector::{SpawnRequest, spawn_process};
use crate::phoenix_locator::default_discord_base_dir;
use crate::privacy::{apply_privacy_env_defaults, validate_privacy_env};
use crate::watchdog::BootStateFile;

const FILE_SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;

const NO_STORE_FLAG: &str = "--no-store";

const SANDBOX_PROFILE_GUID: &str = "5e6c858f-0e22-4760-9afe-ea3317b67173";

const REQUIRED_DIR_ENV_KEYS: &[&str] = &[
    "LIBDISCORD_DATA_DIR",
    "LIBDISCORD_ROAMING_DIR",
    "DISCORD_DATA_DIR",
    "DISCORD_ROAMING_DIR",
    "DISCORD_USER_DATA_DIR",
    "DISCORD_DESKTOP_LOG_DIR",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
];

pub fn build_isolated_sandbox_args(width: u32, height: u32) -> Vec<String> {
    build_sandbox_args(width, height)
}

pub fn build_isolated_sandbox_env(paths: &SandboxPaths) -> BTreeMap<String, String> {
    let mut env = paths.build_env();
    let user_profile = paths.known_folders_dir.join(SANDBOX_PROFILE_GUID);
    env.insert(
        "USERPROFILE".to_owned(),
        user_profile.to_string_lossy().into_owned(),
    );
    env.insert(
        "DISCORD_DATA_DIR".to_owned(),
        paths.data_dir.to_string_lossy().into_owned(),
    );
    env.insert(
        "DISCORD_ROAMING_DIR".to_owned(),
        paths.roaming_dir.to_string_lossy().into_owned(),
    );
    apply_privacy_env_defaults(&mut env);
    env
}

const EXTRA_SKIPPED_SANDBOX_FILES: &[&str] = &[
    "accounts.json",
    "session.json",
];

#[derive(Debug, Clone)]
pub struct SandboxPrepareOptions {
    pub source_dir: PathBuf,
    pub sandbox_root: PathBuf,
    pub version_dir: String,
    pub overwrite_binary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxPrepareReport {
    pub sandbox_paths: SandboxPaths,
    pub copied_files: usize,
    pub copied_bytes: u64,
    pub skipped_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SandboxSmokeOptions {
    pub sandbox_root: PathBuf,
    pub version_dir: String,
    pub dll_path: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub timeout_ms: u64,
    pub background: bool,
    pub with_store: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxSmokeReport {
    pub exe_path: PathBuf,
    pub pid: u32,
    pub injected: bool,
    pub args: Vec<String>,
    pub env_keys: Vec<String>,
    pub final_phase: Option<BootPhase>,
    pub first_frame_seen: bool,
    pub quarantined_hooks: Vec<String>,
    pub fault_hook: Option<String>,
    pub terminated_cleanly: bool,
    pub elapsed_ms: u64,
}

pub fn forbidden_live_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(dir) = default_discord_base_dir() {
        roots.push(dir);
    }
    if let Ok(appdata) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(appdata).join("discord"));
    }
    roots
}

pub fn should_skip_sandbox_file(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    FORBIDDEN_SANDBOX_FILES
        .iter()
        .chain(EXTRA_SKIPPED_SANDBOX_FILES.iter())
        .any(|blocked| lower == blocked.to_ascii_lowercase())
}

fn is_path_inside_or_canonical(
    candidate: &Path,
    canon_candidate: Option<&Path>,
    root: &Path,
    canon_root: Option<&Path>,
) -> bool {
    is_path_inside(candidate, root)
        || canon_root.is_some_and(|cr| is_path_inside(candidate, cr))
        || canon_candidate.is_some_and(|cc| {
            is_path_inside(cc, root) || canon_root.is_some_and(|cr| is_path_inside(cc, cr))
        })
}

pub fn validate_sandbox_exe_target(
    exe_path: &Path,
    forbidden_roots: &[PathBuf],
) -> Result<(), LauncherError> {
    let canon_exe = fs::canonicalize(exe_path).ok();
    for root in forbidden_roots {
        let canon_root = fs::canonicalize(root).ok();
        if is_path_inside_or_canonical(exe_path, canon_exe.as_deref(), root, canon_root.as_deref())
        {
            return Err(LauncherError::UnsafeTarget(format!(
                "refusing to launch inside live Discord directory: {}",
                exe_path.display()
            )));
        }
    }
    if let Some(bin_dir) = exe_path.parent() {
        for forbidden in FORBIDDEN_SANDBOX_FILES {
            let bad_path = bin_dir.join(forbidden);
            if bad_path.exists() {
                return Err(LauncherError::SandboxViolation(format!(
                    "forbidden file present in sandbox binary dir: {}",
                    bad_path.display()
                )));
            }
        }
    }
    Ok(())
}

pub fn validate_sandbox_launch_contract(
    args: &[String],
    env: &BTreeMap<String, String>,
    sandbox_root: &Path,
    forbidden_roots: &[PathBuf],
) -> Result<(), LauncherError> {
    for flag in REQUIRED_SANDBOX_FLAGS {
        if !args.iter().any(|a| a == flag) {
            return Err(LauncherError::SandboxViolation(format!(
                "missing required sandbox CLI flag: {flag}"
            )));
        }
    }

    let secrets_idx = args.iter().position(|a| a == "--secrets");
    match secrets_idx.and_then(|idx| args.get(idx + 1)) {
        Some(val) if val == "file" => {}
        _ => {
            return Err(LauncherError::SandboxViolation(
                "--secrets must be immediately followed by 'file'".to_owned(),
            ));
        }
    }

    let expected_flags = [
        ("DISCORD_DESKTOP_MULTI_INSTANCE", "1"),
        ("DISCORD_DESKTOP_NO_TRAY", "1"),
        ("DISCORD_DESKTOP_UPDATER", "0"),
        (SANDBOX_ENV_VAR, "1"),
    ];
    for (k, expected) in expected_flags {
        match env.get(k).map(String::as_str) {
            Some(v) if v == expected => {}
            _ => {
                return Err(LauncherError::SandboxViolation(format!(
                    "required env {k} must equal {expected}"
                )));
            }
        }
    }

    let canon_root = fs::canonicalize(sandbox_root).ok();
    for key in REQUIRED_DIR_ENV_KEYS {
        let Some(val) = env.get(*key) else {
            return Err(LauncherError::SandboxViolation(format!(
                "missing required sandbox dir env: {key}"
            )));
        };
        let p = Path::new(val);
        if !is_path_inside(p, sandbox_root) {
            return Err(LauncherError::SandboxViolation(format!(
                "env {key} points outside sandbox root: {val}"
            )));
        }
        let canon_p = fs::canonicalize(p).ok();
        if let Some(ref cp) = canon_p {
            let inside_canon = canon_root
                .as_deref()
                .map(|cr| is_path_inside(cp, cr))
                .unwrap_or_else(|| is_path_inside(cp, sandbox_root));
            if !inside_canon {
                return Err(LauncherError::SandboxViolation(format!(
                    "env {key} points outside sandbox root: {val}"
                )));
            }
        }
        for root in forbidden_roots {
            let canon_forbidden = fs::canonicalize(root).ok();
            if is_path_inside_or_canonical(
                p,
                canon_p.as_deref(),
                root,
                canon_forbidden.as_deref(),
            ) {
                return Err(LauncherError::UnsafeTarget(format!(
                    "env {key} points into live Discord directory: {val}"
                )));
            }
        }
    }
    if !validate_privacy_env(env) {
        return Err(LauncherError::SandboxViolation(
            "privacy disable env defaults must be applied (SUNRISE_DISABLE_TELEMETRY=1, SUNRISE_DISABLE_CRASH_REPORTS=1, CRASH_REPORTS=0, empty SENTRY_DSN/HOOK_SENTRY_DSN/DISCORD_DESKTOP_CRASH_HANDLER, LIBDISCORD_DEV_ANALYTICS=0, unset LIBDISCORD_MUX_COLLECTOR)".to_owned(),
        ));
    }
    Ok(())
}

pub fn validate_sandbox_launch_with_store(
    args: &[String],
    env: &BTreeMap<String, String>,
    dll_path: Option<&Path>,
    sandbox_root: &Path,
    forbidden_roots: &[PathBuf],
) -> Result<(), LauncherError> {
    if args.iter().any(|arg| arg == NO_STORE_FLAG) {
        return Err(LauncherError::SandboxViolation(format!(
            "{NO_STORE_FLAG} and the local store exclude each other"
        )));
    }
    if dll_path.is_none() {
        return Err(LauncherError::SandboxViolation(
            "the local store needs the Sunrise DLL, which blocks the credential store and the registry".to_owned(),
        ));
    }
    for name in ["DATA_DIR", "ROAMING_DIR"] {
        let [ours, discords] = [format!("DISCORD_{name}"), format!("LIBDISCORD_{name}")];
        if env.get(&ours) != env.get(&discords) {
            return Err(LauncherError::SandboxViolation(format!(
                "{ours} and {discords} must be the same folder"
            )));
        }
    }
    let mut without_store = args.to_vec();
    without_store.push(NO_STORE_FLAG.to_owned());
    validate_sandbox_launch_contract(&without_store, env, sandbox_root, forbidden_roots)
}

fn ensure_sandbox_dirs(paths: &SandboxPaths) -> Result<(), LauncherError> {
    let user_profile = paths.known_folders_dir.join(SANDBOX_PROFILE_GUID);
    for dir in [
        &paths.root,
        &paths.binary_dir,
        &paths.data_dir,
        &paths.roaming_dir,
        &paths.user_data_dir,
        &paths.log_dir,
        &paths.local_dir,
        &paths.known_folders_dir,
        &user_profile,
        &paths.webview_dir,
        &paths.secrets_dir,
    ] {
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

fn copy_shared_file(src: &Path, dst: &Path) -> Result<u64, LauncherError> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut reader = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_ALL)
        .open(src)?;
    let mut writer = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dst)?;
    let bytes = std::io::copy(&mut reader, &mut writer)?;
    Ok(bytes)
}

fn copy_tree(
    src_dir: &Path,
    dst_dir: &Path,
    overwrite: bool,
    copied_files: &mut usize,
    copied_bytes: &mut u64,
    skipped_files: &mut Vec<String>,
) -> Result<(), LauncherError> {
    fs::create_dir_all(dst_dir)?;
    for entry in fs::read_dir(src_dir)? {
        let entry = entry?;
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let src_path = entry.path();
        let dst_path = dst_dir.join(&file_name);

        if should_skip_sandbox_file(&name) {
            skipped_files.push(name.into_owned());
            continue;
        }

        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            copy_tree(
                &src_path,
                &dst_path,
                overwrite,
                copied_files,
                copied_bytes,
                skipped_files,
            )?;
        } else if file_type.is_file() {
            if !overwrite && dst_path.is_file() {
                continue;
            }
            let bytes = copy_shared_file(&src_path, &dst_path)?;
            *copied_files += 1;
            *copied_bytes += bytes;
        }
    }
    Ok(())
}

pub fn prepare_sandbox(opts: &SandboxPrepareOptions) -> Result<SandboxPrepareReport, LauncherError> {
    let forbidden = forbidden_live_roots();
    let canon_sandbox = fs::canonicalize(&opts.sandbox_root).ok();
    for root in &forbidden {
        let canon_forbidden = fs::canonicalize(root).ok();
        if is_path_inside_or_canonical(
            &opts.sandbox_root,
            canon_sandbox.as_deref(),
            root,
            canon_forbidden.as_deref(),
        ) {
            return Err(LauncherError::UnsafeTarget(format!(
                "sandbox root cannot be inside live Discord dir: {}",
                opts.sandbox_root.display()
            )));
        }
    }
    if !opts.source_dir.is_dir() {
        return Err(LauncherError::PhoenixNotFound(
            opts.source_dir.to_string_lossy().into_owned(),
        ));
    }

    let paths = SandboxPaths::from_root(&opts.sandbox_root, &opts.version_dir);
    ensure_sandbox_dirs(&paths)?;

    let mut copied_files = 0usize;
    let mut copied_bytes = 0u64;
    let mut skipped_files = Vec::new();
    copy_tree(
        &opts.source_dir,
        &paths.binary_dir,
        opts.overwrite_binary,
        &mut copied_files,
        &mut copied_bytes,
        &mut skipped_files,
    )?;

    for blocked in FORBIDDEN_SANDBOX_FILES {
        let path = paths.binary_dir.join(blocked);
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
    }

    Ok(SandboxPrepareReport {
        sandbox_paths: paths,
        copied_files,
        copied_bytes,
        skipped_files,
    })
}

pub fn run_sandbox_smoke(opts: &SandboxSmokeOptions) -> Result<SandboxSmokeReport, LauncherError> {
    let paths = SandboxPaths::from_root(&opts.sandbox_root, &opts.version_dir);
    ensure_sandbox_dirs(&paths)?;

    let exe_path = paths.binary_dir.join("Discord.exe");
    let forbidden = forbidden_live_roots();
    validate_sandbox_exe_target(&exe_path, &forbidden)?;

    let mut args = build_isolated_sandbox_args(opts.width, opts.height);
    if opts.with_store {
        args.retain(|arg| arg != NO_STORE_FLAG);
    }
    let mut env = build_isolated_sandbox_env(&paths);
    if opts.background {
        env.insert("SUNRISE_BACKGROUND".to_owned(), "1".to_owned());
    }
    let boot_path = paths.root.join("boot-state.mmap");
    env.insert(
        "SUNRISE_BOOT_STATE_PATH".to_owned(),
        boot_path.to_string_lossy().into_owned(),
    );
    if opts.with_store {
        let dll = opts.dll_path.as_deref();
        validate_sandbox_launch_with_store(&args, &env, dll, &paths.root, &forbidden)?;
    } else {
        validate_sandbox_launch_contract(&args, &env, &paths.root, &forbidden)?;
    }

    let mut boot_file = BootStateFile::open_or_create(&boot_path, 0, BootStage::NormalBoot, 0, &[])?;

    let req = SpawnRequest {
        exe_path: exe_path.clone(),
        args: args.clone(),
        working_dir: Some(paths.binary_dir.clone()),
        env_overrides: env.clone(),
        inherit_env: true,
        dll_path: opts.dll_path.clone(),
        use_job_object: true,
        background: opts.background,
    };

    let started = Instant::now();
    let spawned = spawn_process(&req)?;
    boot_file.set_process_id(spawned.pid)?;

    let deadline = Duration::from_millis(opts.timeout_ms);
    let mut last_state: Option<BootState> = None;
    while started.elapsed() < deadline {
        last_state = boot_file.read();
        if let Some(ref st) = last_state {
            if st.boot_phase() == BootPhase::Crashed {
                break;
            }
        }
        if spawned.try_exit_code().is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    let final_state = boot_file.read().or(last_state);
    let terminated_cleanly = spawned.terminate_and_wait(0, 5_000)?;

    Ok(SandboxSmokeReport {
        exe_path,
        pid: spawned.pid,
        injected: spawned.injected,
        args,
        env_keys: env.keys().cloned().collect(),
        final_phase: final_state.as_ref().map(BootState::boot_phase),
        first_frame_seen: final_state
            .as_ref()
            .map(|s| s.first_frame_seen != 0)
            .unwrap_or(false),
        quarantined_hooks: final_state
            .as_ref()
            .map(BootState::quarantined_list)
            .unwrap_or_default(),
        fault_hook: final_state
            .as_ref()
            .map(BootState::fault_hook_str)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        terminated_cleanly,
        elapsed_ms: started.elapsed().as_millis() as u64,
    })
}
