use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

use parking_lot::{Mutex, RwLock};
use sunrise_abi::{
    CompiledStylesheet, FontFaceSpec, GLOBAL_TEXT_SYSTEM_METHODS, LocatorTable, OFF_FONTS_VERSION,
    RVA_ADD_FONTS, RVA_TRACKING_ALLOC,
};
use windows::Win32::Foundation::{BOOL, FALSE, LPARAM};
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory,
};
use windows::Win32::Graphics::Gdi::{
    DEFAULT_CHARSET, EnumFontFamiliesExW, GetDC, LOGFONTW, ReleaseDC, TEXTMETRICW,
};
use windows::core::HSTRING;

use crate::ffi_guard::read_phoenix_shared_string;
use crate::redraw::{is_plausible_ptr, read_at};
use crate::settings_shell::make_shared_string_24_static;

const TEXT_SYSTEM_WORDS: usize = 0x24;
const ARC_HEADER: usize = 0x10;
const IS_BORROWED: usize = usize::MAX;
const MAX_FONT_BYTES: usize = 64 * 1024 * 1024;
const GENERIC: &[&str] = &[
    "sans-serif", "serif", "monospace", "system-ui", "ui-sans-serif", "ui-monospace", "cursive",
    "fantasy", "inherit", "initial", "unset", "none", "",
];

const INTERFACE_FONT: &str = "gg sans";
const CODE_FONT: &str = "gg sans mono";
const HEADING_FONTS: [&str; 2] = ["ABC Ginto Nord", "ABC Ginto Discord Nord"];

type SharedString = [u8; 24];

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Font {
    family: SharedString,
    rest: [u64; 3],
}

pub type FnResolveFont = unsafe extern "C" fn(text_system: *const usize, font: *const Font) -> usize;
type FnAddFonts = unsafe extern "C" fn(platform: usize, fonts: *mut [usize; 3]) -> usize;
type FnAlloc = unsafe extern "C" fn(size: usize, align: usize) -> *mut u8;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThemeFonts {
    pub interface: Vec<String>,
    pub code: Vec<String>,
    pub headings: Vec<String>,
    pub files: Vec<FontFaceSpec>,
}

#[derive(Clone, Copy)]
struct Bindings {
    methods: usize,
    version: usize,
    add_fonts: FnAddFonts,
    alloc: FnAlloc,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);
static ORIG_RESOLVE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static TEXT_SYSTEM: AtomicUsize = AtomicUsize::new(0);
static WANTED: Mutex<(ThemeFonts, bool)> = Mutex::new((
    ThemeFonts { interface: Vec::new(), code: Vec::new(), headings: Vec::new(), files: Vec::new() },
    false,
));
static IS_ON: AtomicBool = AtomicBool::new(false);
static FAMILIES: RwLock<[Option<SharedString>; 3]> = RwLock::new([None; 3]);
static FILES: Mutex<Vec<&'static [u8]>> = Mutex::new(Vec::new());

impl ThemeFonts {
    pub fn of(sheet: &CompiledStylesheet) -> Self {
        let named = |names: &[&str]| {
            names.iter().find_map(|name| {
                let is_it = |key: &&String| {
                    key.trim_start_matches("--").replace(['.', '_'], "-").eq_ignore_ascii_case(name)
                };
                let key = sheet.tokens.keys().find(is_it)?;
                Some(families(&sheet.tokens[key])).filter(|found| !found.is_empty())
            })
        };
        let of_root = || sheet.root_font.as_deref().map(families);
        Self {
            interface: named(&["font-primary", "font-display"]).or_else(of_root).unwrap_or_default(),
            code: named(&["font-code"]).unwrap_or_default(),
            headings: named(&["font-headline"]).unwrap_or_default(),
            files: sheet.fonts.clone(),
        }
    }

    fn roles(&self) -> [&[String]; 3] {
        [&self.interface, &self.code, &self.headings]
    }

    fn file_name(&self, family: &str) -> Option<&str> {
        let file = self.files.iter().find(|file| file.family.eq_ignore_ascii_case(family))?;
        Some(&file.own_name)
    }

    pub fn missing(&self) -> Vec<&str> {
        let is_there = |name: &String| self.file_name(name).is_some() || has_windows_font(name);
        self.roles()
            .into_iter()
            .filter(|wanted| !wanted.iter().any(is_there))
            .filter_map(|wanted| wanted.first().map(String::as_str))
            .collect()
    }

    fn usable_name<'a>(&'a self, family: &'a str) -> Option<&'a str> {
        self.file_name(family).or_else(|| is_installed(family).then_some(family))
    }
}

pub fn families(list: &str) -> Vec<String> {
    list.split(',')
        .map(|name| name.trim().trim_matches(['"', '\'']).trim())
        .take_while(|name| !GENERIC.iter().any(|generic| name.eq_ignore_ascii_case(generic)))
        .filter(|name| !name.contains("var("))
        .map(str::to_owned)
        .collect()
}

fn is_installed(family: &str) -> bool {
    let find = || -> windows::core::Result<bool> {
        let (mut fonts, mut at, mut is_there) = (None, 0, FALSE);
        unsafe {
            let factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            factory.GetSystemFontCollection(&mut fonts, FALSE)?;
            if let Some(fonts) = fonts {
                fonts.FindFamilyName(&HSTRING::from(family), &mut at, &mut is_there)?;
            }
        }
        Ok(is_there != BOOL(0))
    };
    find().unwrap_or(false)
}

fn has_windows_font(family: &str) -> bool {
    unsafe extern "system" fn found(
        _: *const LOGFONTW,
        _: *const TEXTMETRICW,
        _: u32,
        is_there: LPARAM,
    ) -> i32 {
        sunrise_abi::ffi_guard!(
            "found",
            {
                unsafe { *(is_there.0 as *mut bool) = true };
                0
            },
            fallback => 0
        )
    }
    let mut wanted = LOGFONTW { lfCharSet: DEFAULT_CHARSET, ..Default::default() };
    let last = wanted.lfFaceName.len() - 1;
    for (place, letter) in wanted.lfFaceName[..last].iter_mut().zip(family.encode_utf16()) {
        *place = letter;
    }
    let mut is_there = false;
    unsafe {
        let screen = GetDC(None);
        let is_there = LPARAM(std::ptr::from_mut(&mut is_there) as isize);
        EnumFontFamiliesExW(screen, &wanted, Some(found), is_there, 0);
        ReleaseDC(None, screen);
    }
    is_there
}

fn role_of(family: &str) -> Option<usize> {
    match family {
        INTERFACE_FONT => Some(0),
        CODE_FONT => Some(1),
        _ => HEADING_FONTS.contains(&family).then_some(2),
    }
}

pub fn install_fonts_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) {
    let function = |key: &str| {
        let rva = locators.rva(key).filter(|rva| *rva > 0)?;
        wrap(module_base.checked_add(rva as usize)?)
    };
    let find = || unsafe {
        Some(Bindings {
            methods: module_base.checked_add(locators.global(GLOBAL_TEXT_SYSTEM_METHODS)? as usize)?,
            version: locators.offset(OFF_FONTS_VERSION).filter(|at| *at < TEXT_SYSTEM_WORDS * 8)?,
            add_fonts: std::mem::transmute::<usize, FnAddFonts>(function(RVA_ADD_FONTS)?),
            alloc: std::mem::transmute::<usize, FnAlloc>(function(RVA_TRACKING_ALLOC)?),
        })
    };
    *BINDINGS.lock() = find();
}

pub fn are_fonts_found() -> bool {
    BINDINGS.lock().is_some()
}

pub fn resolve_font_hook_target() -> *const c_void {
    sunrise_resolve_font_detour as *const c_void
}

pub fn install_resolve_font_orig_ptr(orig: *mut c_void) {
    ORIG_RESOLVE.store(orig, Ordering::Release);
}

pub fn set_theme_fonts(fonts: ThemeFonts) -> bool {
    let mut wanted = WANTED.lock();
    if wanted.0 == fonts {
        return false;
    }
    *wanted = (fonts, true);
    true
}

pub(crate) fn use_theme_fonts() {
    let mut wanted = WANTED.lock();
    let text_system = TEXT_SYSTEM.load(Ordering::Acquire);
    let Some(bindings) = (*BINDINGS.lock()).filter(|_| wanted.1 && text_system != 0) else {
        return;
    };
    wanted.1 = false;
    let fonts = &wanted.0;
    let used: Vec<&str> = fonts
        .roles()
        .into_iter()
        .filter_map(|names| names.iter().find(|name| fonts.usable_name(name).is_some()))
        .map(String::as_str)
        .collect();
    let files = fonts.files.iter().filter(|file| {
        used.iter().any(|name| file.family.eq_ignore_ascii_case(name))
    });
    unsafe { bindings.add_files(text_system, files) };
    let families = fonts.roles().map(|names| {
        let name = names.iter().find_map(|name| fonts.usable_name(name))?;
        Some(make_shared_string_24_static(name))
    });
    let was_on = IS_ON.swap(families.iter().any(Option::is_some), Ordering::AcqRel);
    *FAMILIES.write() = families;
    if was_on || IS_ON.load(Ordering::Acquire) {
        unsafe { bindings.forget_known_fonts(text_system) };
    }
}

impl Bindings {
    unsafe fn platform_of(&self, text_system: usize) -> Option<usize> {
        let words = text_system as *const usize;
        let words = unsafe { std::slice::from_raw_parts(words, TEXT_SYSTEM_WORDS) };
        let at = words.iter().position(|&word| word == self.methods)?.checked_sub(1)?;
        is_plausible_ptr(words[at]).then(|| words[at] + ARC_HEADER)
    }

    unsafe fn add_file(&self, platform: usize, bytes: &'static [u8]) -> bool {
        let item = unsafe { (self.alloc)(size_of::<[usize; 3]>(), align_of::<usize>()) };
        if item.is_null() {
            return false;
        }
        let item = item.cast::<[usize; 3]>();
        unsafe { item.write([IS_BORROWED, bytes.as_ptr() as usize, bytes.len()]) };
        let mut list = [1, item as usize, 1];
        unsafe { (self.add_fonts)(platform, &mut list) == 0 }
    }

    unsafe fn add_files<'a>(
        &self,
        text_system: usize,
        files: impl Iterator<Item = &'a FontFaceSpec>,
    ) {
        let Some(platform) = (unsafe { self.platform_of(text_system) }) else {
            return;
        };
        let mut known = FILES.lock();
        for file in files {
            if known.iter().any(|known| **known == *file.ttf_bytes) {
                continue;
            }
            let size: usize = known.iter().map(|known| known.len()).sum();
            if size + file.ttf_bytes.len() > MAX_FONT_BYTES {
                tracing::warn!(family = %file.family, "too many fonts since Discord started");
                continue;
            }
            let bytes: &'static [u8] = Box::leak(file.ttf_bytes.to_vec().into_boxed_slice());
            if !unsafe { self.add_file(platform, bytes) } {
                tracing::warn!(family = %file.family, "Discord did not take this font");
            }
            known.push(bytes);
        }
    }

    unsafe fn forget_known_fonts(&self, text_system: usize) {
        let counter: usize = unsafe { read_at(text_system, self.version) };
        if is_plausible_ptr(counter) {
            let version = unsafe { &*((counter + ARC_HEADER) as *const AtomicUsize) };
            version.fetch_add(1, Ordering::AcqRel);
        }
    }
}

unsafe fn chosen_font(font: *const Font) -> Option<Font> {
    if !is_plausible_ptr(font as usize) {
        return None;
    }
    let role = role_of(unsafe { read_phoenix_shared_string(font.cast()) }?)?;
    let family = FAMILIES.read()[role]?;
    Some(Font { family, ..unsafe { font.read() } })
}

pub unsafe extern "C" fn sunrise_resolve_font_detour(
    text_system: *const usize,
    font: *const Font,
) -> usize {
    let orig = ORIG_RESOLVE.load(Ordering::Acquire);
    if orig.is_null() {
        return 0;
    }
    let orig: FnResolveFont = unsafe { std::mem::transmute(orig) };
    TEXT_SYSTEM.store(text_system as usize, Ordering::Release);
    if !IS_ON.load(Ordering::Relaxed) {
        return unsafe { orig(text_system, font) };
    }
    let chosen = sunrise_abi::ffi_guard!(
        "sunrise_resolve_font_detour",
        unsafe { chosen_font(font) },
        fallback => None
    );
    unsafe { orig(text_system, chosen.as_ref().map_or(font, std::ptr::from_ref)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_list_ends_where_discords_own_font_is_as_good() {
        let list = r#""Inter", 'Segoe UI' , Roboto, sans-serif, "Arial""#;
        assert_eq!(families(list), ["Inter", "Segoe UI", "Roboto"]);
        assert!(families("inherit").is_empty());
        assert!(families("var(--missing), monospace").is_empty());
    }

    #[test]
    fn fonts_come_from_variables_or_the_page() {
        let fonts = |css: &str| ThemeFonts::of(&sunrise_css::compile_stylesheet(css));
        let named = fonts(
            r#":root { --font-primary: "Inter"; --font-code: "Fira Code"; font-family: "Arial"; }"#,
        );
        assert_eq!((&named.interface[..], &named.code[..]), (&["Inter".to_owned()][..], &["Fira Code".to_owned()][..]));
        assert_eq!(fonts(r#"body { font-family: "Arial", sans-serif; }"#).interface, ["Arial"]);
        assert_eq!(fonts(".chat { font-family: Arial; }"), ThemeFonts::default());
    }

    #[test]
    fn a_font_that_is_not_there_is_named() {
        let theme = ThemeFonts {
            interface: vec!["Surely Not Installed".to_owned()],
            code: vec!["Own".to_owned()],
            files: vec![FontFaceSpec {
                family: "own".to_owned(),
                own_name: "Own Face".to_owned(),
                ttf_bytes: [].into(),
                weight: 400,
                italic: false,
            }],
            ..ThemeFonts::default()
        };
        assert_eq!(theme.missing(), ["Surely Not Installed"]);
        assert_eq!(theme.usable_name("Own"), Some("Own Face"));
    }

    #[test]
    fn only_discords_own_fonts_are_replaced() {
        for (family, role) in [("gg sans", Some(0)), ("gg sans mono", Some(1)), ("Noto Sans", None)] {
            assert_eq!(role_of(family), role);
        }
        let font = Font { family: make_shared_string_24_static("gg sans"), rest: [1, 2, 3] };
        let own = make_shared_string_24_static("Own Face");
        *FAMILIES.write() = [Some(own), None, None];
        let chosen = unsafe { chosen_font(&font) }.expect("the interface font is replaced");
        assert_eq!((chosen.family, chosen.rest), (own, [1, 2, 3]));
        *FAMILIES.write() = [None; 3];
        assert!(unsafe { chosen_font(&font) }.is_none());
    }
}
