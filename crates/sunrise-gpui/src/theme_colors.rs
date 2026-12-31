use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::hash::Hasher;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::time::Duration;

use parking_lot::Mutex;
use rustc_hash::FxHasher;
use sunrise_abi::{
    CompiledStylesheet, LocatorTable, OFF_BUILT_IN_THEME_COUNT, OFF_BUILT_IN_THEME_PALETTE,
    OFF_BUILT_IN_THEME_SIZE, OFF_MANA_PALETTE_SIZE, OFF_THEME_SATURATION, RVA_BUILT_IN_THEMES,
    RVA_MANA_CX_THEME, RVA_MANA_PALETTE_GET_TOKEN, RVA_SET_THEME_SATURATION, RVA_TRACKING_ALLOC,
    RVA_TRACKING_DEALLOC,
};

use crate::redraw::{
    AppUpdateBindings, is_plausible_ptr, read_at, with_app_update,
};
use crate::theme_paint::{Button, DiscordColors, Rgba, contrast};
use crate::theme_tokens::{FnManaCxTheme, FnManaPaletteGetToken};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const COLOR_SIZE: usize = 4;
const ARC_HEADER: usize = 0x10;
const ARC_ALIGN: usize = 8;
const THEME_PALETTE: usize = 0x10;
const IS_STATIC: usize = 0;
const IS_THEME: usize = 1;
const IS_PALETTE: usize = 2;
const IS_NONE: usize = usize::MAX;
const MAX_COPIES: usize = 8;
const RETRY: Duration = Duration::from_millis(20);

const CHAT_BACKGROUND: &str = "background-base-lower";
const BUTTONS: [[&str; 3]; 4] = [
    ["control-primary-background-default", "control-primary-text-default", "control-primary-icon-default"],
    ["control-primary-background-hover", "control-primary-text-hover", "control-primary-icon-hover"],
    ["control-primary-background-active", "control-primary-text-active", "control-primary-icon-active"],
    ["badge-primary-background", "badge-primary-text", "badge-primary-text"],
];
const TEXT_ON: [[&str; 2]; 6] = [
    ["text-default", "background-base-lower"],
    ["text-default", "background-surface-high"],
    ["text-muted", "background-base-lower"],
    ["interactive-text-default", "background-base-lowest"],
    ["channels-default", "background-base-lowest"],
    ["control-primary-text-default", "control-primary-background-default"],
];
const HARD_TO_READ: f32 = 3.0;

type FnPaletteBuild = unsafe extern "C" fn(built: *mut Palettes, theme: *mut u8) -> *mut Palettes;
type FnSetSaturation = unsafe extern "C" fn(app: *mut c_void, saturation: *const f32);
type FnBuiltInTheme = unsafe extern "C" fn(which: u8) -> *const u8;
type FnAlloc = unsafe extern "C" fn(size: usize, align: usize) -> *mut u8;
type FnDealloc = unsafe extern "C" fn(ptr: *mut u8, size: usize, align: usize);

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PaletteRef {
    tag: usize,
    at: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palettes {
    shown: PaletteRef,
    original: PaletteRef,
}

#[derive(Clone)]
struct Bindings {
    palette_size: usize,
    theme_palette: usize,
    theme_size: usize,
    theme_count: usize,
    saturation: usize,
    get_token: FnManaPaletteGetToken,
    cx_theme: FnManaCxTheme,
    built_in: FnBuiltInTheme,
    set_saturation: FnSetSaturation,
    alloc: FnAlloc,
    dealloc: FnDealloc,
    app: AppUpdateBindings,
    lookup_buffer: Arc<[u32]>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThemeColors {
    pub dark: BTreeMap<String, Rgba>,
    pub light: BTreeMap<String, Rgba>,
}

struct PaintedCopy {
    original: Box<[u8]>,
    original_hash: u64,
    arc: usize,
}

#[derive(Default)]
struct Painter {
    colors: Option<Arc<ThemeColors>>,
    set: Option<[Vec<(usize, Rgba)>; 2]>,
    copies: Vec<PaintedCopy>,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);
static DISCORD_COLORS: Mutex<Option<Arc<DiscordColors>>> = Mutex::new(None);
static ORIG_BUILD: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PAINTER: Mutex<Painter> =
    Mutex::new(Painter { colors: None, set: None, copies: Vec::new() });
static IS_PAINTING: AtomicBool = AtomicBool::new(false);
static IS_WAITING: AtomicBool = AtomicBool::new(false);
static IS_POSTED: AtomicBool = AtomicBool::new(false);
static BUILDS: AtomicUsize = AtomicUsize::new(0);

impl ThemeColors {
    pub fn of(sheet: &CompiledStylesheet) -> Self {
        let colors = |tokens: &BTreeMap<String, String>| {
            let no_vars = BTreeMap::new();
            tokens
                .iter()
                .filter_map(|(name, value)| {
                    let name = name.trim_start_matches("--").replace(['_', '.'], "-");
                    Some((name.to_ascii_lowercase(), sunrise_css::parse_rgba(value, &no_vars)?))
                })
                .collect()
        };
        Self {
            dark: colors(&sheet.tokens),
            light: colors(sheet.light_tokens.as_ref().unwrap_or(&sheet.tokens)),
        }
    }

    pub fn own_colors(&self) -> BTreeMap<String, Rgba> {
        unknown_colors(self.dark.keys().map(String::as_str))
            .into_iter()
            .map(|name| (name.replace('-', "_"), self.dark[name]))
            .collect()
    }

    fn is_empty(&self) -> bool {
        self.dark.is_empty() && self.light.is_empty()
    }
}

impl Bindings {
    fn from_locators(
        module_base: usize,
        locators: &LocatorTable,
        wrap: impl Fn(usize) -> Option<usize> + Copy,
    ) -> Option<Self> {
        let function = |key: &str| {
            let rva = locators.rva(key).filter(|rva| *rva > 0)?;
            wrap(module_base.checked_add(rva as usize)?)
        };
        let palette_size = locators.offset(OFF_MANA_PALETTE_SIZE)?;
        let theme_palette = locators.offset(OFF_BUILT_IN_THEME_PALETTE)?;
        let theme_size = locators.offset(OFF_BUILT_IN_THEME_SIZE)?;
        let fits = palette_size % COLOR_SIZE == 0 && theme_palette + palette_size <= theme_size;
        unsafe {
            Some(Self {
                palette_size: fits.then_some(palette_size)?,
                theme_palette,
                theme_size,
                theme_count: locators.offset(OFF_BUILT_IN_THEME_COUNT)?,
                saturation: locators.offset(OFF_THEME_SATURATION)?,
                get_token: std::mem::transmute::<usize, FnManaPaletteGetToken>(function(
                    RVA_MANA_PALETTE_GET_TOKEN,
                )?),
                cx_theme: std::mem::transmute::<usize, FnManaCxTheme>(function(RVA_MANA_CX_THEME)?),
                built_in: std::mem::transmute::<usize, FnBuiltInTheme>(function(
                    RVA_BUILT_IN_THEMES,
                )?),
                set_saturation: std::mem::transmute::<usize, FnSetSaturation>(function(
                    RVA_SET_THEME_SATURATION,
                )?),
                alloc: std::mem::transmute::<usize, FnAlloc>(function(RVA_TRACKING_ALLOC)?),
                dealloc: std::mem::transmute::<usize, FnDealloc>(function(RVA_TRACKING_DEALLOC)?),
                app: AppUpdateBindings::from_locators(module_base, locators, wrap)?,
                lookup_buffer: Arc::from(vec![0u32; palette_size / COLOR_SIZE]),
            })
        }
    }

    fn arc_size(&self) -> usize {
        (ARC_HEADER + self.palette_size).next_multiple_of(ARC_ALIGN)
    }

    fn place_of(&self, name: &str) -> Option<usize> {
        let start = self.lookup_buffer.as_ptr() as usize;
        let found = unsafe {
            (self.get_token)(self.lookup_buffer.as_ptr().cast(), name.as_ptr(), name.len())
        };
        let offset = (found as usize).checked_sub(start)?;
        (offset % COLOR_SIZE == 0 && offset < self.palette_size).then_some(offset / COLOR_SIZE)
    }

    fn colors_of(&self, palette: PaletteRef) -> Option<*const u8> {
        let inside = match palette.tag {
            IS_STATIC => 0,
            IS_THEME => ARC_HEADER + self.theme_palette,
            IS_PALETTE => ARC_HEADER,
            _ => return None,
        };
        is_plausible_ptr(palette.at).then(|| (palette.at + inside) as *const u8)
    }

    unsafe fn read(&self, colors: *const u8) -> Vec<Rgba> {
        let bytes = unsafe { std::slice::from_raw_parts(colors, self.palette_size) };
        colors_from(bytes)
    }

    unsafe fn add_ref(&self, palette: PaletteRef) {
        if matches!(palette.tag, IS_THEME | IS_PALETTE) {
            unsafe { &*(palette.at as *const AtomicUsize) }.fetch_add(1, Ordering::Relaxed);
        }
    }

    unsafe fn release(&self, arc: usize) {
        let count = |at: usize| unsafe { &*((arc + at) as *const AtomicUsize) };
        if count(0).fetch_sub(1, Ordering::AcqRel) == 1
            && count(8).fetch_sub(1, Ordering::AcqRel) == 1
        {
            unsafe { (self.dealloc)(arc as *mut u8, self.arc_size(), ARC_ALIGN) };
        }
    }

    unsafe fn new_palette(&self, colors: &[Rgba]) -> Option<usize> {
        let arc = unsafe { (self.alloc)(self.arc_size(), ARC_ALIGN) };
        if arc.is_null() {
            return None;
        }
        unsafe {
            arc.write_bytes(0, self.arc_size());
            arc.cast::<[usize; 2]>().write([1, 1]);
            for (slot, color) in colors.iter().enumerate() {
                let place = arc.add(ARC_HEADER + slot * COLOR_SIZE).cast::<u32>();
                place.write(u32::from_be_bytes(*color));
            }
        }
        Some(arc as usize)
    }

    unsafe fn discord_colors(&self) -> Option<DiscordColors> {
        let chat_background = self.place_of(CHAT_BACKGROUND)?;
        let first = unsafe { (self.built_in)(0) };
        let themes = (is_plausible_ptr(first as usize)).then(|| {
            (0..self.theme_count)
                .map(|which| unsafe { self.read(first.add(which * self.theme_size + self.theme_palette)) })
                .collect()
        });
        let buttons = BUTTONS.iter().filter_map(|[background, text, icon]| {
            Some(Button {
                background: self.place_of(background)?,
                on_top: [self.place_of(text)?, self.place_of(icon)?],
            })
        });
        Some(DiscordColors::new(
            themes.unwrap_or_default(),
            chat_background,
            buttons.collect(),
        ))
    }

    fn places_for(&self, colors: &BTreeMap<String, Rgba>) -> Vec<(usize, Rgba)> {
        let mut set: Vec<(usize, Rgba)> = Vec::new();
        let mut positions: Vec<Option<usize>> = vec![None; self.palette_size / COLOR_SIZE];
        let mut add = |name: &str, color: Rgba| {
            let Some(place) = self.place_of(name) else {
                return;
            };
            if let Some(index) = positions[place] {
                set[index].1 = color;
            } else {
                positions[place] = Some(set.len());
                set.push((place, color));
            }
        };
        for (name, &color) in colors {
            for discord_name in sunrise_css::discord_colors_for(name) {
                add(discord_name, color);
            }
        }
        for (name, &color) in colors {
            add(name, color);
        }
        set
    }
}

fn colors_from(bytes: &[u8]) -> Vec<Rgba> {
    bytes
        .chunks_exact(COLOR_SIZE)
        .map(|word| [word[3], word[2], word[1], word[0]])
        .collect()
}

pub fn install_theme_colors_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize> + Copy,
) {
    *BINDINGS.lock() = Bindings::from_locators(module_base, locators, wrap);
    *DISCORD_COLORS.lock() = None;
}

pub fn can_change_colors() -> bool {
    BINDINGS.lock().is_some() && !ORIG_BUILD.load(Ordering::Acquire).is_null()
}

pub fn are_theme_colors_found() -> bool {
    BINDINGS.lock().is_some()
}

pub fn is_theme_waiting() -> bool {
    IS_WAITING.load(Ordering::Acquire)
}

pub fn palette_builds() -> usize {
    BUILDS.load(Ordering::Relaxed)
}

pub fn palette_build_hook_target() -> *const c_void {
    sunrise_palette_build_detour as *const c_void
}

pub fn install_palette_build_orig_ptr(orig: *mut c_void) {
    ORIG_BUILD.store(orig, Ordering::Release);
}

pub fn set_theme_colors(colors: ThemeColors) -> bool {
    let colors = Some(colors).filter(|colors| !colors.is_empty());
    let Some(bindings) = BINDINGS.lock().clone() else {
        return false;
    };
    let mut painter = PAINTER.lock();
    if painter.colors.as_deref() == colors.as_ref() {
        return false;
    }
    painter.forget_copies(&bindings);
    painter.set = None;
    IS_PAINTING.store(colors.is_some(), Ordering::Release);
    painter.colors = colors.map(Arc::new);
    true
}

pub fn show_theme_soon() {
    IS_WAITING.store(true, Ordering::Release);
    show_soon();
}

pub fn on_frame_end() {
    if IS_WAITING.load(Ordering::Relaxed) {
        show_soon();
    }
}

fn show_soon() {
    let Some(hwnd) = subclassed_hwnd().filter(|_| can_change_colors()) else {
        return;
    };
    if !IS_POSTED.swap(true, Ordering::AcqRel) && !post_ui_thread_task(hwnd, |_| show_or_retry()) {
        IS_POSTED.store(false, Ordering::Release);
    }
}

fn show_or_retry() {
    IS_POSTED.store(false, Ordering::Release);
    if !IS_WAITING.swap(false, Ordering::AcqRel) || show_now() {
        return;
    }
    IS_WAITING.store(true, Ordering::Release);
    if let Some(hwnd) = subclassed_hwnd() {
        if !IS_POSTED.swap(true, Ordering::AcqRel)
            && !post_ui_thread_task_after(hwnd, RETRY, |_| show_or_retry())
        {
            IS_POSTED.store(false, Ordering::Release);
        }
    }
}

fn show_now() -> bool {
    let Some(bindings) = BINDINGS.lock().clone() else {
        return true;
    };
    with_app_update(bindings.app, |_, app| unsafe {
        crate::fonts::use_theme_fonts();
        let theme = (bindings.cx_theme)(app.cast());
        if !is_plausible_ptr(theme as usize) {
            return;
        }
        let saturation: f32 = read_at(theme as usize, bindings.saturation);
        if (0.0..=1.0).contains(&saturation) {
            let almost = if saturation > 0.0 { saturation.next_down() } else { f32::EPSILON };
            for saturation in [almost, saturation] {
                (bindings.set_saturation)(app, &saturation);
            }
        } else {
            tracing::warn!(saturation, "Discord's theme looks different, so its colors stay");
        }
    })
}

fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write(bytes);
    hasher.finish()
}

impl Painter {
    fn forget_copies(&mut self, bindings: &Bindings) {
        for copy in self.copies.drain(..) {
            unsafe { bindings.release(copy.arc) };
        }
    }

    unsafe fn copy_for(&mut self, bindings: &Bindings, colors: *const u8) -> Option<usize> {
        let theme = self.colors.clone()?;
        let original = unsafe { std::slice::from_raw_parts(colors, bindings.palette_size) };
        if let Some(at) = self.copies.iter().position(|copy| copy.arc + ARC_HEADER == colors as usize) {
            let copy = self.copies.remove(at);
            let arc = copy.arc;
            self.copies.push(copy);
            return Some(arc);
        }
        let original_hash = hash_bytes(original);
        if let Some(at) = self
            .copies
            .iter()
            .position(|copy| copy.original_hash == original_hash && *copy.original == *original)
        {
            let copy = self.copies.remove(at);
            let arc = copy.arc;
            self.copies.push(copy);
            return Some(arc);
        }

        let discord = {
            let mut known = DISCORD_COLORS.lock();
            if known.is_none() {
                *known = unsafe { bindings.discord_colors() }.map(Arc::new);
            }
            known.clone()?
        };
        let set = self.set.get_or_insert_with(|| {
            [&theme.light, &theme.dark].map(|colors| bindings.places_for(colors))
        });
        let before = colors_from(original);
        let is_dark = crate::theme_paint::is_dark(before[discord.chat_background]);
        let set = &set[usize::from(is_dark)];
        if set.is_empty() {
            return None;
        }
        let arc = unsafe { bindings.new_palette(&discord.paint(&before, set)) }?;
        if self.copies.len() >= MAX_COPIES {
            let oldest = self.copies.remove(0);
            unsafe { bindings.release(oldest.arc) };
        }
        self.copies.push(PaintedCopy { original: original.into(), original_hash, arc });
        Some(arc)
    }
}

struct GivenPalette {
    theme: *mut Palettes,
    before: Palettes,
}

impl GivenPalette {
    unsafe fn swap(theme: *mut u8, palette: PaletteRef) -> Self {
        let theme = unsafe { theme.add(THEME_PALETTE) }.cast::<Palettes>();
        let before = unsafe { theme.read() };
        let none = PaletteRef { tag: IS_NONE, at: before.original.at };
        unsafe { theme.write(Palettes { shown: palette, original: none }) };
        Self { theme, before }
    }
}

impl Drop for GivenPalette {
    fn drop(&mut self) {
        unsafe { self.theme.write(self.before) };
    }
}

unsafe fn build_painted(
    built: *mut Palettes,
    theme: *mut u8,
    build: impl FnOnce() -> *mut Palettes,
) -> *mut Palettes {
    let bindings = BINDINGS.lock().clone();
    let Some(bindings) = bindings.filter(|_| is_plausible_ptr(theme as usize)) else {
        return build();
    };
    let given = unsafe { theme.add(THEME_PALETTE).cast::<Palettes>().read() };
    let original = if given.original.tag == IS_NONE { given.shown } else { given.original };
    let copy = bindings.colors_of(original).and_then(|colors| {
        let mut painter = PAINTER.lock();
        let arc = unsafe { painter.copy_for(&bindings, colors) }?;
        let copy = PaletteRef { tag: IS_PALETTE, at: arc };
        unsafe { bindings.add_ref(copy) };
        Some(copy)
    });
    let Some(copy) = copy else {
        return build();
    };
    let result = {
        let _given = unsafe { GivenPalette::swap(theme, copy) };
        build()
    };
    unsafe {
        let was_derived = (*built).original == copy;
        if was_derived || (*built).original.tag == IS_NONE {
            bindings.add_ref(original);
            (*built).original = original;
        }
        if was_derived {
            bindings.release(copy.at);
        }
        bindings.release(copy.at);
    }
    result
}

pub unsafe extern "C" fn sunrise_palette_build_detour(
    built: *mut Palettes,
    theme: *mut u8,
) -> *mut Palettes {
    let done = Cell::new(None);
    let build = || {
        let orig = ORIG_BUILD.load(Ordering::Acquire);
        if orig.is_null() {
            return built;
        }
        let orig: FnPaletteBuild = unsafe { std::mem::transmute(orig) };
        let result = unsafe { orig(built, theme) };
        done.set(Some(result));
        result
    };
    if !IS_PAINTING.load(Ordering::Relaxed) {
        return build();
    }
    BUILDS.fetch_add(1, Ordering::Relaxed);
    sunrise_abi::ffi_guard!(
        "sunrise_palette_build_detour",
        unsafe { build_painted(built, theme, build) },
        fallback => done.get().unwrap_or_else(build)
    )
}

pub fn unknown_colors<'a>(names: impl Iterator<Item = &'a str>) -> Vec<&'a str> {
    let Some(bindings) = BINDINGS.lock().clone() else {
        return Vec::new();
    };
    names
        .filter(|name| {
            let name = name.trim_start_matches("--").replace(['_', '.'], "-").to_ascii_lowercase();
            sunrise_css::discord_colors_for(&name).is_empty() && bindings.place_of(&name).is_none()
        })
        .collect()
}

pub fn hard_to_read(sheet: &CompiledStylesheet) -> Vec<(&'static str, &'static str, f32)> {
    let Some(bindings) = BINDINGS.lock().clone() else {
        return Vec::new();
    };
    let set = bindings.places_for(&ThemeColors::of(sheet).dark);
    let mut by_slot: Vec<Option<Rgba>> = vec![None; bindings.palette_size / COLOR_SIZE];
    for (slot, color) in set {
        by_slot[slot] = Some(color);
    }
    let color = |name: &str| {
        let place = bindings.place_of(name)?;
        by_slot.get(place).copied().flatten()
    };
    TEXT_ON
        .iter()
        .filter_map(|&[text, background]| {
            let found = contrast(color(text)?, color(background)?);
            (found < HARD_TO_READ).then_some((text, background, found))
        })
        .collect()
}

#[cfg(any(test, feature = "test-support"))]
pub struct ThemeBenchHarness {
    bindings: Bindings,
    painter: Painter,
}

#[cfg(any(test, feature = "test-support"))]
impl ThemeBenchHarness {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        palette_size: usize,
        theme_palette: usize,
        theme_size: usize,
        theme_count: usize,
        get_token: FnManaPaletteGetToken,
        built_in: unsafe extern "C" fn(u8) -> *const u8,
        alloc: unsafe extern "C" fn(usize, usize) -> *mut u8,
        dealloc: unsafe extern "C" fn(*mut u8, usize, usize),
        cx_theme: FnManaCxTheme,
        set_saturation: unsafe extern "C" fn(*mut c_void, *const f32),
        finish_update: unsafe extern "C" fn(*mut c_void),
        drop_borrow: unsafe extern "C" fn(*const c_void),
    ) -> Self {
        let drop_borrow: unsafe extern "C" fn(*const crate::redraw::AppRefMut) =
            unsafe { std::mem::transmute(drop_borrow) };
        Self {
            bindings: Bindings {
                palette_size,
                theme_palette,
                theme_size,
                theme_count,
                saturation: 0,
                get_token,
                cx_theme,
                built_in,
                set_saturation,
                alloc,
                dealloc,
                app: AppUpdateBindings {
                    pending_updates_off: 0,
                    finish_update,
                    drop_borrow,
                },
                lookup_buffer: Arc::from(vec![0u32; palette_size / COLOR_SIZE]),
            },
            painter: Painter::default(),
        }
    }

    pub fn places_for(&self, colors: &BTreeMap<String, Rgba>) -> Vec<(usize, Rgba)> {
        self.bindings.places_for(colors)
    }

    pub fn discord_colors(&self) -> Option<DiscordColors> {
        unsafe { self.bindings.discord_colors() }
    }

    pub fn set_colors(&mut self, colors: ThemeColors) {
        self.painter.forget_copies(&self.bindings);
        self.painter.set = None;
        *DISCORD_COLORS.lock() = None;
        self.painter.colors = Some(Arc::new(colors));
    }

    pub fn forget_copies(&mut self) {
        self.painter.forget_copies(&self.bindings);
    }

    pub unsafe fn copy_for(&mut self, colors: *const u8) -> Option<usize> {
        unsafe { self.painter.copy_for(&self.bindings, colors) }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for ThemeBenchHarness {
    fn drop(&mut self) {
        self.painter.forget_copies(&self.bindings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::alloc::Layout;
    use std::sync::OnceLock;

    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    static LIVE: AtomicUsize = AtomicUsize::new(0);

    const NAMES: [&str; 8] = [
        "background-base-lower",
        "background-base-lowest",
        "text-default",
        "control-primary-background-default",
        "control-primary-text-default",
        "control-primary-icon-default",
        "border-subtle",
        "panel-bg",
    ];
    const SIZE: usize = NAMES.len() * COLOR_SIZE;
    const HEADER: usize = 0x60;
    const THEME_SIZE: usize = HEADER + SIZE;
    const DARK: [u32; 8] = [
        0x1a1a_1eff, 0x1212_14ff, 0xefef_f1ff, 0x5865_f2ff, 0xffff_ffff, 0xffff_ffff, 0x9797_9f1f,
        0x1a1a_1eff,
    ];
    const LIGHT: [u32; 8] = [
        0xfbfb_fbff, 0xf3f3_f4ff, 0x2e2e_34ff, 0x5865_f2ff, 0xffff_ffff, 0xffff_ffff, 0x9797_9f47,
        0xfbfb_fbff,
    ];

    fn discord_themes() -> usize {
        static THEMES: OnceLock<Vec<u32>> = OnceLock::new();
        let themes = THEMES.get_or_init(|| {
            [LIGHT, DARK].iter().flat_map(|colors| [&[0; HEADER / 4][..], colors].concat()).collect()
        });
        themes.as_ptr() as usize
    }

    unsafe extern "C" fn get_token(palette: *const c_void, name: *const u8, len: usize) -> *const u32 {
        let name = unsafe { std::slice::from_raw_parts(name, len) };
        match NAMES.iter().position(|known| known.as_bytes() == name) {
            Some(at) => unsafe { palette.cast::<u32>().add(at) },
            None => std::ptr::null(),
        }
    }

    unsafe extern "C" fn built_in(which: u8) -> *const u8 {
        (discord_themes() + usize::from(which) * THEME_SIZE) as *const u8
    }

    unsafe extern "C" fn alloc(size: usize, align: usize) -> *mut u8 {
        LIVE.fetch_add(1, Ordering::Relaxed);
        unsafe { std::alloc::alloc(Layout::from_size_align(size, align).unwrap()) }
    }

    unsafe extern "C" fn dealloc(at: *mut u8, size: usize, align: usize) {
        LIVE.fetch_sub(1, Ordering::Relaxed);
        unsafe { std::alloc::dealloc(at, Layout::from_size_align(size, align).unwrap()) }
    }

    unsafe extern "C" fn nothing(_: *mut c_void) {}
    unsafe extern "C" fn no_guard(_: *const crate::redraw::AppRefMut) {}
    unsafe extern "C" fn no_theme(_: *mut u8) -> *mut u8 {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn no_setter(_: *mut c_void, _: *const f32) {}

    fn bindings() -> Bindings {
        Bindings {
            palette_size: SIZE,
            theme_palette: HEADER,
            theme_size: THEME_SIZE,
            theme_count: 2,
            saturation: 0,
            get_token,
            cx_theme: no_theme,
            built_in,
            set_saturation: no_setter,
            alloc,
            dealloc,
            app: AppUpdateBindings {
                pending_updates_off: 0,
                finish_update: nothing,
                drop_borrow: no_guard,
            },
            lookup_buffer: Arc::from(vec![0u32; SIZE / COLOR_SIZE]),
        }
    }

    unsafe extern "C" fn discord_build(built: *mut Palettes, theme: *mut u8) -> *mut Palettes {
        let bindings = bindings();
        let given = unsafe { theme.add(THEME_PALETTE).cast::<Palettes>().read() };
        let base = if given.original.tag == IS_NONE { given.shown } else { given.original };
        let is_gray = unsafe { theme.read() } == 1;
        let none = PaletteRef { tag: IS_NONE, at: 0 };
        let result = unsafe {
            bindings.add_ref(base);
            if is_gray {
                let colors = bindings.read(bindings.colors_of(base).unwrap());
                let gray = colors.iter().map(|&[r, _, _, a]| [r, r, r, a]).collect::<Vec<_>>();
                let at = bindings.new_palette(&gray).unwrap();
                Palettes { shown: PaletteRef { tag: IS_PALETTE, at }, original: base }
            } else {
                Palettes { shown: base, original: none }
            }
        };
        unsafe { built.write(result) };
        built
    }

    struct FakeTheme {
        words: [usize; 8],
    }

    impl FakeTheme {
        fn new(which: usize, is_gray: bool) -> Self {
            let mut theme = Self { words: [0; 8] };
            theme.words[0] = usize::from(is_gray);
            let at = discord_themes() + which * THEME_SIZE + HEADER;
            theme.set(Palettes {
                shown: PaletteRef { tag: IS_STATIC, at },
                original: PaletteRef { tag: IS_NONE, at: 0 },
            });
            theme
        }

        fn at(&mut self) -> *mut Palettes {
            unsafe { self.words.as_mut_ptr().cast::<u8>().add(THEME_PALETTE).cast() }
        }

        fn get(&mut self) -> Palettes {
            unsafe { self.at().read() }
        }

        fn set(&mut self, palettes: Palettes) {
            unsafe { self.at().write(palettes) };
        }

        fn drop_palettes(&mut self) {
            let Palettes { shown, original } = self.get();
            for palette in [shown, original].into_iter().filter(|it| it.tag == IS_PALETTE) {
                unsafe { bindings().release(palette.at) };
            }
        }

        fn update(&mut self) {
            let before = self.get();
            let mut built = before;
            unsafe { sunrise_palette_build_detour(&mut built, self.words.as_mut_ptr().cast()) };
            assert_eq!(self.get(), before);
            self.drop_palettes();
            self.set(built);
        }

        fn colors(&mut self) -> Vec<Rgba> {
            let shown = self.get().shown;
            unsafe { bindings().read(bindings().colors_of(shown).unwrap()) }
        }
    }

    fn start() -> parking_lot::MutexGuard<'static, ()> {
        let guard = ONE_AT_A_TIME.lock();
        *BINDINGS.lock() = Some(bindings());
        *DISCORD_COLORS.lock() = None;
        install_palette_build_orig_ptr(discord_build as *mut c_void);
        set_theme_colors(ThemeColors::default());
        guard
    }

    fn theme_with(css: &str) -> ThemeColors {
        ThemeColors::of(&sunrise_css::compile_stylesheet(css))
    }

    fn hex(colors: [u32; 8]) -> Vec<Rgba> {
        colors.map(u32::to_be_bytes).to_vec()
    }

    #[test]
    fn a_theme_changes_the_colors_and_gives_them_back() {
        let _guard = start();
        for is_gray in [false, true] {
            let mut theme = FakeTheme::new(1, is_gray);
            theme.update();
            let before = theme.colors();
            let original = theme.get();

            set_theme_colors(theme_with(":root { --background-primary: #102030; }"));
            theme.update();
            let red = 0x10;
            let painted = if is_gray { [red, red, red, 0xFF] } else { [red, 0x20, 0x30, 0xFF] };
            assert_eq!(theme.colors()[0], painted);
            assert_eq!(theme.colors()[7], painted);

            set_theme_colors(theme_with(":root { --background-base-lower: #203040; }"));
            theme.update();
            assert_eq!(theme.colors()[0][0], 0x20);

            set_theme_colors(ThemeColors::default());
            theme.update();
            assert_eq!(theme.colors(), before);
            assert_eq!(theme.get().original.tag, original.original.tag);
            if !is_gray {
                assert_eq!(theme.get().shown, original.shown);
            }
            theme.drop_palettes();
        }
        let [light, dark] = [0, 1].map(|which| FakeTheme::new(which, false).colors());
        assert_eq!((light, dark), (hex(LIGHT), hex(DARK)));
    }

    #[test]
    fn switching_themes_many_times_does_not_use_more_memory() {
        let _guard = start();
        let before = LIVE.load(Ordering::Relaxed);
        let mut windows = [FakeTheme::new(1, false), FakeTheme::new(0, false), FakeTheme::new(1, true)];
        for round in 0..2_000u32 {
            let css = format!(":root {{ --background-primary: #{:06x}; }}", 0x10_1010 + round);
            set_theme_colors(theme_with(&css));
            windows.iter_mut().for_each(FakeTheme::update);
            windows.iter_mut().for_each(FakeTheme::update);
            assert!(LIVE.load(Ordering::Relaxed) - before <= windows.len() + MAX_COPIES);
            if round % 2 == 0 {
                set_theme_colors(ThemeColors::default());
                windows.iter_mut().for_each(FakeTheme::update);
            }
        }
        set_theme_colors(ThemeColors::default());
        windows.iter_mut().for_each(FakeTheme::update);
        windows.iter_mut().for_each(FakeTheme::drop_palettes);
        assert_eq!(LIVE.load(Ordering::Relaxed), before);
    }

    #[test]
    fn windows_with_the_same_colors_share_one_copy() {
        let _guard = start();
        set_theme_colors(theme_with(":root { --background-primary: #102030; }"));
        let mut windows = [FakeTheme::new(1, false), FakeTheme::new(1, false)];
        windows.iter_mut().for_each(FakeTheme::update);
        let [one, other] = &mut windows;
        assert_eq!(one.get().shown, other.get().shown);
        set_theme_colors(ThemeColors::default());
        windows.iter_mut().for_each(FakeTheme::update);
    }

    #[test]
    fn dark_and_light_have_their_own_colors() {
        let _guard = start();
        let css = ".theme-dark { --background-primary: #101010; }
                   .theme-light { --background-primary: #fefefe; }";
        set_theme_colors(theme_with(css));
        for (which, wanted) in [(0, 0xFE), (1, 0x10)] {
            let mut theme = FakeTheme::new(which, false);
            theme.update();
            assert_eq!(theme.colors()[0], [wanted, wanted, wanted, 0xFF]);
            theme.drop_palettes();
        }
        set_theme_colors(theme_with(".theme-dark { --background-primary: #101010; }"));
        let mut light = FakeTheme::new(0, false);
        light.update();
        assert_eq!(light.colors(), hex(LIGHT));
        set_theme_colors(ThemeColors::default());
    }

    #[test]
    fn unknown_names_and_unreadable_text_are_found() {
        let _guard = start();
        let names = ["--background-primary", "--panel-bg", "--panel-gb", "--brand-500"];
        assert_eq!(unknown_colors(names.into_iter()), ["--panel-gb"]);
        let sheet = sunrise_css::compile_stylesheet(
            ":root { --background-primary: #202020; --text-normal: #303030; }",
        );
        let found = hard_to_read(&sheet);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].0, found[0].1), ("text-default", "background-base-lower"));
    }

    #[test]
    fn duplicate_alias_overwrites_preserve_insertion_order_and_last_write_wins() {
        let bindings = bindings();
        // Both `--bg-primary` and `--background-primary` map to `background-base-lower` (slot 0),
        // and the raw `--background-base-lower` runs in the second pass to overwrite slot 0 in place.
        let mut colors = BTreeMap::new();
        colors.insert("background-primary".to_owned(), [0x11, 0x22, 0x33, 0xFF]);
        colors.insert("bg-primary".to_owned(), [0x44, 0x55, 0x66, 0xFF]);
        colors.insert("text-normal".to_owned(), [0xAA, 0xBB, 0xCC, 0xFF]);
        colors.insert("background-base-lower".to_owned(), [0x77, 0x88, 0x99, 0xFF]);

        let resolved = bindings.places_for(&colors);
        // Slot 0 was inserted first (from "background-primary"), then slot 2 (from "text-normal").
        // Subsequent alias ("bg-primary") and raw name ("background-base-lower") must update slot 0
        // in place without changing its position.
        assert_eq!(resolved, vec![(0, [0x77, 0x88, 0x99, 0xFF]), (2, [0xAA, 0xBB, 0xCC, 0xFF])]);
    }

    #[test]
    fn hard_to_read_reports_multiple_low_contrast_pairs_and_skips_readable_ones() {
        let _guard = start();
        let sheet = sunrise_css::compile_stylesheet(
            ":root {
                --background-primary: #202020;
                --text-normal: #282828;
                --control-primary-background-default: #eeeeee;
                --control-primary-text-default: #ffffff;
             }",
        );
        let found = hard_to_read(&sheet);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].0, found[0].1), ("text-default", "background-base-lower"));
        assert_eq!(
            (found[1].0, found[1].1),
            ("control-primary-text-default", "control-primary-background-default")
        );

        let readable = sunrise_css::compile_stylesheet(
            ":root {
                --background-primary: #101010;
                --text-normal: #ffffff;
                --control-primary-background-default: #101010;
                --control-primary-text-default: #ffffff;
             }",
        );
        assert!(hard_to_read(&readable).is_empty());
    }

    #[test]
    fn painter_copy_for_handles_pointer_hit_content_hit_and_lru_eviction() {
        let _guard = start();
        let bindings = bindings();
        let mut painter = Painter::default();
        painter.colors = Some(Arc::new(theme_with(":root { --background-primary: #102030; }")));

        let mut distinct: Vec<[u32; 8]> = (0..MAX_COPIES + 1)
            .map(|i| {
                let mut pal = DARK;
                pal[6] = pal[6].wrapping_add(i as u32 + 1);
                pal
            })
            .collect();

        // Fill cache with MAX_COPIES entries.
        let mut arcs = Vec::new();
        for pal in &distinct[..MAX_COPIES] {
            let arc = unsafe { painter.copy_for(&bindings, pal.as_ptr().cast()) }.unwrap();
            arcs.push(arc);
        }
        assert_eq!(painter.copies.len(), MAX_COPIES);

        // Pointer hit on the oldest entry (index 0) must return same arc and promote it to MRU.
        let ptr_hit = unsafe { painter.copy_for(&bindings, (arcs[0] + ARC_HEADER) as *const u8) };
        assert_eq!(ptr_hit, Some(arcs[0]));
        assert_eq!(painter.copies.last().unwrap().arc, arcs[0]);

        // Content hit via a separate buffer with identical bytes to entry 1 must return arcs[1]
        // and promote it to MRU.
        let clone_1 = distinct[1];
        let content_hit = unsafe { painter.copy_for(&bindings, clone_1.as_ptr().cast()) };
        assert_eq!(content_hit, Some(arcs[1]));
        assert_eq!(painter.copies.last().unwrap().arc, arcs[1]);

        // Inserting one more distinct palette must evict entry 2 (now LRU), keeping entries 0 and 1.
        let new_arc =
            unsafe { painter.copy_for(&bindings, distinct[MAX_COPIES].as_ptr().cast()) }.unwrap();
        assert_eq!(painter.copies.len(), MAX_COPIES);
        assert!(painter.copies.iter().any(|c| c.arc == arcs[0]));
        assert!(painter.copies.iter().any(|c| c.arc == arcs[1]));
        assert!(!painter.copies.iter().any(|c| c.arc == arcs[2]));
        assert_eq!(painter.copies.last().unwrap().arc, new_arc);

        // Clean up allocated arcs.
        painter.forget_copies(&bindings);
        distinct.clear();
    }
}
