use std::fs;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use sunrise_abi::{BootStage, BootState, CANONICAL_RVA_KEYS, LocatorTable, SunriseCaps};
use sunrise_hooks::PeImage;
use sunrise_launcher::discord::{close_discord, find_running, phoenix_args, uses_phoenix};
use sunrise_launcher::error::LauncherError;
use sunrise_launcher::launch::{LaunchOptions, Opened, open_discord};
use sunrise_launcher::links::{Places, point_to_sunrise, split_command};
use sunrise_launcher::old_discord::{
    CHOICE_FILE, NEXT_CACHE_FILE, keep_old_discord, pick_to_open, use_new_discord,
};
use sunrise_launcher::phoenix_locator::{
    boot_state_path, locator_cache_path, quarantine_store_path, resolve_phoenix_in_dir,
};
use sunrise_launcher::registry::{delete_key, read_text, write_text};
use sunrise_launcher::setup::{State, clear_crashes, get_status, install, uninstall};
use sunrise_launcher::shortcut::{Shortcut, read_shortcut, save_shortcut};
use sunrise_launcher::watchdog::{QuarantineStore, build_key, find_late_crash};
use tempfile::TempDir;

fn long_name(path: &Path) -> PathBuf {
    let path = path.canonicalize().unwrap();
    PathBuf::from(path.to_str().unwrap().trim_start_matches(r"\\?\"))
}

struct FakePc {
    places: Places,
    app: PathBuf,
    _root: TempDir,
}

impl FakePc {
    fn new() -> Self {
        let root = tempfile::Builder::new().prefix("sunrise-setup-").tempdir().unwrap();
        let folder = long_name(root.path());
        let places = Places::inside(&folder);
        let exe = places.discord_exe();
        let phoenix = places.discord_dir.join("phoenix-2.0.101989");
        fs::create_dir_all(&phoenix).unwrap();
        fs::create_dir_all(places.discord_dir.join("install-state")).unwrap();
        fs::create_dir_all(places.start_menu.join("Discord Inc")).unwrap();
        fs::create_dir_all(folder.join("Desktop")).unwrap();
        fs::write(places.discord_dir.join("launcher_settings.toml"), "distribution = \"phoenix\"\n").unwrap();
        fs::write(places.discord_dir.join(r"install-state\phoenix.toml"), "next = \"2.0.101989\"\n").unwrap();
        fs::copy(sleeper(), &exe).unwrap();
        fs::copy(sleeper(), phoenix.join("Discord.exe")).unwrap();

        let pc = Self {
            app: folder.join("DiscordSunrise.exe"),
            places,
            _root: root,
        };
        fs::write(&pc.app, b"app").unwrap();
        pc.add_link("Start Menu/Discord.lnk", &exe, "");
        pc.add_link("Start Menu/Discord Inc/Discord.lnk", &exe, "--processStart Discord.exe");
        pc.add_link("Desktop/Other.lnk", &sleeper(), "");
        write_text(&pc.places.startup_key(), "Discord", &pc.startup_command()).unwrap();
        write_text(&pc.places.url_key(), "", &pc.url_command()).unwrap();
        pc
    }

    fn path(&self, inner: &str) -> PathBuf {
        self.places.discord_dir.parent().unwrap().join(inner)
    }

    fn add_link(&self, inner: &str, target: &Path, args: &str) {
        let shortcut = Shortcut {
            target: target.to_path_buf(),
            args: args.to_owned(),
            ..Default::default()
        };
        save_shortcut(&self.path(inner), &shortcut).unwrap();
    }

    fn link(&self, inner: &str) -> Shortcut {
        read_shortcut(&self.path(inner)).unwrap()
    }

    fn startup_command(&self) -> String {
        format!(
            "\"{}\" --processStart Discord.exe --process-start-args \"--start-inactive\"",
            self.places.discord_exe().display()
        )
    }

    fn url_command(&self) -> String {
        format!("\"{}\" --url -- \"%1\"", self.places.discord_exe().display())
    }

    fn install(&self) {
        install(&self.places, &self.app, b"core", "0.1.0").unwrap();
    }
}

impl Drop for FakePc {
    fn drop(&mut self) {
        let _ = close_discord(&self.places.discord_dir);
        delete_key(&self.places.registry_root);
    }
}

fn sleeper() -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
    Path::new(&root).join(r"System32\PING.EXE")
}

#[test]
fn install_then_uninstall_puts_everything_back() {
    let pc = FakePc::new();
    let app = pc.places.app_exe();
    assert_eq!(get_status(&pc.places).state, State::NotInstalled);

    pc.install();
    let status = get_status(&pc.places);
    assert_eq!(status.state, State::Installed);
    assert_eq!(status.discord_version.as_deref(), Some("2.0.101989"));
    assert_eq!(status.installed.unwrap().version, "0.1.0");

    let link = pc.link("Start Menu/Discord.lnk");
    assert_eq!((link.target, link.args.as_str()), (app.clone(), "launch"));
    assert!(link.icon.ends_with("Discord.exe"));
    assert_eq!(
        pc.link("Start Menu/Discord Inc/Discord.lnk").args,
        "launch -- --processStart Discord.exe"
    );
    assert_eq!(pc.link("Start Menu/Discord Sunrise.lnk").target, app);
    assert!(pc.link("Desktop/Other.lnk").target.ends_with("PING.EXE"));
    assert_eq!(
        read_text(&pc.places.url_key(), "").unwrap(),
        format!("\"{}\" launch -- --url -- \"%1\"", app.display())
    );
    assert_eq!(
        read_text(&pc.places.startup_key(), "Discord").unwrap(),
        format!(
            "\"{}\" launch -- --processStart Discord.exe --process-start-args \"--start-inactive\"",
            app.display()
        )
    );
    assert_eq!(
        read_text(&pc.places.uninstall_key(), "UninstallString").unwrap(),
        format!("\"{}\" uninstall", app.display())
    );

    fs::create_dir_all(pc.places.sunrise_dir.join("themes")).unwrap();
    fs::write(pc.places.sunrise_dir.join(r"themes\mine.css"), b"x").unwrap();
    uninstall(&pc.places, false).unwrap();

    assert_eq!(get_status(&pc.places).state, State::NotInstalled);
    let link = pc.link("Start Menu/Discord.lnk");
    assert_eq!((link.target, link.args.as_str()), (pc.places.discord_exe(), ""));
    assert_eq!(
        pc.link("Start Menu/Discord Inc/Discord.lnk").args,
        "--processStart Discord.exe"
    );
    assert_eq!(read_text(&pc.places.startup_key(), "Discord").unwrap(), pc.startup_command());
    assert_eq!(read_text(&pc.places.url_key(), "").unwrap(), pc.url_command());
    assert!(read_text(&pc.places.uninstall_key(), "DisplayName").is_none());
    assert!(!pc.path("Start Menu/Discord Sunrise.lnk").exists());
    assert!(!app.exists());
    assert!(pc.places.sunrise_dir.join(r"themes\mine.css").is_file());

    pc.install();
    uninstall(&pc.places, true).unwrap();
    assert!(!pc.places.sunrise_dir.exists());
    assert!(pc.places.discord_exe().is_file());
}

#[test]
fn links_reset_by_discord_are_fixed_again() {
    let pc = FakePc::new();
    pc.install();
    let fixed = read_text(&pc.places.url_key(), "").unwrap();
    point_to_sunrise(&pc.places).unwrap();
    assert_eq!(read_text(&pc.places.url_key(), "").unwrap(), fixed);

    write_text(&pc.places.url_key(), "", &pc.url_command()).unwrap();
    pc.add_link("Desktop/Discord.lnk", &pc.places.discord_exe(), "");
    point_to_sunrise(&pc.places).unwrap();
    assert_eq!(read_text(&pc.places.url_key(), "").unwrap(), fixed);
    assert_eq!(pc.link("Desktop/Discord.lnk").target, pc.places.app_exe());
}

#[test]
fn install_replaces_files_that_are_in_use() {
    let pc = FakePc::new();
    pc.install();
    let core = pc.places.sunrise_dir.join("sunrise_core.dll");
    fs::copy(sleeper(), &core).unwrap();
    let mut running = Command::new(&core).args(["-n", "30", "127.0.0.1"]).spawn().unwrap();
    install(&pc.places, &pc.app, b"newer core", "0.2.0").unwrap();
    assert_eq!(fs::read(&core).unwrap(), b"newer core");
    assert_eq!(get_status(&pc.places).installed.unwrap().version, "0.2.0");
    running.kill().unwrap();
    running.wait().unwrap();
    uninstall(&pc.places, true).unwrap();
    assert!(!pc.places.sunrise_dir.exists());
}

#[test]
fn status_covers_missing_discord_and_missing_files() {
    let pc = FakePc::new();
    pc.install();
    fs::remove_file(pc.places.sunrise_dir.join("sunrise_core.dll")).unwrap();
    assert_eq!(get_status(&pc.places).state, State::FilesMissing);

    fs::write(pc.places.discord_dir.join("launcher_settings.toml"), "distribution = \"electron\"\n").unwrap();
    assert_eq!(get_status(&pc.places).state, State::OldDiscord);
    assert!(install(&pc.places, &pc.app, b"core", "0.1.0").is_err());

    fs::remove_file(pc.places.discord_exe()).unwrap();
    assert_eq!(get_status(&pc.places).state, State::NoDiscord);
}

#[test]
fn pause_ends_when_discord_or_sunrise_changes() {
    let pc = FakePc::new();
    pc.install();
    let phoenix = pc.places.discord_dir.join(r"phoenix-2.0.101989\Discord.exe");
    let core = pc.places.sunrise_dir.join("sunrise_core.dll");
    let crashes = QuarantineStore {
        last_stage: BootStage::VanillaFallback,
        consecutive_failures: 4,
        made_for: build_key(&phoenix, Some(&core)),
        ..Default::default()
    };
    let store = quarantine_store_path(&pc.places.sunrise_dir);
    crashes.save_atomic(&store).unwrap();
    assert_eq!(get_status(&pc.places).state, State::Paused);
    clear_crashes(&pc.places).unwrap();
    assert_eq!(get_status(&pc.places).state, State::Installed);

    crashes.save_atomic(&store).unwrap();
    fs::write(&core, b"fixed core").unwrap();
    assert_eq!(get_status(&pc.places).state, State::Installed);
}

fn save_as_supported(exe: &Path, cache: &Path) {
    let mut found = LocatorTable {
        fingerprint: Some(PeImage::open_readonly(exe).unwrap().compute_fingerprint()),
        rvas: CANONICAL_RVA_KEYS.iter().map(|key| ((*key).to_owned(), 1)).collect(),
        ..Default::default()
    };
    found.set_caps(SunriseCaps::all_verified());
    fs::write(cache, serde_json::to_vec(&found).unwrap()).unwrap();
}

#[test]
fn the_old_discord_stays_only_if_the_user_wants_it_and_while_the_new_one_lacks_features() {
    let pc = FakePc::new();
    pc.install();
    let dir = &pc.places.discord_dir;
    let old = dir.join(r"phoenix-2.0.101989\Discord.exe");
    let new = dir.join(r"phoenix-2.0.102170\Discord.exe");
    let used = locator_cache_path(&pc.places.sunrise_dir);
    let next = pc.places.sunrise_dir.join(NEXT_CACHE_FILE);
    save_as_supported(&old, &used);
    assert_eq!(get_status(&pc.places).offer, None);

    fs::create_dir_all(new.parent().unwrap()).unwrap();
    let mut changed = fs::read(&old).unwrap();
    changed.push(0);
    fs::write(&new, &changed).unwrap();
    let skipped = dir.join(r"phoenix-2.0.102000\Discord.exe");
    fs::create_dir_all(skipped.parent().unwrap()).unwrap();
    changed.push(0);
    fs::write(&skipped, changed).unwrap();
    fs::write(dir.join(r"install-state\phoenix.toml"), "next = \"2.0.102170\"\n").unwrap();
    let asks = open_discord(&LaunchOptions::default(), &pc.places);
    assert!(matches!(asks, Err(LauncherError::AsksForVersion)), "{asks:?}");
    let by_name = LaunchOptions { exe: Some(new.clone()), ..Default::default() };
    assert!(matches!(open_discord(&by_name, &pc.places), Err(LauncherError::AsksForVersion)));
    assert!(find_running(dir).is_empty());
    let offer = get_status(&pc.places).offer.expect("an offer");
    assert_eq!((offer.old.as_str(), offer.new.as_str()), ("2.0.101989", "2.0.102170"));
    assert!(offer.lost.contains(&"Themes"));

    let opens = || pick_to_open(&pc.places, resolve_phoenix_in_dir(dir).unwrap()).unwrap().version;
    keep_old_discord(&pc.places).unwrap();
    assert_eq!(opens(), "2.0.101989");
    let status = get_status(&pc.places);
    assert!(status.keeps_old_discord && status.offer.is_none());
    assert_eq!(status.discord_version.as_deref(), Some("2.0.101989"));

    save_as_supported(&new, &next);
    assert!(!get_status(&pc.places).keeps_old_discord);
    assert_eq!(opens(), "2.0.102170");
    assert!(!next.exists() && !pc.places.sunrise_dir.join(CHOICE_FILE).exists());

    save_as_supported(&old, &used);
    assert!(open_discord(&LaunchOptions::default(), &pc.places).is_err());
    use_new_discord(&pc.places).unwrap();
    assert_eq!(get_status(&pc.places).offer, None);
    assert_eq!(opens(), "2.0.102170");

    save_as_supported(&old, &used);
    keep_old_discord(&pc.places).unwrap();
    fs::remove_dir_all(old.parent().unwrap()).unwrap();
    assert_eq!(opens(), "2.0.102170");
}

#[test]
fn late_crash_is_remembered() {
    let root = tempfile::tempdir().unwrap();
    let path = boot_state_path(root.path());
    assert!(find_late_crash(&path).is_none());
    let mut state = BootState::new(1, 0);
    state.set_active_hook(5, "settings_sidebar");
    fs::write(&path, state.to_bytes()).unwrap();
    assert!(find_late_crash(&path).is_none());
    state.record_fault(0xC000_0005, 1, 1);
    fs::write(&path, state.to_bytes()).unwrap();
    assert_eq!(find_late_crash(&path).as_deref(), Some("settings_sidebar"));
}

#[test]
fn discord_still_opens_when_sunrise_cannot() {
    let pc = FakePc::new();
    pc.install();
    fs::remove_dir_all(pc.places.discord_dir.join("phoenix-2.0.101989")).unwrap();
    let options = LaunchOptions {
        args: ["-n", "30", "127.0.0.1"].map(str::to_owned).to_vec(),
        ..Default::default()
    };
    let opened = open_discord(&options, &pc.places).unwrap();
    let Opened::WithoutSunrise { pid } = opened else {
        panic!("expected plain Discord, got {opened:?}");
    };
    let running = find_running(&pc.places.discord_dir);
    assert_eq!(running.len(), 1);
    assert_eq!((running[0].pid, running[0].has_sunrise), (pid, false));
    close_discord(&pc.places.discord_dir).unwrap();
    assert!(find_running(&pc.places.discord_dir).is_empty());
}

#[test]
fn launcher_args_become_discord_args() {
    let clean = |args: &[&str]| {
        phoenix_args(&args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>())
    };
    assert_eq!(
        clean(&["--processStart", "Discord.exe", "--process-start-args", "--start-inactive --x \"a b\""]),
        ["--start-inactive", "--x", "a b"]
    );
    assert_eq!(
        clean(&["--distribution=phoenix", "--url", "--", "discord://a", "--processStart"]),
        ["--url", "--", "discord://a", "--processStart"]
    );

    let root = tempfile::tempdir().unwrap();
    assert!(uses_phoenix(root.path(), &[]));
    assert!(!uses_phoenix(root.path(), &["--distribution=stable".to_owned()]));

    let (exe, args) = split_command(r#""C:\a b\Discord.exe" --url -- "%1""#).unwrap();
    assert_eq!((exe, args), (PathBuf::from(r"C:\a b\Discord.exe"), r#"--url -- "%1""#));
    let (exe, args) = split_command(r"C:\a\Discord.exe --x").unwrap();
    assert_eq!((exe, args), (PathBuf::from(r"C:\a\Discord.exe"), "--x"));
}

#[test]
fn uninstall_keeps_uninstaller_when_core_is_locked() {
    let pc = FakePc::new();
    pc.install();
    fs::write(pc.places.sunrise_dir.join("boot-state.mmap"), b"state").unwrap();
    fs::create_dir_all(pc.places.sunrise_dir.join("logs")).unwrap();
    fs::write(pc.places.sunrise_dir.join(r"logs\sunrise.log"), b"log").unwrap();

    let core = pc.places.sunrise_dir.join("sunrise_core.dll");
    fs::copy(sleeper(), &core).unwrap();
    let mut running = Command::new(&core).args(["-n", "30", "127.0.0.1"]).spawn().unwrap();

    let err = uninstall(&pc.places, false);
    assert!(err.is_err());
    assert!(!pc.places.sunrise_dir.join("boot-state.mmap").exists());
    assert!(!pc.places.sunrise_dir.join("logs").exists());
    assert_eq!(pc.link("Start Menu/Discord.lnk").target, pc.places.discord_exe());
    assert!(pc.places.app_exe().is_file());
    assert!(pc.places.sunrise_dir.join("install.json").is_file());
    assert!(pc.path("Start Menu/Discord Sunrise.lnk").is_file());
    assert!(read_text(&pc.places.uninstall_key(), "DisplayName").is_some());

    running.kill().unwrap();
    running.wait().unwrap();

    uninstall(&pc.places, false).unwrap();
    assert!(!core.exists());
    assert!(!pc.places.app_exe().exists());
    assert!(!pc.places.sunrise_dir.join("install.json").exists());
    assert!(!pc.path("Start Menu/Discord Sunrise.lnk").exists());
    assert!(read_text(&pc.places.uninstall_key(), "DisplayName").is_none());
}

#[test]
fn read_shortcut_returns_empty_for_unset_fields() {
    let root = tempfile::tempdir().unwrap();
    let empty_link = root.path().join("EmptyFields.lnk");
    save_shortcut(
        &empty_link,
        &Shortcut {
            target: sleeper(),
            args: String::new(),
            icon: String::new(),
            icon_index: 0,
        },
    )
    .unwrap();
    let read = read_shortcut(&empty_link).unwrap();
    assert!(read.target.as_os_str().eq_ignore_ascii_case(sleeper()));
    assert!(read.args.is_empty());
    assert!(read.icon.is_empty());
    assert_eq!(read.icon_index, 0);

    let args_only_link = root.path().join("ArgsOnly.lnk");
    save_shortcut(
        &args_only_link,
        &Shortcut {
            target: sleeper(),
            args: "--start-minimized".to_owned(),
            icon: String::new(),
            icon_index: 0,
        },
    )
    .unwrap();
    let read = read_shortcut(&args_only_link).unwrap();
    assert!(read.target.as_os_str().eq_ignore_ascii_case(sleeper()));
    assert_eq!(read.args, "--start-minimized");
    assert!(read.icon.is_empty());
}

fn lock(path: &Path) -> fs::File {
    fs::OpenOptions::new().read(true).share_mode(1).open(path).unwrap()
}

#[test]
fn uninstall_keeps_the_app_while_a_shortcut_still_opens_it() {
    let pc = FakePc::new();
    pc.install();
    let locked = lock(&pc.path("Start Menu/Discord.lnk"));
    assert!(uninstall(&pc.places, false).is_err());
    drop(locked);
    assert_eq!(pc.link("Start Menu/Discord.lnk").target, pc.places.app_exe());
    assert!(pc.places.app_exe().is_file());
    assert!(read_text(&pc.places.uninstall_key(), "DisplayName").is_some());

    uninstall(&pc.places, false).unwrap();
    assert_eq!(pc.link("Start Menu/Discord.lnk").target, pc.places.discord_exe());
    assert!(!pc.places.app_exe().exists());
}

#[test]
fn failed_install_is_undone_and_leaves_discord_open() {
    let pc = FakePc::new();
    let mut discord = Command::new(pc.places.discord_exe()).args(["-n", "30", "127.0.0.1"]).spawn().unwrap();
    let locked = lock(&pc.path("Start Menu/Discord.lnk"));
    assert!(install(&pc.places, &pc.app, b"core", "0.1.0").is_err());
    drop(locked);
    assert!(discord.try_wait().unwrap().is_none());
    discord.kill().unwrap();
    discord.wait().unwrap();

    assert!(!pc.places.sunrise_dir.exists());
    assert!(!pc.path("Start Menu/Discord Sunrise.lnk").exists());
    assert!(read_text(&pc.places.uninstall_key(), "DisplayName").is_none());
    assert_eq!(pc.link("Start Menu/Discord Inc/Discord.lnk").target, pc.places.discord_exe());
    assert_eq!(read_text(&pc.places.startup_key(), "Discord").unwrap(), pc.startup_command());
    assert_eq!(read_text(&pc.places.url_key(), "").unwrap(), pc.url_command());
}

#[test]
fn find_and_close_discord_with_trailing_backslash_dir() {
    let pc = FakePc::new();
    let mut discord = Command::new(pc.places.discord_exe())
        .args(["-n", "30", "127.0.0.1"])
        .spawn()
        .unwrap();
    let pid = discord.id();
    let trailing_dir = PathBuf::from(format!("{}\\", pc.places.discord_dir.display()));

    let running = find_running(&trailing_dir);
    assert_eq!(running.len(), 1);
    assert_eq!(running[0].pid, pid);

    close_discord(&trailing_dir).unwrap();
    assert!(find_running(&trailing_dir).is_empty());
    let _ = discord.wait();
}
