use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use sunrise_abi::{
    AlignValue, DisplayValue, JustifyValue, LengthValue, LocatorTable, OFF_CLICKABLE_NO_DRAG,
    OFF_CLICKABLE_ON_CLICK, OFF_CLICKABLE_SIZE, OFF_TITLE_BAR_UPDATE_ICON, PositionValue,
    RVA_CLICKABLE_INTO_ANY, RVA_CLICKABLE_OCCLUDE, RVA_CLICKABLE_PUSH_CHILD,
    RVA_TITLE_BAR_UPDATE_STATE, TaffyPatch, VisualStylePatch,
};

use crate::assets::{IconHalf, half_icon_path};
use crate::chatbar::{FnIconButtonClick4, RC_PINNED_SENTINEL};
use crate::dom_mutations::{DRAWABLE_DIV_INNER_OFFSET, read_div_children};
use crate::seams::{global_seam_coordinator, srgba_to_hsla};
use crate::settings_nav::SHARED_STRING_ARC_TAG;
use crate::settings_shell::{
    PhoenixSharedString24, invalidate_phoenix_window, make_phoenix_shared_string_24,
};
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, VNodeMaterializer, global_materializer,
    patch_div_style_with, push_child_into_phoenix_div,
};
use crate::title_bar_buttons::{add_plugin_buttons, has_title_bar_buttons};

const MAX_CLICKABLE_SIZE: usize = 0x800;
const DISCORD_BUTTON: &[u8] = b"update";
const SUNRISE_BUTTON: &str = "sunrise-update";
const ICON_PATH: &str = "icons/Download.svg";
const ICON_SHARE: f32 = 75.0;
const DISCORD_READY: u8 = 1;
const SOLID_COLOR: usize = 1;
const MEDIUM_BUTTON: usize = 2;
const SUNRISE_ORANGE: [u8; 4] = [0xFF, 0x8A, 0x3D, 0xFF];

type FnTitleBar = unsafe extern "C" fn(
    out: *mut c_void,
    view: *mut c_void,
    flags: usize,
    window: *mut c_void,
    cx: *mut *mut c_void,
) -> *mut c_void;
pub(crate) type FnTitleBarButton = unsafe extern "C" fn(
    out: *mut c_void,
    id: *const u8,
    id_len: usize,
    icon: usize,
    tooltip: *mut PhoenixSharedString24,
    selected: usize,
    disabled: usize,
    color_type: usize,
    color: usize,
    offset_type: usize,
    offset: usize,
    badge: usize,
    size: usize,
    custom_size: usize,
    app: *mut c_void,
) -> *mut c_void;
type FnUpdateState = unsafe extern "C" fn(app: *mut c_void) -> u8;
type FnOcclude = unsafe extern "C" fn(out: *mut Clickable, button: *mut Clickable) -> *mut c_void;
type FnClickableIntoAny = unsafe extern "C" fn(
    out: *mut PhoenixAnyElement,
    button: *mut Clickable,
    location: *const SourceLocation,
) -> *mut c_void;
type FnClickablePushChild =
    unsafe extern "C" fn(button: *mut c_void, child: *mut PhoenixAnyElement) -> *mut c_void;

#[repr(C, align(16))]
struct Clickable([u8; MAX_CLICKABLE_SIZE]);

#[repr(C)]
pub(crate) struct SourceLocation {
    pub file: &'static str,
    pub line: u32,
    pub column: u32,
}

#[repr(C)]
pub(crate) struct ClickVtable {
    pub drop_in_place: unsafe extern "C" fn(*mut c_void),
    pub size: usize,
    pub align: usize,
    pub call_once: FnIconButtonClick4,
    pub call_mut: FnIconButtonClick4,
    pub call: FnIconButtonClick4,
}

#[repr(C)]
pub(crate) struct ClickCounters {
    pub strong: AtomicUsize,
    pub weak: AtomicUsize,
}

static LOCATION: SourceLocation = SourceLocation {
    file: "title_bar.rs",
    line: 1,
    column: 1,
};
static CLICK_COUNTERS: ClickCounters = ClickCounters {
    strong: AtomicUsize::new(RC_PINNED_SENTINEL),
    weak: AtomicUsize::new(RC_PINNED_SENTINEL),
};
static CLICK_VTABLE: ClickVtable = ClickVtable {
    drop_in_place: drop_nothing,
    size: 0,
    align: 8,
    call_once: sunrise_update_clicked,
    call_mut: sunrise_update_clicked,
    call: sunrise_update_clicked,
};

#[derive(Clone, Copy)]
pub(crate) struct Bindings {
    update_state: FnUpdateState,
    occlude: FnOcclude,
    into_any: FnClickableIntoAny,
    push_child: FnClickablePushChild,
    on_click_off: usize,
    no_drag_off: usize,
    pub icon: usize,
}

type UpdateCallback = Arc<dyn Fn() + Send + Sync>;

static BINDINGS: OnceLock<Bindings> = OnceLock::new();
static ORIG_TITLE_BAR: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_TITLE_BAR_BUTTON: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static UPDATE_READY: AtomicBool = AtomicBool::new(false);
static DIV_VTABLE: OnceLock<usize> = OnceLock::new();
static ON_UPDATE: Mutex<Option<UpdateCallback>> = Mutex::new(None);

pub fn title_bar_hook_target() -> *const c_void {
    sunrise_title_bar_detour as *const c_void
}

pub fn title_bar_button_hook_target() -> *const c_void {
    sunrise_title_bar_button_detour as *const c_void
}

pub fn install_title_bar_orig_ptr(orig: *mut c_void) {
    ORIG_TITLE_BAR.store(orig, Ordering::Release);
}

pub fn install_title_bar_button_orig_ptr(orig: *mut c_void) {
    ORIG_TITLE_BAR_BUTTON.store(orig, Ordering::Release);
}

pub fn install_title_bar_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) {
    let function = |key: &str| {
        let rva = locators.rva(key).filter(|rva| *rva > 0)?;
        Some(wrap(module_base.saturating_add(rva as usize)))
    };
    let offset = |key: &str| locators.offset(key).filter(|off| *off < MAX_CLICKABLE_SIZE);
    let (Some(update_state), Some(occlude), Some(into_any), Some(push_child)) = (
        function(RVA_TITLE_BAR_UPDATE_STATE),
        function(RVA_CLICKABLE_OCCLUDE),
        function(RVA_CLICKABLE_INTO_ANY),
        function(RVA_CLICKABLE_PUSH_CHILD),
    ) else {
        return;
    };
    let (Some(_), Some(on_click_off), Some(no_drag_off), Some(icon)) = (
        offset(OFF_CLICKABLE_SIZE),
        offset(OFF_CLICKABLE_ON_CLICK),
        offset(OFF_CLICKABLE_NO_DRAG),
        locators.offset(OFF_TITLE_BAR_UPDATE_ICON),
    ) else {
        return;
    };
    let _ = BINDINGS.set(unsafe {
        Bindings {
            update_state: std::mem::transmute::<usize, FnUpdateState>(update_state),
            occlude: std::mem::transmute::<usize, FnOcclude>(occlude),
            into_any: std::mem::transmute::<usize, FnClickableIntoAny>(into_any),
            push_child: std::mem::transmute::<usize, FnClickablePushChild>(push_child),
            on_click_off,
            no_drag_off,
            icon,
        }
    });
}

pub fn set_update_ready(is_ready: bool) {
    if UPDATE_READY.swap(is_ready, Ordering::AcqRel) != is_ready {
        invalidate_phoenix_window();
    }
}

pub fn is_update_ready() -> bool {
    UPDATE_READY.load(Ordering::Acquire)
}

pub fn register_update_callback(callback: impl Fn() + Send + Sync + 'static) {
    *ON_UPDATE.lock() = Some(Arc::new(callback));
}

pub(crate) unsafe extern "C" fn drop_nothing(_data: *mut c_void) {}

unsafe extern "C" fn sunrise_update_clicked(
    _data: *mut c_void,
    _event: *mut c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    let callback = ON_UPDATE.lock().clone();
    if let Some(update) = callback {
        update();
    }
}

fn title_bar_button() -> Option<FnTitleBarButton> {
    let orig = ORIG_TITLE_BAR_BUTTON.load(Ordering::Acquire);
    (!orig.is_null()).then(|| unsafe { std::mem::transmute::<*mut c_void, FnTitleBarButton>(orig) })
}

pub unsafe extern "C" fn sunrise_title_bar_detour(
    out: *mut c_void,
    view: *mut c_void,
    flags: usize,
    window: *mut c_void,
    cx: *mut *mut c_void,
) -> *mut c_void {
    let orig = ORIG_TITLE_BAR.load(Ordering::Acquire);
    if orig.is_null() {
        return out;
    }
    let orig: FnTitleBar = unsafe { std::mem::transmute(orig) };
    let returned = unsafe { orig(out, view, flags, window, cx) };
    if is_update_ready() || has_title_bar_buttons() {
        unsafe { add_sunrise_buttons(&mut *out.cast(), *cx) };
    }
    returned
}

unsafe fn add_sunrise_buttons(title_bar: &mut [u8; PHOENIX_DIV_SIZE], app: *mut c_void) {
    let (Some(bindings), Some(build), Some(materializer)) =
        (BINDINGS.get(), title_bar_button(), global_materializer())
    else {
        return;
    };
    let Some(group) = (unsafe { find_button_group(&materializer, title_bar) }) else {
        return;
    };
    unsafe { add_plugin_buttons(bindings, build, &materializer, group, app) };
    if !is_update_ready() || unsafe { (bindings.update_state)(app) } == DISCORD_READY {
        return;
    }
    let button = unsafe { build_update_button(bindings, build, app) };
    if push_child_into_phoenix_div(materializer.host().as_ref(), group, button).is_err() {
        materializer.release_element(button);
    }
}

unsafe fn find_button_group<'a>(
    materializer: &VNodeMaterializer,
    title_bar: &'a [u8; PHOENIX_DIV_SIZE],
) -> Option<&'a mut [u8; PHOENIX_DIV_SIZE]> {
    let host = materializer.host().as_ref();
    let kids = read_div_children(host, title_bar);
    let div_vtable = *DIV_VTABLE.get_or_init(|| {
        let mut div = [0u8; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut div);
        let element = host.gpui_div_into_any(&mut div);
        materializer.release_element(element);
        element.vtable_ptr
    });
    let group = kids.last().filter(|kid| kid.vtable_ptr == div_vtable)?;
    let group = group.element_ptr + DRAWABLE_DIV_INNER_OFFSET;
    Some(unsafe { &mut *(group as *mut [u8; PHOENIX_DIV_SIZE]) })
}

unsafe fn build_update_button(
    bindings: &Bindings,
    build: FnTitleBarButton,
    app: *mut c_void,
) -> PhoenixAnyElement {
    let look = ButtonLook {
        id: SUNRISE_BUTTON,
        icon: bindings.icon,
        tooltip: make_phoenix_shared_string_24("Update Sunrise"),
        is_selected: false,
        color: Some(SUNRISE_ORANGE),
        cover: None,
    };
    let on_click = [
        &raw const CLICK_COUNTERS as usize,
        &raw const CLICK_VTABLE as usize,
    ];
    unsafe { build_button(bindings, build, look, on_click, app) }
}

pub(crate) struct ButtonLook {
    pub id: &'static str,
    pub icon: usize,
    pub tooltip: PhoenixSharedString24,
    pub is_selected: bool,
    pub color: Option<[u8; 4]>,
    pub cover: Option<PhoenixAnyElement>,
}

pub(crate) unsafe fn build_button(
    bindings: &Bindings,
    build: FnTitleBarButton,
    look: ButtonLook,
    on_click: [usize; 2],
    app: *mut c_void,
) -> PhoenixAnyElement {
    let mut tooltip = look.tooltip;
    let mut built = Clickable([0; MAX_CLICKABLE_SIZE]);
    let mut button = Clickable([0; MAX_CLICKABLE_SIZE]);
    let mut element = PhoenixAnyElement::empty();
    let (color_type, color) = look.color.map_or((0, 0), |color| {
        (SOLID_COLOR, u32::from_be_bytes(color) as usize)
    });
    unsafe {
        build(
            (&raw mut built).cast(),
            look.id.as_ptr(),
            look.id.len(),
            look.icon,
            &mut tooltip,
            usize::from(look.is_selected),
            0,
            color_type,
            color,
            0,
            0,
            0,
            MEDIUM_BUTTON,
            0,
            app,
        );
        if let Some(mut cover) = look.cover {
            (bindings.push_child)((&raw mut built).cast(), &mut cover);
        }
        (bindings.occlude)(&mut button, &mut built);
        button.0[bindings.no_drag_off] = 1;
        let click_slot = button.0.as_mut_ptr().add(bindings.on_click_off);
        click_slot.cast::<[usize; 2]>().write_unaligned(on_click);
        (bindings.into_any)(&mut element, &mut button, &LOCATION);
    }
    element
}

pub unsafe extern "C" fn sunrise_title_bar_button_detour(
    out: *mut c_void,
    id: *const u8,
    id_len: usize,
    icon: usize,
    tooltip: *mut PhoenixSharedString24,
    selected: usize,
    disabled: usize,
    color_type: usize,
    color: usize,
    offset_type: usize,
    offset: usize,
    badge: usize,
    size: usize,
    custom_size: usize,
    app: *mut c_void,
) -> *mut c_void {
    let Some(build) = title_bar_button() else {
        return out;
    };
    let build_with = |color: usize| unsafe {
        build(
            out,
            id,
            id_len,
            icon,
            tooltip,
            selected,
            disabled,
            color_type,
            color,
            offset_type,
            offset,
            badge,
            size,
            custom_size,
            app,
        )
    };
    let shared = BINDINGS.get().filter(|bindings| {
        is_update_ready()
            && !id.is_null()
            && id_len == DISCORD_BUTTON.len()
            && unsafe { std::slice::from_raw_parts(id, id_len) } == DISCORD_BUTTON
            && unsafe { (bindings.update_state)(app) } == DISCORD_READY
    });
    let Some(bindings) = shared else {
        return build_with(color);
    };
    let green = (color as u32).to_be_bytes();
    let Some([left, right]) = build_icon_halves(green) else {
        return build_with(color);
    };
    if let Some(materializer) = global_materializer() {
        unsafe { replace_tooltip(materializer.host().as_ref(), tooltip) };
    }
    let returned = build_with(0);
    for mut half in [left, right] {
        unsafe { (bindings.push_child)(out, &mut half) };
    }
    returned
}

unsafe fn replace_tooltip(host: &dyn PhoenixHostOps, tooltip: *mut PhoenixSharedString24) {
    if tooltip.is_null() || !tooltip.is_aligned() {
        return;
    }
    let new = make_phoenix_shared_string_24("Update Discord and Sunrise");
    let old = unsafe { tooltip.replace(new) }.0;
    if old[0] != SHARED_STRING_ARC_TAG {
        return;
    }
    let word = |at: usize| usize::from_le_bytes(old[at..at + 8].try_into().unwrap());
    let (text, len) = (word(8) as *mut u8, word(16));
    let counters_ptr = text.cast::<ClickCounters>();
    if counters_ptr.is_null() || !counters_ptr.is_aligned() {
        return;
    }
    let counters = unsafe { &*counters_ptr };
    if counters.strong.fetch_sub(1, Ordering::AcqRel) == 1
        && counters.weak.fetch_sub(1, Ordering::AcqRel) == 1
    {
        if let Some(size) = 16usize
            .checked_add(len)
            .and_then(|total| total.checked_next_multiple_of(8))
        {
            host.tracking_dealloc(text, size, 8);
        }
    }
}

fn build_icon_halves(green: [u8; 4]) -> Option<[PhoenixAnyElement; 2]> {
    let materializer = global_materializer()?;
    let left = build_icon_half(materializer.host().as_ref(), IconHalf::Left, green)?;
    let right = build_icon_half(materializer.host().as_ref(), IconHalf::Right, SUNRISE_ORANGE);
    if right.is_none() {
        materializer.release_element(left);
    }
    Some([left, right?])
}

fn build_icon_half(
    host: &dyn PhoenixHostOps,
    half: IconHalf,
    color: [u8; 4],
) -> Option<PhoenixAnyElement> {
    build_icon_cover(host, &half_icon_path(ICON_PATH, half), color)
}

pub(crate) fn build_icon_cover(
    host: &dyn PhoenixHostOps,
    path: &str,
    color: [u8; 4],
) -> Option<PhoenixAnyElement> {
    let seams = global_seam_coordinator()?;
    let icon = host.gpui_svg_into_any(
        path,
        LengthValue::Percent(ICON_SHARE),
        srgba_to_hsla(color),
    )?;
    let mut cover = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut cover);
    patch_div_style_with(
        host,
        &mut cover,
        &seams.style_patcher.read(),
        &seams.theme_tokens.read(),
        &TaffyPatch {
            display: Some(DisplayValue::Flex),
            position: Some(PositionValue::Absolute),
            align_items: Some(AlignValue::Center),
            justify_content: Some(JustifyValue::Center),
            inset: Some([Some(LengthValue::Px(0.0)); 4]),
            ..Default::default()
        },
        &VisualStylePatch::default(),
        None,
    );
    let _ = push_child_into_phoenix_div(host, &mut cover, icon);
    Some(host.gpui_div_into_any(&mut cover))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings_nav::read_phoenix_shared_string_24;
    use crate::settings_shell::make_counted_shared_string_24;
    use crate::splicer::SimulatedPhoenixHostOps;

    #[test]
    fn the_replaced_tooltip_gives_its_text_back() {
        let host = SimulatedPhoenixHostOps::new(64);
        let text = "a tooltip that is too long to be stored inline";
        let kept = make_counted_shared_string_24(text);
        let counters = usize::from_le_bytes(kept.0[8..16].try_into().unwrap());
        let strong = unsafe { &(*(counters as *const ClickCounters)).strong };
        let mut tooltip = make_counted_shared_string_24(text);
        let before = strong.load(Ordering::Acquire);
        unsafe { replace_tooltip(&host, &mut tooltip) };
        assert_eq!(strong.load(Ordering::Acquire), before - 1);
        assert_eq!(
            unsafe { read_phoenix_shared_string_24(tooltip.0.as_ptr()) },
            Some("Update Discord and Sunrise")
        );
    }

    #[test]
    fn replace_tooltip_ignores_null_and_misaligned_tooltip_pointers() {
        let host = SimulatedPhoenixHostOps::new(64);
        unsafe { replace_tooltip(&host, std::ptr::null_mut()) };

        let mut buf = [0u64; 5];
        let misaligned = unsafe { (buf.as_mut_ptr() as *mut u8).add(1) } as *mut PhoenixSharedString24;
        assert!(!misaligned.is_aligned());
        unsafe { replace_tooltip(&host, misaligned) };
        assert_eq!(buf, [0u64; 5]);
        assert_eq!(host.read_live_bytes(), 0);
    }

    #[test]
    fn replace_tooltip_ignores_null_and_misaligned_arc_text_pointers() {
        let host = SimulatedPhoenixHostOps::new(64);
        for bad_ptr in [0usize, 0x10001usize] {
            let mut raw = [0u8; 24];
            raw[0] = SHARED_STRING_ARC_TAG;
            raw[8..16].copy_from_slice(&bad_ptr.to_le_bytes());
            raw[16..24].copy_from_slice(&32usize.to_le_bytes());
            let mut tooltip = PhoenixSharedString24(raw);
            unsafe { replace_tooltip(&host, &mut tooltip) };
            assert_eq!(
                unsafe { read_phoenix_shared_string_24(tooltip.0.as_ptr()) },
                Some("Update Discord and Sunrise")
            );
            assert_eq!(host.read_live_bytes(), 0);
        }
    }

    #[test]
    fn replace_tooltip_skips_dealloc_when_length_overflows() {
        let host = SimulatedPhoenixHostOps::new(64);
        for bad_len in [usize::MAX - 10, usize::MAX - 16] {
            let counters = ClickCounters {
                strong: AtomicUsize::new(1),
                weak: AtomicUsize::new(1),
            };
            let mut raw = [0u8; 24];
            raw[0] = SHARED_STRING_ARC_TAG;
            raw[8..16].copy_from_slice(&((&counters as *const ClickCounters) as usize).to_le_bytes());
            raw[16..24].copy_from_slice(&bad_len.to_le_bytes());
            let mut tooltip = PhoenixSharedString24(raw);

            unsafe { replace_tooltip(&host, &mut tooltip) };

            assert_eq!(counters.strong.load(Ordering::Acquire), 0);
            assert_eq!(counters.weak.load(Ordering::Acquire), 0);
            assert_eq!(
                unsafe { read_phoenix_shared_string_24(tooltip.0.as_ptr()) },
                Some("Update Discord and Sunrise")
            );
            assert_eq!(host.read_live_bytes(), 0);
        }
    }
}
