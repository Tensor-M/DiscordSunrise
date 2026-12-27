use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU16, AtomicU64, Ordering};
use std::sync::Arc;

pub const PHOENIX_SETTINGS_SIDEBAR_BUILD_RVA: u32 = 0x0025_6368;
pub const PHOENIX_RAW_VEC_168_GROW_RVA: u32 = 0x0025_F600;
pub const PHOENIX_SETTINGS_SIDEBAR_PROLOGUE: [u8; 16] = [
    0x55, 0x56, 0x57, 0x53, 0x48, 0x81, 0xEC, 0xA8, 0x00, 0x00, 0x00, 0x48, 0x8D, 0xAC, 0x24, 0x80,
];

pub const SIDEBAR_ENTRY_SIZE: usize = 168;
pub const SIDEBAR_ENTRY_TAG_BUTTON: u32 = 0;
pub const SIDEBAR_ENTRY_TAG_EXPANDABLE: u32 = 5;

pub const OFF_ENTRY_TAG: usize = 0x00;
pub const OFF_ENTRY_BUTTON_ID: usize = 0x08;
pub const OFF_ENTRY_BUTTON_LABEL: usize = 0x20;
pub const OFF_ENTRY_BADGE_OPT: usize = 0x38;
pub const OFF_ENTRY_EXPANDABLE_ID: usize = 0x38;
pub const OFF_ENTRY_CLICK_DATA: usize = 0x50;
pub const OFF_ENTRY_EXPANDABLE_INNER: usize = 0x50;
pub const OFF_ENTRY_CLICK_VTABLE: usize = 0x58;
pub const OFF_ENTRY_ICON: usize = 0xA0;
pub const OFF_ENTRY_SELECTED: usize = 0xA2;
pub const OFF_ENTRY_DANGER: usize = 0xA3;
pub const OFF_ENTRY_TRAILING: usize = 0xA4;

pub const SHARED_STRING_STATIC_TAG: u8 = 24;
pub const SHARED_STRING_ARC_TAG: u8 = 25;
pub const SHARED_STRING_OPT_NONE: u8 = 0xFF;
pub const TRAILING_NONE: u8 = 2;

pub const SUNRISE_SETTINGS_ENTRY_ID: &str = "us-sunrise";
/// Discord only lists its "Phoenix" page while it offers to switch back to the old app. Without
/// it the Sunrise entry goes above "Log Out".
const LOG_OUT_ENTRY_ID: &str = "us-logout";
pub const SUNRISE_SETTINGS_ENTRY_LABEL: &str = "Sunrise";
pub const SUNRISE_SETTINGS_DEFAULT_ICON: u16 = 300;
pub const SUNRISE_SETTINGS_CUSTOM_ICON_ID: u16 = crate::assets::SUNRISE_ICON_ALIAS_ID;

const MIN_VALID_USER_PTR: usize = 0x10000;
const MAX_SIDEBAR_ENTRIES: usize = 256;
const MAX_SIDEBAR_CAP: usize = 512;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RawVec168 {
    pub cap: usize,
    pub ptr: *mut u8,
    pub len: usize,
}

const _: () = assert!(std::mem::size_of::<RawVec168>() == 24);

pub type FnSettingsSidebarBuild = unsafe extern "C" fn(
    out: *mut u8,
    provider_opt: *const u8,
    fixed_vec: *mut RawVec168,
    scroll_vec: *mut RawVec168,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut u8;

pub type FnRawVec168Grow = unsafe extern "C" fn(vec: *mut RawVec168);

static ORIG_SETTINGS_SIDEBAR_BUILD: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PHOENIX_RAW_VEC_168_GROW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SETTINGS_SPLICE_ENABLED: AtomicBool = AtomicBool::new(true);
static SETTINGS_SPLICE_COUNT: AtomicU64 = AtomicU64::new(0);
static SETTINGS_CLICK_COUNT: AtomicU64 = AtomicU64::new(0);
static SUNRISE_ICON_ID: AtomicU16 = AtomicU16::new(SUNRISE_SETTINGS_DEFAULT_ICON);
static SETTINGS_CLICK_CALLBACK: Mutex<Option<Arc<dyn Fn() + Send + Sync>>> = Mutex::new(None);

unsafe extern "C" fn sunrise_noop_drop(_data: *mut c_void) {
    sunrise_abi::ffi_guard!("sunrise_noop_drop", {}, fallback => ())
}

pub unsafe extern "C" fn sunrise_settings_entry_on_click(
    _data: *mut c_void,
    _window: *mut c_void,
    app: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_settings_entry_on_click",
        {
        SETTINGS_CLICK_COUNT.fetch_add(1, Ordering::Relaxed);
        let callback = SETTINGS_CLICK_CALLBACK.lock().clone();
        if let Some(callback) = callback {
            callback();
        }
        let _ = crate::native_settings::trigger_gpui_app_refresh_now(app);
    },
        fallback => (),
    )
}

pub type FnSettingsClick = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void);

#[repr(C, align(8))]
pub struct SettingsClickVtable {
    pub drop_in_place: unsafe extern "C" fn(*mut c_void),
    pub size: usize,
    pub align: usize,
    pub call_once: FnSettingsClick,
    pub call_mut: FnSettingsClick,
    pub call: FnSettingsClick,
}

const _: () = assert!(std::mem::size_of::<SettingsClickVtable>() == 48);

pub static SUNRISE_SETTINGS_CLICK_VTABLE: SettingsClickVtable = SettingsClickVtable {
    drop_in_place: sunrise_noop_drop,
    size: 0,
    align: 8,
    call_once: sunrise_settings_entry_on_click,
    call_mut: sunrise_settings_entry_on_click,
    call: sunrise_settings_entry_on_click,
};

pub fn settings_sidebar_hook_target() -> *const c_void {
    sunrise_settings_sidebar_build_detour as *const c_void
}

pub fn install_settings_sidebar_orig_ptrs(build_orig: *mut c_void, grow_fn: *mut c_void) {
    if !build_orig.is_null() {
        ORIG_SETTINGS_SIDEBAR_BUILD.store(build_orig, Ordering::Release);
    }
    if !grow_fn.is_null() {
        PHOENIX_RAW_VEC_168_GROW.store(grow_fn, Ordering::Release);
    }
}

pub fn register_settings_click_callback(cb: impl Fn() + Send + Sync + 'static) {
    *SETTINGS_CLICK_CALLBACK.lock() = Some(Arc::new(cb));
}

pub fn set_settings_sidebar_splice_enabled(enabled: bool) {
    SETTINGS_SPLICE_ENABLED.store(enabled, Ordering::Release);
}

pub fn is_settings_sidebar_splice_enabled() -> bool {
    SETTINGS_SPLICE_ENABLED.load(Ordering::Relaxed)
}

pub fn set_sunrise_settings_icon(icon_id: u16) {
    SUNRISE_ICON_ID.store(icon_id, Ordering::Release);
}

pub fn settings_sidebar_splice_count() -> u64 {
    SETTINGS_SPLICE_COUNT.load(Ordering::Relaxed)
}

pub fn settings_sidebar_click_count() -> u64 {
    SETTINGS_CLICK_COUNT.load(Ordering::Relaxed)
}

pub unsafe fn verify_settings_sidebar_prologue(module_base: usize) -> bool {
    if module_base < MIN_VALID_USER_PTR {
        return false;
    }
    let addr = module_base.saturating_add(PHOENIX_SETTINGS_SIDEBAR_BUILD_RVA as usize);
    let bytes = unsafe { std::slice::from_raw_parts(addr as *const u8, PHOENIX_SETTINGS_SIDEBAR_PROLOGUE.len()) };
    bytes == PHOENIX_SETTINGS_SIDEBAR_PROLOGUE
}

pub unsafe fn read_phoenix_shared_string_24<'a>(ptr: *const u8) -> Option<&'a str> {
    unsafe { crate::ffi_guard::read_phoenix_shared_string(ptr) }
}

pub unsafe fn write_inline_shared_string_24(dst: *mut u8, text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.is_empty() || bytes.len() >= SHARED_STRING_STATIC_TAG as usize {
        return false;
    }
    unsafe {
        std::ptr::write_bytes(dst, 0, 24);
        *dst = bytes.len() as u8;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.add(1), bytes.len());
    }
    true
}

unsafe fn entry_has_id(entry_ptr: *const u8, id: &str) -> bool {
    if (entry_ptr as usize) < MIN_VALID_USER_PTR {
        return false;
    }
    let tag = unsafe { *(entry_ptr.add(OFF_ENTRY_TAG) as *const u32) };
    let id_offset = match tag {
        SIDEBAR_ENTRY_TAG_BUTTON => OFF_ENTRY_BUTTON_ID,
        SIDEBAR_ENTRY_TAG_EXPANDABLE => OFF_ENTRY_EXPANDABLE_ID,
        _ => return false,
    };
    unsafe { read_phoenix_shared_string_24(entry_ptr.add(id_offset)) == Some(id) }
}

unsafe fn entry_is_sunrise(entry_ptr: *const u8) -> bool {
    unsafe { entry_has_id(entry_ptr, SUNRISE_SETTINGS_ENTRY_ID) }
}

unsafe fn button_entry_is_phoenix(entry_ptr: *const u8) -> bool {
    if (entry_ptr as usize) < MIN_VALID_USER_PTR {
        return false;
    }
    let tag = unsafe { *(entry_ptr.add(OFF_ENTRY_TAG) as *const u32) };
    if tag != SIDEBAR_ENTRY_TAG_BUTTON {
        return false;
    }
    if let Some(label) = unsafe { read_phoenix_shared_string_24(entry_ptr.add(OFF_ENTRY_BUTTON_LABEL)) }
    {
        if label == "Phoenix" {
            return true;
        }
    }
    if let Some(id) = unsafe { read_phoenix_shared_string_24(entry_ptr.add(OFF_ENTRY_BUTTON_ID)) } {
        if id.eq_ignore_ascii_case("us-phoenix") {
            return true;
        }
    }
    false
}

unsafe fn entry_is_phoenix(entry_ptr: *const u8) -> bool {
    if (entry_ptr as usize) < MIN_VALID_USER_PTR {
        return false;
    }
    let tag = unsafe { *(entry_ptr.add(OFF_ENTRY_TAG) as *const u32) };
    if tag == SIDEBAR_ENTRY_TAG_BUTTON {
        return unsafe { button_entry_is_phoenix(entry_ptr) };
    }
    if tag == SIDEBAR_ENTRY_TAG_EXPANDABLE {
        if let Some(id) =
            unsafe { read_phoenix_shared_string_24(entry_ptr.add(OFF_ENTRY_EXPANDABLE_ID)) }
        {
            if id.eq_ignore_ascii_case("us-phoenix") {
                return true;
            }
        }
        let inner = unsafe { *(entry_ptr.add(OFF_ENTRY_EXPANDABLE_INNER) as *const *const u8) };
        if (inner as usize) >= MIN_VALID_USER_PTR {
            return unsafe { button_entry_is_phoenix(inner) };
        }
    }
    false
}

pub unsafe fn write_sunrise_sidebar_entry_with_selected(
    dst: *mut u8,
    icon_id: u16,
    selected: bool,
) {
    unsafe {
        std::ptr::write_bytes(dst, 0, SIDEBAR_ENTRY_SIZE);
        *(dst.add(OFF_ENTRY_TAG) as *mut u32) = SIDEBAR_ENTRY_TAG_BUTTON;
        let _ = write_inline_shared_string_24(dst.add(OFF_ENTRY_BUTTON_ID), SUNRISE_SETTINGS_ENTRY_ID);
        let _ =
            write_inline_shared_string_24(dst.add(OFF_ENTRY_BUTTON_LABEL), SUNRISE_SETTINGS_ENTRY_LABEL);
        *dst.add(OFF_ENTRY_BADGE_OPT) = SHARED_STRING_OPT_NONE;
        *(dst.add(OFF_ENTRY_CLICK_DATA) as *mut usize) = 8usize;
        *(dst.add(OFF_ENTRY_CLICK_VTABLE) as *mut usize) =
            &SUNRISE_SETTINGS_CLICK_VTABLE as *const SettingsClickVtable as usize;
        *(dst.add(OFF_ENTRY_ICON) as *mut u16) = icon_id;
        *dst.add(OFF_ENTRY_SELECTED) = if selected { 1u8 } else { 0u8 };
        *dst.add(OFF_ENTRY_DANGER) = 0u8;
        *dst.add(OFF_ENTRY_TRAILING) = TRAILING_NONE;
    }
}

pub unsafe fn write_sunrise_sidebar_entry(dst: *mut u8, icon_id: u16) {
    let selected = crate::native_settings::is_sunrise_settings_page_active();
    unsafe { write_sunrise_sidebar_entry_with_selected(dst, icon_id, selected) };
}

pub unsafe fn sync_raw_vec_selection(vec: *mut RawVec168, sunrise_active: bool) {
    if (vec as usize) < MIN_VALID_USER_PTR {
        return;
    }
    let vec_ref = unsafe { &*vec };
    if vec_ref.len == 0
        || vec_ref.len >= MAX_SIDEBAR_ENTRIES
        || vec_ref.cap < vec_ref.len
        || vec_ref.cap >= MAX_SIDEBAR_CAP * 2
        || (vec_ref.ptr as usize) < MIN_VALID_USER_PTR
        || (vec_ref.ptr as usize) % 8 != 0
    {
        return;
    }
    for i in 0..vec_ref.len {
        let entry_ptr = unsafe { vec_ref.ptr.add(i * SIDEBAR_ENTRY_SIZE) };
        let is_sunrise = unsafe { entry_is_sunrise(entry_ptr) };
        let tag = unsafe { *(entry_ptr.add(OFF_ENTRY_TAG) as *const u32) };
        if is_sunrise {
            if tag == SIDEBAR_ENTRY_TAG_BUTTON {
                unsafe {
                    *entry_ptr.add(OFF_ENTRY_SELECTED) = if sunrise_active { 1u8 } else { 0u8 };
                }
            }
        } else if sunrise_active {
            if tag == SIDEBAR_ENTRY_TAG_BUTTON {
                unsafe {
                    *entry_ptr.add(OFF_ENTRY_SELECTED) = 0u8;
                }
            } else if tag == SIDEBAR_ENTRY_TAG_EXPANDABLE {
                let inner =
                    unsafe { *(entry_ptr.add(OFF_ENTRY_EXPANDABLE_INNER) as *const *mut u8) };
                if (inner as usize) >= MIN_VALID_USER_PTR {
                    let inner_tag = unsafe { *(inner.add(OFF_ENTRY_TAG) as *const u32) };
                    if inner_tag == SIDEBAR_ENTRY_TAG_BUTTON {
                        unsafe {
                            *inner.add(OFF_ENTRY_SELECTED) = 0u8;
                        }
                    }
                }
            }
        }
    }
}

pub unsafe fn splice_sunrise_under_phoenix(
    scroll_vec: *mut RawVec168,
    grow_fn: Option<FnRawVec168Grow>,
) -> bool {
    if (scroll_vec as usize) < MIN_VALID_USER_PTR {
        return false;
    }
    let vec_ref = unsafe { &mut *scroll_vec };
    if vec_ref.len == 0
        || vec_ref.len >= MAX_SIDEBAR_ENTRIES
        || vec_ref.cap < vec_ref.len
        || vec_ref.cap >= MAX_SIDEBAR_CAP
        || (vec_ref.ptr as usize) < MIN_VALID_USER_PTR
        || (vec_ref.ptr as usize) % 8 != 0
    {
        return false;
    }

    let mut phoenix_idx: Option<usize> = None;
    let mut phoenix_icon: u16 = 0;
    let mut log_out_idx: Option<usize> = None;
    for i in 0..vec_ref.len {
        let entry_ptr = unsafe { vec_ref.ptr.add(i * SIDEBAR_ENTRY_SIZE) };
        if unsafe { entry_is_sunrise(entry_ptr) } {
            return false;
        }
        if unsafe { entry_has_id(entry_ptr, LOG_OUT_ENTRY_ID) } {
            log_out_idx = Some(i);
        }
        if phoenix_idx.is_none() && unsafe { entry_is_phoenix(entry_ptr) } {
            phoenix_idx = Some(i);
            let tag = unsafe { *(entry_ptr.add(OFF_ENTRY_TAG) as *const u32) };
            phoenix_icon = if tag == SIDEBAR_ENTRY_TAG_BUTTON {
                unsafe { *(entry_ptr.add(OFF_ENTRY_ICON) as *const u16) }
            } else if tag == SIDEBAR_ENTRY_TAG_EXPANDABLE {
                let inner =
                    unsafe { *(entry_ptr.add(OFF_ENTRY_EXPANDABLE_INNER) as *const *const u8) };
                if (inner as usize) >= MIN_VALID_USER_PTR {
                    unsafe { *(inner.add(OFF_ENTRY_ICON) as *const u16) }
                } else {
                    0
                }
            } else {
                0
            };
        }
    }

    let Some(insert_at) = phoenix_idx.map(|idx| idx + 1).or(log_out_idx) else {
        return false;
    };

    if vec_ref.len == vec_ref.cap {
        let Some(grow) = grow_fn else {
            return false;
        };
        unsafe { grow(scroll_vec) };
        if vec_ref.cap <= vec_ref.len
            || vec_ref.cap >= MAX_SIDEBAR_CAP * 2
            || (vec_ref.ptr as usize) < MIN_VALID_USER_PTR
            || (vec_ref.ptr as usize) % 8 != 0
        {
            return false;
        }
    }

    let chosen_icon = if crate::assets::is_composite_asset_hook_installed() {
        SUNRISE_SETTINGS_CUSTOM_ICON_ID
    } else if phoenix_icon != 0 {
        phoenix_icon
    } else {
        SUNRISE_ICON_ID.load(Ordering::Relaxed)
    };

    let tail_count = vec_ref.len - insert_at;
    unsafe {
        if tail_count > 0 {
            let src = vec_ref.ptr.add(insert_at * SIDEBAR_ENTRY_SIZE);
            let dst = vec_ref.ptr.add((insert_at + 1) * SIDEBAR_ENTRY_SIZE);
            std::ptr::copy(src, dst, tail_count * SIDEBAR_ENTRY_SIZE);
        }
        let slot = vec_ref.ptr.add(insert_at * SIDEBAR_ENTRY_SIZE);
        write_sunrise_sidebar_entry(slot, chosen_icon);
    }
    vec_ref.len += 1;
    SETTINGS_SPLICE_COUNT.fetch_add(1, Ordering::Relaxed);
    true
}

pub unsafe extern "C" fn sunrise_settings_sidebar_build_detour(
    out: *mut u8,
    provider_opt: *const u8,
    fixed_vec: *mut RawVec168,
    scroll_vec: *mut RawVec168,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_settings_sidebar_build_detour",
        {
            if SETTINGS_SPLICE_ENABLED.load(Ordering::Relaxed) {
                let grow_raw = PHOENIX_RAW_VEC_168_GROW.load(Ordering::Acquire);
                let grow_fn = if grow_raw.is_null() {
                    None
                } else {
                    Some(unsafe { std::mem::transmute::<*mut c_void, FnRawVec168Grow>(grow_raw) })
                };
                let _ = unsafe { splice_sunrise_under_phoenix(scroll_vec, grow_fn) };
                let sunrise_active = crate::native_settings::is_sunrise_settings_page_active();
                unsafe {
                    sync_raw_vec_selection(fixed_vec, sunrise_active);
                    sync_raw_vec_selection(scroll_vec, sunrise_active);
                }
            }
            let _ = crate::native_settings::flush_pending_gpui_app_refresh(app);
            let orig_raw = ORIG_SETTINGS_SIDEBAR_BUILD.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnSettingsSidebarBuild = unsafe { std::mem::transmute(orig_raw) };
                return unsafe { orig(out, provider_opt, fixed_vec, scroll_vec, window, app) };
            }
            out
        },
        fallback => {
            let orig_raw = ORIG_SETTINGS_SIDEBAR_BUILD.load(Ordering::Acquire);
            if !orig_raw.is_null() {
                let orig: FnSettingsSidebarBuild = unsafe { std::mem::transmute(orig_raw) };
                unsafe { orig(out, provider_opt, fixed_vec, scroll_vec, window, app) }
            } else {
                out
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffi_guard::{MAX_PHOENIX_SHARED_STRING_LEN, MAX_VALID_USER_PTR};

    #[test]
    fn read_phoenix_shared_string_24_validates_tags_and_bounds() {
        // Inline string.
        let mut inline = [0u8; 24];
        assert!(unsafe { write_inline_shared_string_24(inline.as_mut_ptr(), "us-sunrise") });
        assert_eq!(
            unsafe { read_phoenix_shared_string_24(inline.as_ptr()) },
            Some("us-sunrise")
        );

        // Static string (tag 24).
        let text = b"phoenix-static-settings-entry";
        let mut static_buf = [0u8; 24];
        static_buf[0] = SHARED_STRING_STATIC_TAG;
        static_buf[8..16].copy_from_slice(&(text.as_ptr() as usize).to_le_bytes());
        static_buf[16..24].copy_from_slice(&text.len().to_le_bytes());
        assert_eq!(
            unsafe { read_phoenix_shared_string_24(static_buf.as_ptr()) },
            Some("phoenix-static-settings-entry")
        );

        // Arc string (tag 25).
        let arc_text = b"phoenix-arc-settings-entry";
        let mut arc_alloc = vec![0u8; 16 + arc_text.len()];
        arc_alloc[16..].copy_from_slice(arc_text);
        let mut arc_buf = [0u8; 24];
        arc_buf[0] = SHARED_STRING_ARC_TAG;
        arc_buf[8..16].copy_from_slice(&(arc_alloc.as_ptr() as usize).to_le_bytes());
        arc_buf[16..24].copy_from_slice(&arc_text.len().to_le_bytes());
        assert_eq!(
            unsafe { read_phoenix_shared_string_24(arc_buf.as_ptr()) },
            Some("phoenix-arc-settings-entry")
        );

        // Unknown tags 26..=254 and 255 must be rejected without dereferencing bogus pointers.
        let mut bad = [0u8; 24];
        bad[8..16].copy_from_slice(&0xBEEF_CAFEusize.to_le_bytes());
        bad[16..24].copy_from_slice(&32usize.to_le_bytes());
        for tag in 26u8..=255 {
            bad[0] = tag;
            assert_eq!(unsafe { read_phoenix_shared_string_24(bad.as_ptr()) }, None);
        }

        // Oversized length and out-of-range pointers rejected.
        static_buf[16..24].copy_from_slice(&(MAX_PHOENIX_SHARED_STRING_LEN + 1).to_le_bytes());
        assert_eq!(
            unsafe { read_phoenix_shared_string_24(static_buf.as_ptr()) },
            None
        );
        assert_eq!(
            unsafe { read_phoenix_shared_string_24(std::ptr::null()) },
            None
        );
        assert_eq!(
            unsafe { read_phoenix_shared_string_24((MAX_VALID_USER_PTR + 1) as *const u8) },
            None
        );
    }
}
