use std::ffi::c_void;

use sunrise_abi::{
    LocatorTable, OFF_BUILT_IN_THEME_COUNT, OFF_BUILT_IN_THEME_PALETTE, OFF_BUILT_IN_THEME_SIZE,
    OFF_FONTS_VERSION, OFF_MANA_PALETTE_SIZE, OFF_THEME_SATURATION, RVA_ADD_FONTS,
    RVA_BUILT_IN_THEMES, RVA_MANA_PALETTE_BUILD, RVA_MANA_PALETTE_GET_TOKEN, RVA_RESOLVE_FONT,
    RVA_SET_THEME_SATURATION,
};
use sunrise_hooks::{InlineDetour, make_cfg_call_thunk, resolve_binary_with_report};
use windows::Win32::System::LibraryLoader::{DONT_RESOLVE_DLL_REFERENCES, LoadLibraryExW};
use windows::core::HSTRING;

const COLORS: [&str; 12] = [
    "background-base-lowest",
    "background-base-lower",
    "background-base-low",
    "background-surface-high",
    "text-default",
    "text-muted",
    "text-link",
    "interactive-text-default",
    "control-primary-background-default",
    "border-subtle",
    "status-danger",
    "scrollbar-auto-thumb",
];

type FnGetToken = extern "C" fn(palette: *const c_void, name: *const u8, len: usize) -> *const u32;

extern "C" fn detour() {}

fn installed() -> Vec<std::path::PathBuf> {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else {
        return Vec::new();
    };
    let folders = std::fs::read_dir(std::path::PathBuf::from(local).join("Discord"));
    folders
        .into_iter()
        .flatten()
        .flatten()
        .filter(|folder| folder.file_name().to_string_lossy().starts_with("phoenix-"))
        .map(|folder| folder.path().join("Discord.exe"))
        .filter(|exe| exe.exists())
        .collect()
}

#[test]
fn every_color_has_a_place_of_its_own_in_discords_palette() {
    for exe in installed() {
        let temp = tempfile::tempdir().expect("temp dir");
        let cache = temp.path().join("locators.json");
        let locators: LocatorTable =
            resolve_binary_with_report(&exe, Some(&cache), None, None).expect("solve").locators;
        let offset = |key: &str| locators.offset(key).expect(key);
        assert_eq!((offset(OFF_THEME_SATURATION), offset(OFF_FONTS_VERSION)), (0xa8, 0x10));
        assert_eq!(offset(OFF_BUILT_IN_THEME_COUNT), 4);
        let size = offset(OFF_MANA_PALETTE_SIZE);
        assert!(offset(OFF_BUILT_IN_THEME_PALETTE) + size <= offset(OFF_BUILT_IN_THEME_SIZE));

        let name = HSTRING::from(exe.as_os_str());
        let module = unsafe { LoadLibraryExW(&name, None, DONT_RESOLVE_DLL_REFERENCES) }.expect("map");
        let place = |key: &str| module.0 as usize + locators.rva(key).expect(key) as usize;
        let get_token = make_cfg_call_thunk(place(RVA_MANA_PALETTE_GET_TOKEN)).expect("thunk");
        let get_token: FnGetToken = unsafe { std::mem::transmute(get_token) };

        let palette = vec![0u32; size / size_of::<u32>()];
        let find = |color: &str| {
            let at = get_token(palette.as_ptr().cast(), color.as_ptr(), color.len());
            (!at.is_null()).then(|| at as usize - palette.as_ptr() as usize)
        };
        let mut places = COLORS.map(|color| find(color).expect(color)).to_vec();
        assert!(places.iter().all(|place| place % 4 == 0 && *place < size));
        places.sort_unstable();
        places.dedup();
        assert_eq!(places.len(), COLORS.len());
        assert_eq!(find("not-a-color"), None);

        for key in [RVA_MANA_PALETTE_BUILD, RVA_RESOLVE_FONT] {
            let code = || unsafe { std::slice::from_raw_parts(place(key) as *const u8, 32) }.to_vec();
            let before = code();
            let hook =
                unsafe { InlineDetour::new(place(key), detour as *const () as usize) }.expect(key);
            hook.install().expect(key);
            assert_ne!(code(), before, "{key}");
            drop(hook);
            assert_eq!(code(), before, "{key}");
        }
        for key in [RVA_SET_THEME_SATURATION, RVA_ADD_FONTS, RVA_BUILT_IN_THEMES] {
            assert!(locators.rva(key).is_some_and(|rva| rva > 0), "{key}");
        }
    }
}
