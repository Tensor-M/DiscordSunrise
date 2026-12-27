use parking_lot::{Mutex, RwLock};
use rustc_hash::{FxHashMap, FxHashSet};
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::sync::OnceLock;
use sunrise_abi::{
    BridgeError, MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN, MAX_PLUGIN_SVG_LIFETIME_BYTES,
    normalize_and_validate_plugin_svg_path, plugin_svg_namespace_prefix, validate_plugin_svg_bytes,
};

use crate::ffi_guard::{alloc_non_empty_copy, bounded_raw_slice};
use crate::pictures::picture;
use crate::splicer::global_materializer;

pub const PHOENIX_COMPOSITE_ASSET_LOAD_RVA: u32 = 0x0B4B_7D30;
pub const PHOENIX_COMPOSITE_ASSET_LOAD_PROLOGUE: [u8; 16] = [
    0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xE0, 0x00, 0x00,
];

pub const COW_OPTION_NONE_TAG: u64 = 0xFFFF_FFFF_FFFF_FFFE;
pub const COW_OPTION_BORROWED_TAG: u64 = 0xFFFF_FFFF_FFFF_FFFF;

pub const SUNRISE_ICON_ASSET_PATH: &str = "icons/sunrise.svg";
pub const SUNRISE_ICON_ALIAS_ID: u16 = 466;
pub const SUNRISE_ICON_ALIAS_DEFAULT_PATH: &str = "icons/PaymentTypeEpsUberweisung.svg";
pub const SUNRISE_ICON_ALIAS_SECONDARY_PATH: &str = "icons/PaymentTypeGiropay.svg";
pub static SUNRISE_ICON_SVG_BYTES: &[u8] = include_bytes!("../../../assets/sunrise-icon.svg");

const MIN_VALID_USER_PTR: usize = crate::ffi_guard::MIN_VALID_USER_PTR;
const MAX_ASSET_PATH_LEN: usize = 512;
const MAX_EDITABLE_ICON_BYTES: usize = 4 * 1024 * 1024;
const MAX_ROTATED_SVG_BASES: usize = 64;

pub type FnCompositeAssetLoad = unsafe extern "C" fn(
    out: *mut [u64; 3],
    self_ptr: *const u8,
    path_ptr: *const u8,
    path_len: usize,
) -> *mut [u64; 3];

struct PinnedAssetRegistry {
    by_path: FxHashMap<String, &'static [u8]>,
    rotated_bases: Vec<String>,
    plugin_paths: FxHashMap<String, Vec<String>>,
    plugin_lifetime_bytes: FxHashMap<String, usize>,
    icon_alias_path: Option<String>,
    // Declared before `arena` so references are dropped before their backing allocations.
    arena_dedup: FxHashSet<&'static [u8]>,
    arena: Vec<Box<[u8]>>,
}

impl PinnedAssetRegistry {
    fn new() -> Self {
        let mut by_path = FxHashMap::default();
        by_path.insert(SUNRISE_ICON_ASSET_PATH.to_owned(), SUNRISE_ICON_SVG_BYTES);
        by_path.insert(
            SUNRISE_ICON_ALIAS_DEFAULT_PATH.to_owned(),
            SUNRISE_ICON_SVG_BYTES,
        );
        Self {
            by_path,
            rotated_bases: Vec::new(),
            plugin_paths: FxHashMap::default(),
            plugin_lifetime_bytes: FxHashMap::default(),
            icon_alias_path: Some(SUNRISE_ICON_ALIAS_DEFAULT_PATH.to_owned()),
            arena_dedup: FxHashSet::default(),
            arena: Vec::new(),
        }
    }

    fn insert_rotated_bounded(
        &mut self,
        canonical_base: &str,
        angle_deg: i16,
        rotated_path: String,
        bytes: Vec<u8>,
    ) {
        if !self.rotated_bases.iter().any(|b| b == canonical_base) {
            if self.rotated_bases.len() >= MAX_ROTATED_SVG_BASES {
                if let Some(evict) = self.rotated_bases.first().cloned() {
                    self.rotated_bases.remove(0);
                    for deg in -MAX_ROTATED_SVG_ANGLE_DEG..=MAX_ROTATED_SVG_ANGLE_DEG {
                        if deg != 0 {
                            self.by_path.remove(&format!("{evict}#rot={deg}"));
                        }
                    }
                }
            }
            self.rotated_bases.push(canonical_base.to_owned());
        }
        let owner = infer_plugin_id_from_asset_path(canonical_base);
        if (-MAX_ROTATED_SVG_ANGLE_DEG..=MAX_ROTATED_SVG_ANGLE_DEG).contains(&angle_deg) && angle_deg != 0 {
            self.insert_owned(owner.as_deref(), rotated_path, bytes);
        }
    }

    fn pin_or_dedup_bytes(&mut self, bytes: Vec<u8>) -> (&'static [u8], usize) {
        if let Some(existing) = self.arena_dedup.get(bytes.as_slice()).copied() {
            return (existing, 0);
        }
        let boxed: Box<[u8]> = bytes.into_boxed_slice();
        let allocated = boxed.len();
        let slice_ref: &'static [u8] =
            unsafe { std::slice::from_raw_parts(boxed.as_ptr(), boxed.len()) };
        self.arena.push(boxed);
        self.arena_dedup.insert(slice_ref);
        (slice_ref, allocated)
    }

    fn insert_owned(&mut self, plugin_id: Option<&str>, path: String, bytes: Vec<u8>) -> &'static [u8] {
        let (slice_ref, _) = self.pin_or_dedup_bytes(bytes);
        self.by_path.insert(path.clone(), slice_ref);
        let owner = plugin_id
            .map(str::to_owned)
            .or_else(|| infer_plugin_id_from_asset_path(&path));
        if let Some(pid) = owner {
            let entry = self.plugin_paths.entry(pid).or_default();
            if !entry.iter().any(|existing| existing == &path) {
                entry.push(path);
            }
        }
        slice_ref
    }

    fn insert_plugin_svg(
        &mut self,
        plugin_id: &str,
        name_or_path: &str,
        bytes: Vec<u8>,
    ) -> Result<(String, &'static [u8]), BridgeError> {
        let normalized = normalize_and_validate_plugin_svg_path(plugin_id, name_or_path)?;
        validate_plugin_svg_bytes(&bytes)?;
        if normalized == SUNRISE_ICON_ASSET_PATH
            || self.icon_alias_path.as_deref() == Some(normalized.as_str())
        {
            return Err(BridgeError::InvalidArgument(format!(
                "svg asset path is reserved for host use: {normalized}"
            )));
        }

        let already_registered = self
            .plugin_paths
            .get(plugin_id)
            .is_some_and(|paths| paths.iter().any(|existing| existing == &normalized));
        if !already_registered {
            let distinct_count = self.plugin_paths.get(plugin_id).map_or(0, |paths| {
                paths.iter().filter(|p| !p.contains('#')).count()
            });
            if distinct_count >= MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin {plugin_id} exceeded max svg asset count of {MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN}"
                )));
            }
        }

        let slice_ref = if let Some(existing) = self.arena_dedup.get(bytes.as_slice()).copied() {
            existing
        } else {
            let used = self
                .plugin_lifetime_bytes
                .get(plugin_id)
                .copied()
                .unwrap_or(0);
            let next_total = used.saturating_add(bytes.len());
            if next_total > MAX_PLUGIN_SVG_LIFETIME_BYTES {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin {plugin_id} exceeded lifetime svg byte quota of {MAX_PLUGIN_SVG_LIFETIME_BYTES} bytes"
                )));
            }
            let (slice_ref, allocated) = self.pin_or_dedup_bytes(bytes);
            if allocated > 0 {
                self.plugin_lifetime_bytes
                    .insert(plugin_id.to_owned(), used.saturating_add(allocated));
            }
            slice_ref
        };

        self.by_path.insert(normalized.clone(), slice_ref);
        let entry = self.plugin_paths.entry(plugin_id.to_owned()).or_default();
        if !entry.iter().any(|existing| existing == &normalized) {
            entry.push(normalized.clone());
        }
        Ok((normalized, slice_ref))
    }

    fn insert_static(&mut self, path: String, bytes: &'static [u8]) {
        self.by_path.insert(path, bytes);
    }

    fn remove_plugin(&mut self, plugin_id: &str) -> usize {
        let Ok(expected_prefix) = plugin_svg_namespace_prefix(plugin_id) else {
            return 0;
        };
        let Some(paths) = self.plugin_paths.remove(plugin_id) else {
            return 0;
        };
        let mut removed = 0usize;
        for path in paths {
            if path.starts_with(&expected_prefix)
                && path != SUNRISE_ICON_ASSET_PATH
                && self.icon_alias_path.as_deref() != Some(path.as_str())
                && self.by_path.remove(&path).is_some()
            {
                removed += 1;
            }
        }
        removed
    }

    fn set_sunrise_icon_alias(&mut self, alias_path: Option<String>) {
        if let Some(old) = self.icon_alias_path.take() {
            if old != SUNRISE_ICON_ASSET_PATH {
                self.by_path.remove(&old);
            }
        }
        if let Some(alias) = alias_path {
            if !alias.is_empty() {
                self.by_path.insert(alias.clone(), SUNRISE_ICON_SVG_BYTES);
                self.icon_alias_path = Some(alias);
            }
        }
    }

    fn lookup(&self, path: &str) -> Option<&'static [u8]> {
        self.by_path.get(path).copied()
    }
}

fn infer_plugin_id_from_asset_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("sunrise/icons/")?;
    let (pid, _) = rest.split_once('/')?;
    if pid.is_empty() {
        None
    } else {
        Some(pid.to_owned())
    }
}

pub fn normalize_plugin_svg_asset_path(plugin_id: &str, name: &str) -> Result<String, BridgeError> {
    normalize_and_validate_plugin_svg_path(plugin_id, name)
}

static ASSET_REGISTRY: OnceLock<RwLock<PinnedAssetRegistry>> = OnceLock::new();
static ORIG_COMPOSITE_ASSET_LOAD: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ASSET_HOOK_ACTIVE: AtomicBool = AtomicBool::new(true);
static ASSET_INTERCEPT_HITS: AtomicU64 = AtomicU64::new(0);

fn registry() -> &'static RwLock<PinnedAssetRegistry> {
    ASSET_REGISTRY.get_or_init(|| RwLock::new(PinnedAssetRegistry::new()))
}

pub fn composite_asset_load_hook_target() -> *const c_void {
    sunrise_composite_asset_load_detour as *const c_void
}

pub fn install_composite_asset_load_orig_ptr(orig: *mut c_void) {
    if !orig.is_null() {
        ORIG_COMPOSITE_ASSET_LOAD.store(orig, Ordering::Release);
    }
}

pub fn is_composite_asset_hook_installed() -> bool {
    !ORIG_COMPOSITE_ASSET_LOAD.load(Ordering::Acquire).is_null()
        && ASSET_HOOK_ACTIVE.load(Ordering::Relaxed)
}

pub fn set_asset_hook_active(active: bool) {
    ASSET_HOOK_ACTIVE.store(active, Ordering::Release);
}

pub fn is_asset_hook_active() -> bool {
    ASSET_HOOK_ACTIVE.load(Ordering::Relaxed)
}

pub fn asset_intercept_hits() -> u64 {
    ASSET_INTERCEPT_HITS.load(Ordering::Relaxed)
}

pub fn register_custom_asset(path: impl Into<String>, bytes: Vec<u8>) -> &'static [u8] {
    registry().write().insert_owned(None, path.into(), bytes)
}

pub fn register_plugin_svg_asset(
    plugin_id: &str,
    name_or_path: &str,
    bytes: Vec<u8>,
) -> Result<(String, &'static [u8]), BridgeError> {
    registry()
        .write()
        .insert_plugin_svg(plugin_id, name_or_path, bytes)
}

pub fn unregister_plugin_assets(plugin_id: &str) -> usize {
    registry().write().remove_plugin(plugin_id)
}

pub fn register_static_asset(path: impl Into<String>, bytes: &'static [u8]) {
    registry().write().insert_static(path.into(), bytes);
}

pub fn set_sunrise_icon_alias_path(alias_path: Option<String>) {
    registry().write().set_sunrise_icon_alias(alias_path);
}

pub const MAX_ROTATED_SVG_ANGLE_DEG: i16 = 14;

pub fn quantize_svg_angle_deg(angle_deg: f32) -> i16 {
    if !angle_deg.is_finite() {
        return 0;
    }
    let rounded = angle_deg.round() as i16;
    rounded.clamp(-MAX_ROTATED_SVG_ANGLE_DEG, MAX_ROTATED_SVG_ANGLE_DEG)
}

fn parse_svg_viewbox_center(open_tag: &str) -> (f32, f32) {
    let lower = open_tag.to_ascii_lowercase();
    let Some(idx) = lower.find("viewbox") else {
        return (12.0, 12.0);
    };
    let rest = &open_tag[idx + 7..];
    let Some(q_start) = rest.find(['"', '\'']) else {
        return (12.0, 12.0);
    };
    let quote = rest.as_bytes()[q_start] as char;
    let after = &rest[q_start + 1..];
    let Some(q_end) = after.find(quote) else {
        return (12.0, 12.0);
    };
    let nums: Vec<f32> = after[..q_end]
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
        (nums[0] + nums[2] * 0.5, nums[1] + nums[3] * 0.5)
    } else {
        (12.0, 12.0)
    }
}

pub fn wrap_svg_with_center_rotation(svg_bytes: &[u8], angle_deg: i16) -> Option<Vec<u8>> {
    let clamped = angle_deg.clamp(-MAX_ROTATED_SVG_ANGLE_DEG, MAX_ROTATED_SVG_ANGLE_DEG);
    if clamped == 0 {
        return Some(svg_bytes.to_vec());
    }
    let safe_scale = 1.0 - 0.06 * (clamped.abs() as f32 / MAX_ROTATED_SVG_ANGLE_DEG as f32);
    wrap_svg_around_center(
        svg_bytes,
        &format!("rotate({clamped}) scale({safe_scale:.4})"),
    )
}

fn wrap_svg_around_center(svg_bytes: &[u8], transform: &str) -> Option<Vec<u8>> {
    wrap_svg(svg_bytes, |cx, cy| {
        format!(
            "<g transform=\"translate({cx:.2} {cy:.2}) {transform} translate({nx:.2} {ny:.2})\">",
            nx = -cx,
            ny = -cy,
        )
    })
}

fn wrap_svg(svg_bytes: &[u8], group: impl Fn(f32, f32) -> String) -> Option<Vec<u8>> {
    let src = std::str::from_utf8(svg_bytes).ok()?;
    let svg_open_idx = src.find("<svg")?;
    let open_end_rel = src[svg_open_idx..].find('>')?;
    let open_end = svg_open_idx + open_end_rel;
    let close_idx = src.rfind("</svg>")?;
    if close_idx <= open_end {
        return None;
    }
    let open_tag = &src[svg_open_idx..=open_end];
    let (cx, cy) = parse_svg_viewbox_center(open_tag);
    let mut out = String::with_capacity(src.len() + 112);
    out.push_str(&src[..=open_end]);
    out.push_str(&group(cx, cy));
    out.push_str(&src[open_end + 1..close_idx]);
    out.push_str("</g>");
    out.push_str(&src[close_idx..]);
    Some(out.into_bytes())
}

pub fn resolve_rotated_svg_asset(base_path: &str, angle_deg: i16) -> String {
    let canonical_base = base_path.split('#').next().unwrap_or(base_path);
    let clamped = angle_deg.clamp(-MAX_ROTATED_SVG_ANGLE_DEG, MAX_ROTATED_SVG_ANGLE_DEG);
    if clamped == 0 || canonical_base.is_empty() {
        return canonical_base.to_owned();
    }
    let rotated_path = format!("{canonical_base}#rot={clamped}");
    if registry().read().lookup(&rotated_path).is_some() {
        return rotated_path;
    }
    let Some(base_bytes) = lookup_custom_asset(canonical_base) else {
        return canonical_base.to_owned();
    };
    let Some(rotated_bytes) = wrap_svg_with_center_rotation(base_bytes, clamped) else {
        return canonical_base.to_owned();
    };
    registry().write().insert_rotated_bounded(
        canonical_base,
        clamped,
        rotated_path.clone(),
        rotated_bytes,
    );
    rotated_path
}

const FLIP_STEPS: u8 = 16;
static EDITED_ICONS: Mutex<Vec<(String, &'static [u8])>> = Mutex::new(Vec::new());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IconHalf {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum IconEdit {
    Flip(u8),
    Half(IconHalf),
}

/// The path of an icon while it turns over from top to bottom, with `flip` going from 0 to 1.
pub fn flipped_icon_path(path: &str, flip: f32) -> String {
    match (flip.clamp(0.0, 1.0) * f32::from(FLIP_STEPS)).round() as u8 {
        0 => path.to_owned(),
        step => format!("{path}#flip={step}"),
    }
}

pub fn half_icon_path(path: &str, half: IconHalf) -> String {
    match half {
        IconHalf::Left => format!("{path}#half=left"),
        IconHalf::Right => format!("{path}#half=right"),
    }
}

fn split_edited_path(path: &str) -> Option<(&str, IconEdit)> {
    let (base, edit) = path.split_once('#')?;
    let edit = match edit {
        "half=left" => IconEdit::Half(IconHalf::Left),
        "half=right" => IconEdit::Half(IconHalf::Right),
        _ => {
            let step = edit.strip_prefix("flip=")?.parse().ok();
            IconEdit::Flip(step.filter(|step| *step <= FLIP_STEPS)?)
        }
    };
    Some((base, edit))
}

fn edit_icon(svg_bytes: &[u8], edit: IconEdit) -> Option<Vec<u8>> {
    match edit {
        IconEdit::Flip(step) => flip_icon(svg_bytes, step),
        IconEdit::Half(half) => cut_icon(svg_bytes, half),
    }
}

fn cut_icon(svg_bytes: &[u8], half: IconHalf) -> Option<Vec<u8>> {
    wrap_svg(svg_bytes, |cx, cy| {
        let x = match half {
            IconHalf::Left => 0.0,
            IconHalf::Right => cx,
        };
        let height = cy * 2.0;
        format!(
            "<clipPath id=\"half\"><rect x=\"{x:.2}\" width=\"{cx:.2}\" height=\"{height:.2}\"/></clipPath><g clip-path=\"url(#half)\">"
        )
    })
}

fn flip_icon(svg_bytes: &[u8], step: u8) -> Option<Vec<u8>> {
    let height = 1.0 - 2.0 * f32::from(step) / f32::from(FLIP_STEPS);
    wrap_svg_around_center(svg_bytes, &format!("scale(1 {height:.4})"))
}

pub fn lookup_custom_asset(path: &str) -> Option<&'static [u8]> {
    if path == SUNRISE_ICON_ASSET_PATH {
        return Some(SUNRISE_ICON_SVG_BYTES);
    }
    registry().read().lookup(path)
}

pub unsafe fn verify_composite_asset_load_prologue(module_base: usize) -> bool {
    if module_base < MIN_VALID_USER_PTR {
        return false;
    }
    let addr = module_base.saturating_add(PHOENIX_COMPOSITE_ASSET_LOAD_RVA as usize);
    let bytes = unsafe {
        std::slice::from_raw_parts(
            addr as *const u8,
            PHOENIX_COMPOSITE_ASSET_LOAD_PROLOGUE.len(),
        )
    };
    bytes == PHOENIX_COMPOSITE_ASSET_LOAD_PROLOGUE
}

fn edited_icon(path: &str) -> Option<&'static [u8]> {
    let icons = EDITED_ICONS.lock();
    let (_, bytes) = icons.iter().find(|(known, _)| known == path)?;
    Some(bytes)
}

#[cfg(test)]
thread_local! {
    static TEST_PANIC_IN_EDIT_LOADED_ICON: Cell<bool> = const { Cell::new(false) };
}

/// Changes the icon that Discord just loaded and keeps it for the next time. This never frees the
/// edited icon itself, but there are only a few changes for each of the few icons that need one.
/// If the original loaded icon was `Cow::Owned`, its host-allocated buffer is released after
/// replacing `*loaded`.
unsafe fn edit_loaded_icon(loaded: &mut [u64; 3], path: &str, edit: IconEdit) {
    #[cfg(test)]
    if TEST_PANIC_IN_EDIT_LOADED_ICON.with(|flag| flag.replace(false)) {
        panic!("simulated panic in edit_loaded_icon");
    }
    let dealloc = global_materializer().map(|m| {
        move |ptr: *mut u8, size: usize, align: usize| {
            m.host().tracking_dealloc(ptr, size, align);
        }
    });
    unsafe { edit_loaded_icon_with_dealloc(loaded, path, edit, dealloc) };
}

unsafe fn edit_loaded_icon_with_dealloc<F>(
    loaded: &mut [u64; 3],
    path: &str,
    edit: IconEdit,
    dealloc: Option<F>,
) where
    F: FnOnce(*mut u8, usize, usize),
{
    let [tag, ptr, len] = *loaded;
    if tag == COW_OPTION_NONE_TAG {
        return;
    }
    let is_owned = tag != COW_OPTION_BORROWED_TAG;
    let Ok(ptr_addr) = usize::try_from(ptr) else {
        return;
    };
    let Ok(len) = usize::try_from(len) else {
        return;
    };
    let owned_cap = if is_owned {
        let Ok(cap) = usize::try_from(tag) else {
            return;
        };
        if cap < len || cap > isize::MAX as usize {
            return;
        }
        Some(cap)
    } else {
        None
    };
    if let Some(cap) = owned_cap
        && cap > 0
        && dealloc.is_none()
    {
        return;
    }
    let Some(original) =
        (unsafe { bounded_raw_slice(ptr_addr as *const u8, len, MAX_EDITABLE_ICON_BYTES) })
    else {
        return;
    };
    if let Some(bytes) = edit_icon(original, edit) {
        let bytes: &'static [u8] = bytes.leak();
        EDITED_ICONS.lock().push((path.to_owned(), bytes));
        *loaded = borrowed_cow(bytes);
        if let Some(cap) = owned_cap
            && cap > 0
            && let Some(dealloc) = dealloc
        {
            dealloc(ptr_addr as *mut u8, cap, 1);
        }
    }
}

fn owned_cow(bytes: &[u8]) -> Option<[u64; 3]> {
    alloc_non_empty_copy(bytes, |size| {
        global_materializer()
            .map(|m| m.host().tracking_alloc(size, 1))
            .unwrap_or(std::ptr::null_mut())
    })
    .map(|(copy, len)| {
        let len = len as u64;
        [len, copy as u64, len]
    })
}

fn borrowed_cow(bytes: &'static [u8]) -> [u64; 3] {
    [
        COW_OPTION_BORROWED_TAG,
        bytes.as_ptr() as u64,
        bytes.len() as u64,
    ]
}

pub unsafe extern "C" fn sunrise_composite_asset_load_detour(
    out: *mut [u64; 3],
    self_ptr: *const u8,
    path_ptr: *const u8,
    path_len: usize,
) -> *mut [u64; 3] {
    let done = Cell::new(false);
    sunrise_abi::ffi_guard!(
        "sunrise_composite_asset_load_detour",
        {
            let mut edited = None;
            if ASSET_HOOK_ACTIVE.load(Ordering::Relaxed)
                && !out.is_null()
                && (path_ptr as usize) >= MIN_VALID_USER_PTR
                && path_len > 0
                && path_len <= MAX_ASSET_PATH_LEN
            {
                let raw = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
                if let Ok(path_str) = std::str::from_utf8(raw) {
                    if let Some(cow) = picture(path_str).and_then(|bytes| owned_cow(&bytes)) {
                        unsafe { *out = cow };
                        return out;
                    }
                    edited =
                        split_edited_path(path_str).map(|(base, edit)| (path_str, base, edit));
                    let matched = if path_str == SUNRISE_ICON_ASSET_PATH {
                        Some(SUNRISE_ICON_SVG_BYTES)
                    } else if path_str.starts_with("sunrise/") || path_str.starts_with("icons/") {
                        let custom = registry().try_read().and_then(|g| g.lookup(path_str));
                        custom.or_else(|| edited.and_then(|(path, ..)| edited_icon(path)))
                    } else {
                        None
                    };
                    if let Some(bytes) = matched {
                        unsafe { *out = borrowed_cow(bytes) };
                        ASSET_INTERCEPT_HITS.fetch_add(1, Ordering::Relaxed);
                        return out;
                    }
                }
            }
            let orig_raw = ORIG_COMPOSITE_ASSET_LOAD.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnCompositeAssetLoad = unsafe { std::mem::transmute(orig_raw) };
                if let Some((path, base, edit)) = edited {
                    unsafe {
                        orig(out, self_ptr, base.as_ptr(), base.len());
                        done.set(true);
                        edit_loaded_icon(&mut *out, path, edit);
                    }
                    return out;
                }
                return unsafe { orig(out, self_ptr, path_ptr, path_len) };
            }
            if !out.is_null() {
                unsafe {
                    (*out)[0] = COW_OPTION_NONE_TAG;
                    (*out)[1] = 0;
                    (*out)[2] = 0;
                }
            }
            out
        },
        fallback => {
            if done.get() {
                return out;
            }
            let orig_raw = ORIG_COMPOSITE_ASSET_LOAD.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnCompositeAssetLoad = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(out, self_ptr, path_ptr, path_len) }
            } else {
                if !out.is_null() {
                    unsafe {
                        (*out)[0] = COW_OPTION_NONE_TAG;
                        (*out)[1] = 0;
                        (*out)[2] = 0;
                    }
                }
                out
            }
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_paths_keep_their_edit() {
        let path = "icons/Download.svg";
        for half in [IconHalf::Left, IconHalf::Right] {
            let edited = half_icon_path(path, half);
            assert_eq!(split_edited_path(&edited), Some((path, IconEdit::Half(half))));
        }
        assert_eq!(
            split_edited_path(&flipped_icon_path(path, 0.5)),
            Some((path, IconEdit::Flip(8)))
        );
        assert_eq!(split_edited_path("icons/Download.svg#rot=5"), None);
        assert_eq!(split_edited_path(path), None);
    }

    #[test]
    fn halves_split_an_icon_in_the_middle() {
        let icon = br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24z"/></svg>"#;
        let cut = |half| String::from_utf8(cut_icon(icon, half).unwrap()).unwrap();
        assert!(cut(IconHalf::Left).contains(r#"<rect x="0.00" width="12.00" height="24.00"/>"#));
        assert!(cut(IconHalf::Right).contains(r#"<rect x="12.00" width="12.00" height="24.00"/>"#));
        assert!(cut(IconHalf::Left).ends_with("</g></svg>"));
    }

    #[test]
    fn plugin_svg_scoping_dedup_quotas_and_unload_isolation() {
        let mut reg = PinnedAssetRegistry::new();

        // Victim registers its own icon.
        let victim_svg = b"<svg id=\"victim\"/>".to_vec();
        let (victim_path, victim_slice) = reg
            .insert_plugin_svg("victim", "badge.svg", victim_svg.clone())
            .expect("victim icon");
        assert_eq!(victim_path, "sunrise/icons/victim/badge.svg");

        // Evil plugin cannot target victim namespace, built-in icons, or traversal paths.
        for bad in [
            "sunrise/icons/victim/badge.svg",
            "icons/Download.svg",
            "icons/sunrise.svg",
            "../victim/badge.svg",
            "sunrise/icons/evil/../victim/badge.svg",
            "badge.png",
            "badge.svg#rot=4",
        ] {
            let err = reg
                .insert_plugin_svg("evil", bad, b"<svg id=\"hijack\"/>".to_vec())
                .unwrap_err();
            assert!(
                matches!(err, BridgeError::InvalidArgument(_)),
                "expected InvalidArgument for {bad:?}, got {err:?}"
            );
        }
        assert_eq!(reg.lookup(&victim_path), Some(victim_slice));
        assert_eq!(reg.lookup(SUNRISE_ICON_ASSET_PATH), Some(SUNRISE_ICON_SVG_BYTES));

        // Identical SVG bytes are deduplicated in arena and do not consume extra lifetime quota.
        let dup_bytes = vec![b's'; 32 * 1024];
        let arena_before = reg.arena.len();
        let (_, first_ptr) = reg
            .insert_plugin_svg("dedup", "a.svg", dup_bytes.clone())
            .expect("first dedup");
        let (_, second_ptr) = reg
            .insert_plugin_svg("dedup", "b.svg", dup_bytes.clone())
            .expect("second dedup");
        assert_eq!(first_ptr.as_ptr(), second_ptr.as_ptr());
        assert_eq!(reg.arena.len(), arena_before + 1);
        assert_eq!(reg.plugin_lifetime_bytes.get("dedup").copied(), Some(32 * 1024));

        // Oversized single SVG (> 64 KiB) is rejected.
        let oversized = vec![b'x'; sunrise_abi::MAX_PLUGIN_SVG_ASSET_BYTES + 1];
        assert!(matches!(
            reg.insert_plugin_svg("evil", "big.svg", oversized),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Distinct path count quota (32) is enforced.
        for i in 0..MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN {
            reg.insert_plugin_svg(
                "many",
                &format!("icon-{i}.svg"),
                format!("<svg id=\"{i}\"/>").into_bytes(),
            )
            .expect("within count quota");
        }
        assert!(matches!(
            reg.insert_plugin_svg("many", "icon-32.svg", b"<svg id=\"32\"/>".to_vec()),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Lifetime byte quota (512 KiB) persists across overwrites and hot reloads.
        for i in 0..8u8 {
            let mut payload = vec![b'z'; 64 * 1024];
            payload[0] = i;
            reg.insert_plugin_svg("leaker", "leak.svg", payload)
                .expect("within 512 KiB");
        }
        assert_eq!(reg.remove_plugin("leaker"), 1);
        let mut ninth = vec![b'z'; 64 * 1024];
        ninth[0] = 99;
        assert!(matches!(
            reg.insert_plugin_svg("leaker", "leak.svg", ninth),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Even if a foreign path were somehow present in plugin_paths, remove_plugin refuses to delete it.
        reg.plugin_paths
            .entry("evil".to_owned())
            .or_default()
            .push(victim_path.clone());
        assert_eq!(reg.remove_plugin("evil"), 0);
        assert_eq!(reg.lookup(&victim_path), Some(victim_slice));
    }

    #[test]
    fn edit_loaded_icon_ignores_invalid_pointers_and_oversized_lengths() {
        let icon = br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24z"/></svg>"#;

        let mut null_ptr = [COW_OPTION_BORROWED_TAG, 0, icon.len() as u64];
        unsafe { edit_loaded_icon(&mut null_ptr, "icons/null.svg#half=left", IconEdit::Half(IconHalf::Left)) };
        assert_eq!(null_ptr, [COW_OPTION_BORROWED_TAG, 0, icon.len() as u64]);

        let mut low_ptr = [COW_OPTION_BORROWED_TAG, 0x100, icon.len() as u64];
        unsafe { edit_loaded_icon(&mut low_ptr, "icons/low.svg#half=left", IconEdit::Half(IconHalf::Left)) };
        assert_eq!(low_ptr, [COW_OPTION_BORROWED_TAG, 0x100, icon.len() as u64]);

        let mut zero_len = [COW_OPTION_BORROWED_TAG, icon.as_ptr() as u64, 0];
        unsafe { edit_loaded_icon(&mut zero_len, "icons/zero.svg#half=left", IconEdit::Half(IconHalf::Left)) };
        assert_eq!(zero_len, [COW_OPTION_BORROWED_TAG, icon.as_ptr() as u64, 0]);

        let mut oversized = [
            COW_OPTION_BORROWED_TAG,
            icon.as_ptr() as u64,
            (MAX_EDITABLE_ICON_BYTES + 1) as u64,
        ];
        let expected = oversized;
        unsafe { edit_loaded_icon(&mut oversized, "icons/big.svg#half=left", IconEdit::Half(IconHalf::Left)) };
        assert_eq!(oversized, expected);
    }

    #[test]
    fn owned_cow_rejects_empty_slice_without_allocating() {
        assert_eq!(owned_cow(&[]), None);
    }

    #[test]
    fn edit_loaded_icon_frees_owned_cow_buffer_on_replacement() {
        let icon = br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24z"/></svg>"#;
        let mut buf = Vec::with_capacity(icon.len() + 16);
        buf.extend_from_slice(icon);
        let mut buf = std::mem::ManuallyDrop::new(buf);
        let ptr = buf.as_mut_ptr();
        let len = buf.len();
        let cap = buf.capacity();

        let mut loaded = [cap as u64, ptr as u64, len as u64];
        let mut freed: Option<(*mut u8, usize, usize)> = None;

        unsafe {
            edit_loaded_icon_with_dealloc(
                &mut loaded,
                "icons/owned-dealloc-test.svg#half=left",
                IconEdit::Half(IconHalf::Left),
                Some(|p, size, align| {
                    freed = Some((p, size, align));
                    drop(Vec::from_raw_parts(p, len, size));
                }),
            );
        }

        assert_eq!(freed, Some((ptr, cap, 1)));
        assert_eq!(loaded[0], COW_OPTION_BORROWED_TAG);
        assert_ne!(loaded[1], ptr as u64);
        assert!(loaded[2] > 0);
        let edited_slice =
            unsafe { std::slice::from_raw_parts(loaded[1] as *const u8, loaded[2] as usize) };
        let edited_str = std::str::from_utf8(edited_slice).expect("valid utf8 svg");
        assert!(edited_str.contains(r#"<rect x="0.00" width="12.00" height="24.00"/>"#));
    }

    #[test]
    fn edit_loaded_icon_preserves_owned_cow_when_deallocator_missing() {
        let icon = br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24z"/></svg>"#;
        let buf = icon.to_vec();
        let ptr = buf.as_ptr();
        let len = buf.len();
        let cap = buf.capacity();

        let mut loaded = [cap as u64, ptr as u64, len as u64];
        let expected = loaded;

        unsafe {
            edit_loaded_icon_with_dealloc::<fn(*mut u8, usize, usize)>(
                &mut loaded,
                "icons/owned-no-dealloc-test.svg#half=left",
                IconEdit::Half(IconHalf::Left),
                None,
            );
        }

        assert_eq!(loaded, expected);
        drop(buf);
    }

    #[test]
    fn edit_loaded_icon_skips_dealloc_for_zero_cap_invalid_cap_and_non_svg() {
        let icon = br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24z"/></svg>"#;
        let mut dealloc_calls = 0usize;

        let mut zero_cap = [0u64, icon.as_ptr() as u64, 0u64];
        unsafe {
            edit_loaded_icon_with_dealloc(
                &mut zero_cap,
                "icons/zero-cap.svg#half=left",
                IconEdit::Half(IconHalf::Left),
                Some(|_, _, _| dealloc_calls += 1),
            );
        }
        assert_eq!(zero_cap, [0u64, icon.as_ptr() as u64, 0u64]);
        assert_eq!(dealloc_calls, 0);

        let mut cap_lt_len = [(icon.len() - 1) as u64, icon.as_ptr() as u64, icon.len() as u64];
        let expected_cap_lt_len = cap_lt_len;
        unsafe {
            edit_loaded_icon_with_dealloc(
                &mut cap_lt_len,
                "icons/cap-lt-len.svg#half=left",
                IconEdit::Half(IconHalf::Left),
                Some(|_, _, _| dealloc_calls += 1),
            );
        }
        assert_eq!(cap_lt_len, expected_cap_lt_len);
        assert_eq!(dealloc_calls, 0);

        let non_svg = b"not an svg document";
        let mut non_svg_loaded = [
            non_svg.len() as u64,
            non_svg.as_ptr() as u64,
            non_svg.len() as u64,
        ];
        let expected_non_svg = non_svg_loaded;
        unsafe {
            edit_loaded_icon_with_dealloc(
                &mut non_svg_loaded,
                "icons/non-svg.svg#half=left",
                IconEdit::Half(IconHalf::Left),
                Some(|_, _, _| dealloc_calls += 1),
            );
        }
        assert_eq!(non_svg_loaded, expected_non_svg);
        assert_eq!(dealloc_calls, 0);
    }

    #[test]
    fn detour_does_not_reinvoke_orig_when_edit_loaded_icon_panics() {
        use std::sync::atomic::AtomicUsize;

        static CALL_COUNT: AtomicUsize = AtomicUsize::new(0);
        static SENTINEL_SVG: &[u8] =
            br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24z"/></svg>"#;

        unsafe extern "C" fn fake_orig(
            out: *mut [u64; 3],
            _self_ptr: *const u8,
            _path_ptr: *const u8,
            _path_len: usize,
        ) -> *mut [u64; 3] {
            CALL_COUNT.fetch_add(1, Ordering::SeqCst);
            if !out.is_null() {
                unsafe {
                    *out = borrowed_cow(SENTINEL_SVG);
                }
            }
            out
        }

        CALL_COUNT.store(0, Ordering::SeqCst);
        let prev_orig = ORIG_COMPOSITE_ASSET_LOAD.swap(
            fake_orig as *const () as *mut c_void,
            Ordering::AcqRel,
        );
        let prev_active = ASSET_HOOK_ACTIVE.swap(true, Ordering::AcqRel);

        let path = b"icons/panic-guard-test.svg#half=left";
        let mut out = [COW_OPTION_NONE_TAG, 0, 0];

        TEST_PANIC_IN_EDIT_LOADED_ICON.with(|flag| flag.set(true));
        let returned = unsafe {
            sunrise_composite_asset_load_detour(
                &mut out as *mut [u64; 3],
                std::ptr::null(),
                path.as_ptr(),
                path.len(),
            )
        };
        TEST_PANIC_IN_EDIT_LOADED_ICON.with(|flag| flag.set(false));

        ORIG_COMPOSITE_ASSET_LOAD.store(prev_orig, Ordering::Release);
        ASSET_HOOK_ACTIVE.store(prev_active, Ordering::Release);

        assert_eq!(returned, &mut out as *mut [u64; 3]);
        assert_eq!(CALL_COUNT.load(Ordering::SeqCst), 1);
        assert_eq!(out, borrowed_cow(SENTINEL_SVG));
    }
}
