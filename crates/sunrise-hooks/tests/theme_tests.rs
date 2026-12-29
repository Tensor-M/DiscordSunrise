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
const DARK_AND_LIGHT_CHAT: [u32; 2] = [0x1a1a_1eff, 0xfbfb_fbff];

type FnGetToken = extern "C" fn(palette: *const c_void, name: *const u8, len: usize) -> *const u32;
type FnBuiltIn = extern "C" fn(which: u8) -> *const u8;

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
fn every_color_has_a_place_in_discords_own_themes() {
    for exe in installed() {
        let temp = tempfile::tempdir().expect("temp dir");
        let cache = temp.path().join("locators.json");
        let locators: LocatorTable =
            resolve_binary_with_report(&exe, Some(&cache), None, None).expect("solve").locators;
        let offset = |key: &str| locators.offset(key).expect(key);
        assert_eq!((offset(OFF_THEME_SATURATION), offset(OFF_FONTS_VERSION)), (0xa8, 0x10));

        let name = HSTRING::from(exe.as_os_str());
        let module = unsafe { LoadLibraryExW(&name, None, DONT_RESOLVE_DLL_REFERENCES) }.expect("map");
        let place = |key: &str| module.0 as usize + locators.rva(key).expect(key) as usize;
        let callable = |key: &str| make_cfg_call_thunk(place(key)).expect(key);
        let get_token: FnGetToken = unsafe { std::mem::transmute(callable(RVA_MANA_PALETTE_GET_TOKEN)) };
        let built_in: FnBuiltIn = unsafe { std::mem::transmute(callable(RVA_BUILT_IN_THEMES)) };

        assert_eq!(offset(OFF_BUILT_IN_THEME_COUNT), 4);
        let themes: Vec<usize> = (0..4).map(|which| built_in(which) as usize).collect();
        let mut places = themes.clone();
        places.sort_unstable();
        assert!(places.windows(2).all(|two| two[1] - two[0] == offset(OFF_BUILT_IN_THEME_SIZE)));

        let colors_of = |theme: usize| {
            let palette = theme + offset(OFF_BUILT_IN_THEME_PALETTE);
            COLORS.map(|color| {
                let at = get_token(palette as *const c_void, color.as_ptr(), color.len());
                assert!(!at.is_null(), "{color}");
                let place = at as usize - palette;
                assert!(place % 4 == 0 && place < offset(OFF_MANA_PALETTE_SIZE), "{color}");
                (place, unsafe { at.read_unaligned() })
            })
        };
        let all: Vec<_> = themes.iter().map(|&theme| colors_of(theme)).collect();
        for colors in &all {
            assert_eq!(colors.map(|(place, _)| place), all[0].map(|(place, _)| place));
        }
        for chat in DARK_AND_LIGHT_CHAT {
            assert!(all.iter().any(|colors| colors[1].1 == chat), "{chat:08x}");
        }
        let unknown = "not-a-color";
        assert!(get_token(themes[0] as *const c_void, unknown.as_ptr(), unknown.len()).is_null());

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
        for key in [RVA_SET_THEME_SATURATION, RVA_ADD_FONTS] {
            assert!(locators.rva(key).is_some_and(|rva| rva > 0), "{key}");
        }
    }
}
