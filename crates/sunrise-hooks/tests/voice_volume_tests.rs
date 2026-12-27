use sunrise_abi::{
    LocatorTable, RVA_VOLUME_GET_PERSON, RVA_VOLUME_GET_STREAM, RVA_VOLUME_MAX_DRAG,
    RVA_VOLUME_MAX_FILL, RVA_VOLUME_MAX_KEYS, RVA_VOLUME_MAX_MENU, RVA_VOLUME_MAX_PERCENT,
    RVA_VOLUME_SEND, RVA_VOLUME_SEND_GAIN, RVA_VOLUME_SET_PERSON, RVA_VOLUME_SET_STREAM,
    SunriseCaps,
};
use sunrise_hooks::{
    InlineDetour, PeImage, SharedNumber, make_cfg_call_thunk, resolve_binary_with_report,
};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{DONT_RESOLVE_DLL_REFERENCES, LoadLibraryExW};
use windows::core::HSTRING;

struct LoadedModuleGuard(HMODULE);

impl Drop for LoadedModuleGuard {
    fn drop(&mut self) {
        let _ = unsafe { FreeLibrary(self.0) };
    }
}

const HOOKED: [&str; 6] = [
    RVA_VOLUME_GET_PERSON,
    RVA_VOLUME_GET_STREAM,
    RVA_VOLUME_SET_PERSON,
    RVA_VOLUME_SET_STREAM,
    RVA_VOLUME_SEND,
    RVA_VOLUME_SEND_GAIN,
];

extern "C" fn detour() {}

#[test]
#[ignore = "requires local Discord phoenix-2.0.101989 binary"]
fn discords_own_code_takes_the_hooks_and_reads_the_new_limit() {
    let local = std::env::var_os("LOCALAPPDATA")
        .expect("LOCALAPPDATA must be set to locate Discord phoenix-2.0.101989 binary");
    let exe = std::path::PathBuf::from(local).join("Discord/phoenix-2.0.101989/Discord.exe");
    assert!(
        exe.exists(),
        "requires local Discord phoenix-2.0.101989 binary at {}",
        exe.display()
    );
    let temp = tempfile::tempdir().expect("temp dir");
    let cache = temp.path().join("locators.json");
    let locators: LocatorTable = resolve_binary_with_report(&exe, Some(&cache), None, None)
        .expect("solve")
        .locators;
    assert!(locators.caps().contains(SunriseCaps::VOICE_VOLUME));

    let name = HSTRING::from(exe.as_os_str());
    let module = LoadedModuleGuard(
        unsafe { LoadLibraryExW(&name, None, DONT_RESOLVE_DLL_REFERENCES) }.expect("map"),
    );
    let base = module.0.0 as usize;
    let place = |key: &str| base + locators.rva(key).expect(key) as usize;

    for key in HOOKED {
        let code = || unsafe { std::slice::from_raw_parts(place(key) as *const u8, 32) }.to_vec();
        let before = code();
        let hook = unsafe { InlineDetour::new(place(key), detour as *const () as usize) }.expect(key);
        hook.install().expect(key);
        assert_ne!(code(), before, "{key}");
        drop(hook);
        assert_eq!(code(), before, "{key}");
    }

    let pe = PeImage::open_readonly(&exe).expect("open");
    let max_percent = locators.rva(RVA_VOLUME_MAX_PERCENT).expect("percent") as u32;
    let percent_of = pe.find_function(max_percent).expect("function").begin_rva as usize;
    let percent_of = make_cfg_call_thunk(base + percent_of).expect("thunk");
    let percent_of: extern "C" fn(f32) -> f32 = unsafe { std::mem::transmute(percent_of) };
    let floats = [
        RVA_VOLUME_MAX_MENU,
        RVA_VOLUME_MAX_DRAG,
        RVA_VOLUME_MAX_KEYS,
        RVA_VOLUME_MAX_FILL,
    ];
    let max = unsafe {
        SharedNumber::install(&floats.map(place), &[place(RVA_VOLUME_MAX_PERCENT)], 200.0)
    }
    .expect("install");
    assert_eq!(percent_of(794.328), 200.0);
    max.set(300.0);
    assert_eq!(percent_of(794.328), 300.0);
    assert!((percent_of(398.107) - 300.0).abs() < 0.001);
    assert!((percent_of(281.838) - 250.0).abs() < 0.001);
    assert!((percent_of(50.0) - 78.07).abs() < 0.01);
    max.set(200.0);
    assert_eq!(percent_of(281.838), 200.0);
}
