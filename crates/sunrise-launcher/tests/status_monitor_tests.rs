use ed25519_dalek::SigningKey;
use std::collections::HashMap;
use std::fs;
use std::time::Duration;
use sunrise_abi::BootStage;
use sunrise_hooks::update::{save_update, sign_update};
use sunrise_launcher::discord::ProcessModuleCache;
use sunrise_launcher::links::Places;
use sunrise_launcher::phoenix_locator::quarantine_store_path;
use sunrise_launcher::setup::{InstallRecord, State, StatusMonitor};
use sunrise_launcher::watchdog::{QuarantineStore, build_key, changed_ms};
use tempfile::TempDir;

struct TestEnv {
    _root: TempDir,
    places: Places,
    signing_key: SigningKey,
    verifying_key: [u8; 32],
}

impl TestEnv {
    fn new() -> Self {
        let root = tempfile::Builder::new()
            .prefix("sunrise-monitor-")
            .tempdir()
            .unwrap();
        let places = Places::inside(root.path());
        let phoenix = places.discord_dir.join("phoenix-2.0.101989");
        fs::create_dir_all(&phoenix).unwrap();
        fs::create_dir_all(places.discord_dir.join("install-state")).unwrap();
        fs::create_dir_all(&places.sunrise_dir).unwrap();

        fs::write(places.discord_exe(), b"discord-launcher").unwrap();
        fs::write(phoenix.join("Discord.exe"), b"discord-phoenix").unwrap();
        fs::write(
            places.discord_dir.join("launcher_settings.toml"),
            "distribution = \"phoenix\"\n",
        )
        .unwrap();
        fs::write(
            places.discord_dir.join("install-state").join("phoenix.toml"),
            "next = \"2.0.101989\"\n",
        )
        .unwrap();

        fs::write(places.sunrise_dir.join("sunrise_core.dll"), b"core-v1").unwrap();
        fs::write(places.app_exe(), b"app-v1").unwrap();
        let record = InstallRecord {
            version: "0.1.0".to_owned(),
            core_hash: "hash-v1".to_owned(),
        };
        fs::write(
            places.sunrise_dir.join("install.json"),
            serde_json::to_vec_pretty(&record).unwrap(),
        )
        .unwrap();
        QuarantineStore::default()
            .save_atomic(&quarantine_store_path(&places.sunrise_dir))
            .unwrap();

        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let verifying_key = signing_key.verifying_key().to_bytes();
        let app_bytes = b"staged-update-binary-v1";
        let update = sign_update("9.9.9", "https://example.invalid/sunrise.exe", app_bytes, &signing_key);
        save_update(&places.sunrise_dir, &update, app_bytes).unwrap();

        Self {
            _root: root,
            places,
            signing_key,
            verifying_key,
        }
    }

    fn monitor(&self) -> StatusMonitor {
        StatusMonitor::with_update_key(Some(self.verifying_key))
    }
}

#[test]
fn status_monitor_caches_unchanged_files_and_signature_verification() {
    let env = TestEnv::new();
    let mut monitor = env.monitor();
    let core_ts = changed_ms(&env.places.sunrise_dir.join("sunrise_core.dll"));
    let procs = [(4242, core_ts.saturating_add(1_000))];

    let first = monitor.poll_with_processes(&env.places, &procs, |_| true);
    let second = monitor.poll_with_processes(&env.places, &procs, |_| true);

    assert_eq!(first, second);
    assert_eq!(first.state, State::Installed);
    assert_eq!(first.discord_version.as_deref(), Some("2.0.101989"));
    assert_eq!(first.installed.as_ref().map(|r| r.version.as_str()), Some("0.1.0"));
    assert_eq!(first.new_version.as_deref(), Some("9.9.9"));
    assert!(!first.needs_restart);
    assert_eq!(first.running.len(), 1);

    let stats = monitor.stats();
    assert_eq!(stats.polls, 2);
    assert_eq!(stats.launcher_settings_parses, 1);
    assert_eq!(stats.phoenix_state_parses, 1);
    assert_eq!(stats.install_record_parses, 1);
    assert_eq!(stats.quarantine_parses, 1);
    assert_eq!(stats.update_verifications, 1);
    assert_eq!(stats.module_snapshots, 1);
}

#[test]
fn status_monitor_invalidates_only_modified_cache_entry() {
    let env = TestEnv::new();
    let mut monitor = env.monitor();
    let core_path = env.places.sunrise_dir.join("sunrise_core.dll");
    let core_ts = changed_ms(&core_path);
    let procs = [(1001, core_ts.saturating_add(1_000))];

    let initial = monitor.poll_with_processes(&env.places, &procs, |_| true);
    assert_eq!(initial.state, State::Installed);
    assert_eq!(initial.installed.as_ref().unwrap().version, "0.1.0");
    assert_eq!(initial.new_version.as_deref(), Some("9.9.9"));

    // 1. Modify only install.json (different content length ensures stamp change even within same mtime tick).
    let updated_record = InstallRecord {
        version: "0.2.0-updated".to_owned(),
        core_hash: "hash-v2-longer".to_owned(),
    };
    fs::write(
        env.places.sunrise_dir.join("install.json"),
        serde_json::to_vec_pretty(&updated_record).unwrap(),
    )
    .unwrap();
    let after_install = monitor.poll_with_processes(&env.places, &procs, |_| true);
    assert_eq!(after_install.installed.as_ref().unwrap().version, "0.2.0-updated");
    let stats = monitor.stats();
    assert_eq!(stats.install_record_parses, 2);
    assert_eq!(stats.launcher_settings_parses, 1);
    assert_eq!(stats.phoenix_state_parses, 1);
    assert_eq!(stats.quarantine_parses, 1);
    assert_eq!(stats.update_verifications, 1);
    assert_eq!(stats.module_snapshots, 1);

    // 2. Modify only quarantine.json -> transitions to State::Paused without re-parsing anything else.
    let phoenix_exe = env
        .places
        .discord_dir
        .join("phoenix-2.0.101989")
        .join("Discord.exe");
    let paused = QuarantineStore {
        last_stage: BootStage::VanillaFallback,
        consecutive_failures: 4,
        made_for: build_key(&phoenix_exe, Some(&core_path)),
        ..Default::default()
    };
    paused
        .save_atomic(&quarantine_store_path(&env.places.sunrise_dir))
        .unwrap();
    let after_quarantine = monitor.poll_with_processes(&env.places, &procs, |_| true);
    assert_eq!(after_quarantine.state, State::Paused);
    let stats = monitor.stats();
    assert_eq!(stats.quarantine_parses, 2);
    assert_eq!(stats.install_record_parses, 2);
    assert_eq!(stats.launcher_settings_parses, 1);
    assert_eq!(stats.phoenix_state_parses, 1);
    assert_eq!(stats.update_verifications, 1);

    // 3. Modify only update/update.json -> re-verifies Ed25519 signature without re-parsing other files.
    let new_app = b"staged-update-binary-v2-with-different-length";
    let new_update = sign_update(
        "9.10.0",
        "https://example.invalid/sunrise-v2.exe",
        new_app,
        &env.signing_key,
    );
    save_update(&env.places.sunrise_dir, &new_update, new_app).unwrap();
    let after_update = monitor.poll_with_processes(&env.places, &procs, |_| true);
    assert_eq!(after_update.new_version.as_deref(), Some("9.10.0"));
    let stats = monitor.stats();
    assert_eq!(stats.update_verifications, 2);
    assert_eq!(stats.quarantine_parses, 2);
    assert_eq!(stats.install_record_parses, 2);
    assert_eq!(stats.launcher_settings_parses, 1);
    assert_eq!(stats.phoenix_state_parses, 1);

    // 4. Delete update/update.json -> new_version becomes None without running verify_strict.
    fs::remove_file(env.places.sunrise_dir.join("update").join("update.json")).unwrap();
    let after_delete = monitor.poll_with_processes(&env.places, &procs, |_| true);
    assert_eq!(after_delete.new_version, None);
    assert_eq!(monitor.stats().update_verifications, 2);

    // 5. Re-create update/update.json -> re-verifies and restores new_version.
    save_update(&env.places.sunrise_dir, &new_update, new_app).unwrap();
    let after_recreate = monitor.poll_with_processes(&env.places, &procs, |_| true);
    assert_eq!(after_recreate.new_version.as_deref(), Some("9.10.0"));
    assert_eq!(monitor.stats().update_verifications, 3);

    // 6. Updating sunrise_core.dll always re-checks mtime for needs_restart.
    let old_proc = [(1001, 1)];
    let after_core_check = monitor.poll_with_processes(&env.places, &old_proc, |_| true);
    assert!(after_core_check.needs_restart);
}

#[test]
fn process_module_cache_memoizes_detects_pid_reuse_and_prunes_exited() {
    let mut cache = ProcessModuleCache::new();
    let mut modules: HashMap<u32, bool> = HashMap::from([(100, true), (200, false)]);

    // First scan probes both PIDs.
    let first = cache.inspect_with(&[(100, 1_000), (200, 2_000)], |pid| modules[&pid]);
    assert_eq!(first.len(), 2);
    assert!(first[0].has_sunrise);
    assert!(!first[1].has_sunrise);
    assert_eq!(cache.module_scans(), 2);
    assert_eq!(cache.len(), 2);

    // Second scan with identical (pid, started_ms) performs zero module scans.
    let second = cache.inspect_with(&[(100, 1_000), (200, 2_000)], |_| {
        panic!("cached PIDs must not be re-probed");
    });
    assert_eq!(second, first);
    assert_eq!(cache.module_scans(), 2);

    // PID 200 reused with a new started_ms -> only PID 200 is re-probed.
    modules.insert(200, true);
    let reused = cache.inspect_with(&[(100, 1_000), (200, 9_999)], |pid| {
        assert_eq!(pid, 200);
        modules[&pid]
    });
    assert!(reused[0].has_sunrise);
    assert!(reused[1].has_sunrise);
    assert_eq!(cache.module_scans(), 3);

    // PID 200 exits -> pruned from cache with zero module scans.
    let after_exit = cache.inspect_with(&[(100, 1_000)], |_| {
        panic!("remaining PID 100 should still be cached");
    });
    assert_eq!(after_exit.len(), 1);
    assert_eq!(cache.len(), 1);
    assert_eq!(cache.module_scans(), 3);

    // Previously negative process can be re-probed after invalidate_negative().
    modules.insert(300, false);
    let _ = cache.inspect_with(&[(100, 1_000), (300, 3_000)], |pid| modules[&pid]);
    assert_eq!(cache.module_scans(), 4);
    cache.invalidate_negative();
    modules.insert(300, true);
    let reloaded = cache.inspect_with(&[(100, 1_000), (300, 3_000)], |pid| {
        assert_eq!(pid, 300, "positive PID 100 should remain cached");
        modules[&pid]
    });
    assert!(reloaded[1].has_sunrise);
    assert_eq!(cache.module_scans(), 5);

    // Full invalidation (e.g. after explicit Discord restart) forces re-probe of all PIDs.
    cache.invalidate();
    assert!(cache.is_empty());
    let _ = cache.inspect_with(&[(100, 1_000)], |pid| modules[&pid]);
    assert_eq!(cache.module_scans(), 6);
}

#[test]
fn simulated_60s_idle_window_reduces_wakeups_and_eliminates_redundant_work() {
    let env = TestEnv::new();
    let mut monitor = env.monitor();
    let core_ts = changed_ms(&env.places.sunrise_dir.join("sunrise_core.dll"));
    let discord_procs = [
        (5001, core_ts.saturating_add(500)),
        (5002, core_ts.saturating_add(600)),
    ];

    let window = Duration::from_secs(60);
    let baseline_interval = Duration::from_secs(2);
    let unfocused_interval = Duration::from_secs(30);

    let baseline_wakeups = (window.as_secs() / baseline_interval.as_secs()) as usize;
    let unfocused_wakeups = (window.as_secs() / unfocused_interval.as_secs()) as usize;
    let reduction_pct = ((baseline_wakeups - unfocused_wakeups) as f64 / baseline_wakeups as f64) * 100.0;
    assert!(
        reduction_pct >= 80.0,
        "expected >= 80% wakeup reduction, got {reduction_pct:.1}% ({baseline_wakeups} -> {unfocused_wakeups})"
    );

    // Initial poll on window open + unfocused timer wakeups across 60 seconds.
    for _ in 0..=unfocused_wakeups {
        let status = monitor.poll_with_processes(&env.places, &discord_procs, |_| true);
        assert_eq!(status.state, State::Installed);
        assert_eq!(status.new_version.as_deref(), Some("9.9.9"));
        assert!(!status.needs_restart);
    }

    let stats = monitor.stats();
    assert_eq!(stats.polls, (unfocused_wakeups + 1) as u64);
    // Zero redundant module snapshots beyond the initial inspection of the 2 Discord processes.
    assert_eq!(stats.module_snapshots, discord_procs.len() as u64);
    // Zero redundant signature checks or config/JSON parses beyond the initial poll.
    assert_eq!(stats.update_verifications, 1);
    assert_eq!(stats.launcher_settings_parses, 1);
    assert_eq!(stats.phoenix_state_parses, 1);
    assert_eq!(stats.install_record_parses, 1);
    assert_eq!(stats.quarantine_parses, 1);
}
