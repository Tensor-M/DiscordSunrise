use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use sunrise_abi::{HandlerId, LocatorTable, RVA_ICON_TABLE, TitleBarButtonSpec, UiEvent};

use crate::chatbar::RC_PINNED_SENTINEL;
use crate::dom_mutations::insert_child_into_phoenix_div;
use crate::ffi_guard;
use crate::interaction::emit_owned_ui_event;
use crate::seams::global_seam_coordinator;
use crate::settings_shell::{invalidate_phoenix_window, make_counted_shared_string_24};
use crate::splicer::{PHOENIX_DIV_SIZE, PhoenixAnyElement, VNodeMaterializer};
use crate::title_bar::{
    Bindings, ButtonLook, ClickCounters, ClickVtable, FnTitleBarButton, build_button,
    build_icon_cover, drop_nothing,
};
use crate::wndproc::{post_ui_thread_task_after, subclassed_hwnd};

const MAX_ICONS: usize = 4096;
const MAX_ICON_PATH: usize = 256;
const ICON_SIZE: usize = 80;
const ICON_VARIANTS: usize = 0x10;
const VARIANT_PATH: usize = 0x18;
const INVISIBLE: [u8; 4] = [0; 4];
const CLICK_TIME: Duration = Duration::from_millis(50);

static BUTTONS: RwLock<Vec<TitleBarButtonSpec>> = RwLock::new(Vec::new());
static HAS_BUTTONS: AtomicBool = AtomicBool::new(false);
static CLICKED: AtomicPtr<ClickTarget> = AtomicPtr::new(std::ptr::null_mut());
static MOUSE_DOWNS: AtomicU64 = AtomicU64::new(0);
static LISTENER_CALLS: AtomicU64 = AtomicU64::new(0);
static SENT_CLICKS: AtomicU64 = AtomicU64::new(0);
static ICON_TABLE: AtomicUsize = AtomicUsize::new(0);
static ICONS: OnceLock<FxHashMap<String, usize>> = OnceLock::new();
static CLICK_TARGETS: Mutex<Vec<&'static ClickTarget>> = Mutex::new(Vec::new());

static CLICK_VTABLE: ClickVtable = ClickVtable {
    drop_in_place: drop_nothing,
    size: size_of::<ButtonName>(),
    align: align_of::<ButtonName>(),
    call_once: button_clicked,
    call_mut: button_clicked,
    call: button_clicked,
};

#[repr(C)]
struct ButtonName {
    plugin_id: String,
    button_id: String,
    element_id: String,
}

#[repr(C)]
struct ClickTarget {
    counters: ClickCounters,
    name: ButtonName,
}

pub fn title_bar_clicks() -> [u64; 3] {
    [&MOUSE_DOWNS, &LISTENER_CALLS, &SENT_CLICKS].map(|count| count.load(Ordering::Relaxed))
}

pub fn has_title_bar_buttons() -> bool {
    HAS_BUTTONS.load(Ordering::Relaxed)
}

pub fn title_bar_buttons() -> Vec<TitleBarButtonSpec> {
    BUTTONS.read().clone()
}

pub fn upsert_title_bar_button(button: TitleBarButtonSpec) {
    change_buttons(|buttons| {
        let same = buttons.iter().position(|old| {
            old.plugin_id == button.plugin_id && old.button_id == button.button_id
        });
        match same {
            Some(at) => buttons[at] = button,
            None => buttons.push(button),
        }
    });
}

pub fn remove_title_bar_button(plugin_id: &str, button_id: &str) {
    change_buttons(|buttons| {
        buttons.retain(|old| old.plugin_id != plugin_id || old.button_id != button_id);
    });
}

pub fn clear_title_bar_buttons(plugin_id: &str) {
    change_buttons(|buttons| buttons.retain(|old| old.plugin_id != plugin_id));
}

fn change_buttons(change: impl FnOnce(&mut Vec<TitleBarButtonSpec>)) {
    let mut buttons = BUTTONS.write();
    let before = buttons.clone();
    change(&mut buttons);
    HAS_BUTTONS.store(!buttons.is_empty(), Ordering::Relaxed);
    let has_changed = *buttons != before;
    drop(buttons);
    if has_changed {
        invalidate_phoenix_window();
    }
}

pub fn install_icon_table_from_locators(module_base: usize, locators: &LocatorTable) {
    if let Some(rva) = locators.rva(RVA_ICON_TABLE).filter(|rva| *rva > 0) {
        ICON_TABLE.store(module_base.saturating_add(rva as usize), Ordering::Release);
    }
}

pub fn discord_icon(path: &str) -> Option<usize> {
    let table = ICON_TABLE.load(Ordering::Acquire);
    if table == 0 {
        return None;
    }
    let icons = ICONS.get_or_init(|| unsafe { read_icons(table) });
    icons.get(path).copied()
}

unsafe fn read_icons(table: usize) -> FxHashMap<String, usize> {
    unsafe {
        let Some(list) = ffi_guard::checked_read_at::<usize>(table, 0) else {
            return FxHashMap::default();
        };
        let Some([icons, len]) = ffi_guard::checked_read_at::<[usize; 2]>(list, 0) else {
            return FxHashMap::default();
        };
        if !ffi_guard::is_valid_user_addr(icons) {
            return FxHashMap::default();
        }
        (0..len.min(MAX_ICONS))
            .filter_map(|icon| {
                let entry = icons.checked_add(icon.checked_mul(ICON_SIZE)?)?;
                let [variants, count] =
                    ffi_guard::checked_read_at::<[usize; 2]>(entry, ICON_VARIANTS)?;
                if count == 0 {
                    return None;
                }
                let [path, path_len] =
                    ffi_guard::checked_read_at::<[usize; 2]>(variants, VARIANT_PATH)?;
                let bytes =
                    ffi_guard::bounded_raw_slice(path as *const u8, path_len, MAX_ICON_PATH)?;
                Some((std::str::from_utf8(bytes).ok()?.to_owned(), icon))
            })
            .collect()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ButtonIcon {
    Discord(usize),
    Svg(String),
}

fn button_icon(button: &TitleBarButtonSpec, find: impl Fn(&str) -> Option<usize>) -> ButtonIcon {
    let (active_id, active_path) = if button.active {
        (button.active_icon_id, button.active_svg_asset_path.as_ref())
    } else {
        (None, None)
    };
    let own_path = || button.svg_asset_path.as_ref().filter(|_| active_id.is_none());
    match active_path.or_else(own_path).filter(|path| !path.is_empty()) {
        Some(path) => {
            find(path).map_or_else(|| ButtonIcon::Svg(path.clone()), ButtonIcon::Discord)
        }
        None => ButtonIcon::Discord(active_id.unwrap_or(button.icon_id).into()),
    }
}

pub(crate) unsafe fn add_plugin_buttons(
    bindings: &Bindings,
    build: FnTitleBarButton,
    materializer: &VNodeMaterializer,
    group: &mut [u8; PHOENIX_DIV_SIZE],
    app: *mut c_void,
) {
    if !has_title_bar_buttons() {
        return;
    }
    let host = materializer.host().as_ref();
    for (at, button) in title_bar_buttons().iter().enumerate() {
        let Some(element) = (unsafe { build_plugin_button(bindings, build, materializer, button, app) })
        else {
            continue;
        };
        if insert_child_into_phoenix_div(host, group, at, element).is_err() {
            materializer.release_element(element);
        }
    }
}

unsafe fn build_plugin_button(
    bindings: &Bindings,
    build: FnTitleBarButton,
    materializer: &VNodeMaterializer,
    button: &TitleBarButtonSpec,
    app: *mut c_void,
) -> Option<PhoenixAnyElement> {
    let target = click_target(&button.plugin_id, &button.button_id);
    let seams = global_seam_coordinator()?;
    let (danger, normal, selected) = {
        let tokens = seams.theme_tokens.read();
        (tokens.status_danger, tokens.interactive_normal, tokens.interactive_hover)
    };
    let (icon, color, cover) = match button_icon(button, discord_icon) {
        ButtonIcon::Discord(icon) => (icon, button.danger.then_some(danger), None),
        ButtonIcon::Svg(path) => {
            let color = match (button.danger, button.active) {
                (true, _) => danger,
                (false, true) => selected,
                (false, false) => normal,
            };
            let cover = build_icon_cover(materializer.host().as_ref(), &path, color)?;
            (bindings.icon, Some(INVISIBLE), Some(cover))
        }
    };
    let look = ButtonLook {
        id: &target.name.element_id,
        icon,
        tooltip: make_counted_shared_string_24(&button.tooltip),
        is_selected: button.active,
        color,
        cover,
    };
    let on_click = [
        &raw const target.counters as usize,
        &raw const CLICK_VTABLE as usize,
    ];
    Some(unsafe { build_button(bindings, build, look, on_click, app) })
}

fn click_target(plugin_id: &str, button_id: &str) -> &'static ClickTarget {
    let mut targets = CLICK_TARGETS.lock();
    let known = targets
        .iter()
        .find(|target| target.name.plugin_id == plugin_id && target.name.button_id == button_id);
    if let Some(target) = known {
        return target;
    }
    let target = Box::leak(Box::new(ClickTarget {
        counters: ClickCounters {
            strong: AtomicUsize::new(RC_PINNED_SENTINEL),
            weak: AtomicUsize::new(RC_PINNED_SENTINEL),
        },
        name: ButtonName {
            plugin_id: plugin_id.to_owned(),
            button_id: button_id.to_owned(),
            element_id: format!("sunrise-title-bar-{plugin_id}-{button_id}"),
        },
    }));
    targets.push(target);
    target
}

fn is_valid_button_name_ptr(ptr: *const c_void) -> bool {
    if !ffi_guard::is_valid_user_ptr(ptr) {
        return false;
    }
    let addr = ptr as usize;
    if !addr.is_multiple_of(align_of::<ButtonName>()) {
        return false;
    }
    let size = size_of::<ButtonName>();
    if size > 0 {
        let Some(end) = addr.checked_add(size - 1) else {
            return false;
        };
        if !ffi_guard::is_valid_user_addr(end) {
            return false;
        }
    }
    true
}

unsafe extern "C" fn button_clicked(
    name: *mut c_void,
    _event: *mut c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "button_clicked",
        {
            if !is_valid_button_name_ptr(name) {
                return;
            }
            LISTENER_CALLS.fetch_add(1, Ordering::Relaxed);
            let name = unsafe { &*name.cast::<ButtonName>() };
            click_title_bar_button(&name.plugin_id, &name.button_id);
        },
        fallback => (),
    )
}

pub fn click_title_bar_button(plugin_id: &str, button_id: &str) -> bool {
    let target = click_target(plugin_id, button_id);
    CLICKED.store(std::ptr::from_ref(target).cast_mut(), Ordering::Release);
    let handler = BUTTONS
        .read()
        .iter()
        .find(|button| button.plugin_id == plugin_id && button.button_id == button_id)
        .map(|button| button.handler_id);
    let Some(handler) = handler else {
        return false;
    };
    SENT_CLICKS.fetch_add(1, Ordering::Relaxed);
    emit_owned_ui_event(Some(plugin_id), handler, None, None, UiEvent::Click);
    true
}

pub(crate) fn note_mouse_button(is_down: bool) {
    if !has_title_bar_buttons() {
        return;
    }
    if is_down {
        MOUSE_DOWNS.fetch_add(1, Ordering::Relaxed);
        CLICKED.store(std::ptr::null_mut(), Ordering::Release);
    } else if let Some(hwnd) = subclassed_hwnd().filter(|_| !handlers_outside(None).is_empty()) {
        post_ui_thread_task_after(hwnd, CLICK_TIME, |_| {
            let clicked = unsafe { CLICKED.load(Ordering::Acquire).as_ref() };
            for (plugin_id, handler) in handlers_outside(clicked.map(|target| &target.name)) {
                emit_owned_ui_event(Some(&plugin_id), handler, None, None, UiEvent::Dismiss);
            }
        });
    }
}

fn handlers_outside(clicked: Option<&ButtonName>) -> Vec<(String, HandlerId)> {
    let is_clicked = |button: &&TitleBarButtonSpec| {
        clicked.is_some_and(|name| {
            name.plugin_id == button.plugin_id && name.button_id == button.button_id
        })
    };
    let buttons = BUTTONS.read();
    let others = buttons.iter().filter(|button| !is_clicked(button));
    others
        .filter_map(|button| Some((button.plugin_id.clone(), button.outside_handler_id?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button(plugin_id: &str) -> TitleBarButtonSpec {
        TitleBarButtonSpec {
            button_id: "a".to_owned(),
            plugin_id: plugin_id.to_owned(),
            tooltip: "Tooltip".to_owned(),
            icon_id: 7,
            active_icon_id: None,
            svg_asset_path: None,
            active_svg_asset_path: None,
            active: false,
            danger: false,
            handler_id: 0,
            outside_handler_id: None,
        }
    }

    #[test]
    fn a_path_of_a_discord_icon_becomes_its_number() {
        let find = |path: &str| (path == "icons/Inbox.svg").then_some(367);
        let mut spec = button("icons");
        assert_eq!(button_icon(&spec, find), ButtonIcon::Discord(7));
        spec.svg_asset_path = Some("icons/Inbox.svg".to_owned());
        assert_eq!(button_icon(&spec, find), ButtonIcon::Discord(367));
        spec.svg_asset_path = Some("sunrise/icons/x/a.svg".to_owned());
        assert_eq!(button_icon(&spec, find), ButtonIcon::Svg("sunrise/icons/x/a.svg".to_owned()));
        spec.active_icon_id = Some(9);
        assert_eq!(button_icon(&spec, find), ButtonIcon::Svg("sunrise/icons/x/a.svg".to_owned()));
        spec.active = true;
        assert_eq!(button_icon(&spec, find), ButtonIcon::Discord(9));
        spec.active_svg_asset_path = Some("icons/Inbox.svg".to_owned());
        assert_eq!(button_icon(&spec, find), ButtonIcon::Discord(367));
    }

    #[test]
    fn the_icon_list_is_read_by_path() {
        #[repr(C)]
        struct Variant([usize; 3], &'static str);
        #[repr(C)]
        struct Icon([usize; 2], *const Variant, usize, [usize; 6]);
        let first = Variant([0; 3], "icons/A.svg");
        let second = Variant([0; 3], "icons/B.svg");
        let icons = [
            Icon([0; 2], &first, 1, [0; 6]),
            Icon([0; 2], std::ptr::null(), 0, [0; 6]),
            Icon([0; 2], &second, 1, [0; 6]),
        ];
        assert_eq!(size_of::<Icon>(), ICON_SIZE);
        let list = [icons.as_ptr() as usize, icons.len()];
        let table = list.as_ptr();
        let found = unsafe { read_icons(&raw const table as usize) };
        assert_eq!(found.get("icons/A.svg"), Some(&0));
        assert_eq!(found.get("icons/B.svg"), Some(&2));
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn discord_can_call_the_listener_it_was_given() {
        let target = click_target("listener", "a");
        assert!(std::ptr::eq(target, click_target("listener", "a")));
        let start = &raw const target.counters as usize;
        let header = (CLICK_VTABLE.align - 1) & !0xF;
        assert_eq!(start + header + 0x10, &raw const target.name as usize);
        assert_eq!(target.name.element_id, "sunrise-title-bar-listener-a");

        upsert_title_bar_button(button("listener"));
        let calls = title_bar_clicks()[1];
        let (nothing, data) = (std::ptr::null_mut(), start + header + 0x10);
        unsafe { (CLICK_VTABLE.call)(data as *mut c_void, nothing, nothing, nothing) };
        assert!(title_bar_clicks()[1] > calls);
        assert!(std::ptr::eq(CLICKED.load(Ordering::Acquire), target));
        clear_title_bar_buttons("listener");
        assert!(!click_title_bar_button("listener", "a"));
    }

    #[test]
    fn a_click_is_outside_of_every_button_but_the_clicked_one() {
        let waiting = |plugin_id: &str, handler| TitleBarButtonSpec {
            outside_handler_id: Some(handler),
            ..button(plugin_id)
        };
        upsert_title_bar_button(waiting("outside-1", 71));
        upsert_title_bar_button(waiting("outside-2", 72));
        let (first, second) = (("outside-1".to_owned(), 71), ("outside-2".to_owned(), 72));
        assert_eq!(handlers_outside(None), [first, second.clone()]);
        let clicked = click_target("outside-1", "a");
        assert_eq!(handlers_outside(Some(&clicked.name)), [second]);
        clear_title_bar_buttons("outside-1");
        clear_title_bar_buttons("outside-2");
    }

    #[test]
    fn a_plugin_only_changes_its_own_buttons() {
        let mine = || {
            let is_mine = |button: &TitleBarButtonSpec| button.plugin_id.starts_with("own-");
            title_bar_buttons().into_iter().filter(is_mine).collect::<Vec<_>>()
        };
        upsert_title_bar_button(button("own-1"));
        upsert_title_bar_button(button("own-2"));
        upsert_title_bar_button(TitleBarButtonSpec { danger: true, ..button("own-1") });
        assert_eq!(mine().iter().map(|b| b.danger).collect::<Vec<_>>(), [true, false]);
        remove_title_bar_button("own-2", "other");
        clear_title_bar_buttons("own-1");
        assert_eq!(mine(), [button("own-2")]);
        remove_title_bar_button("own-2", "a");
        assert_eq!(mine(), []);
    }

    #[test]
    fn read_icons_rejects_null_out_of_range_zero_len_and_oversized_entries() {
        #[repr(C)]
        struct RawVariant([usize; 3], usize, usize);
        #[repr(C)]
        struct Icon([usize; 2], *const RawVariant, usize, [usize; 6]);

        // Null and out-of-range table addresses return empty without reading.
        assert!(unsafe { read_icons(0) }.is_empty());
        assert!(unsafe { read_icons(ffi_guard::MIN_VALID_USER_PTR - 1) }.is_empty());
        assert!(unsafe { read_icons(ffi_guard::MAX_VALID_USER_PTR) }.is_empty());

        // Table pointing to an invalid list pointer returns empty.
        let invalid_list: usize = 0;
        assert!(unsafe { read_icons(&raw const invalid_list as usize) }.is_empty());

        // List pointing to an invalid icons pointer returns empty.
        let bad_icons_list = [0usize, 4];
        let bad_icons_table = bad_icons_list.as_ptr();
        assert!(unsafe { read_icons(&raw const bad_icons_table as usize) }.is_empty());

        // Mixed table: null path, zero-length path, oversized path, out-of-range path,
        // out-of-range variants pointer, and one valid entry.
        let valid_path = b"icons/Valid.svg";
        let oversized_path = vec![b'a'; MAX_ICON_PATH + 1];
        let v_null_path = RawVariant([0; 3], 0, 0);
        let v_zero_len = RawVariant([0; 3], valid_path.as_ptr() as usize, 0);
        let v_oversized =
            RawVariant([0; 3], oversized_path.as_ptr() as usize, oversized_path.len());
        let v_out_of_range = RawVariant([0; 3], ffi_guard::MAX_VALID_USER_PTR - 2, 8);
        let v_valid = RawVariant([0; 3], valid_path.as_ptr() as usize, valid_path.len());

        let icons = [
            Icon([0; 2], &v_null_path, 1, [0; 6]),
            Icon([0; 2], &v_zero_len, 1, [0; 6]),
            Icon([0; 2], &v_oversized, 1, [0; 6]),
            Icon([0; 2], &v_out_of_range, 1, [0; 6]),
            Icon([0; 2], (ffi_guard::MIN_VALID_USER_PTR - 1) as *const RawVariant, 1, [0; 6]),
            Icon([0; 2], &v_valid, 1, [0; 6]),
        ];
        assert_eq!(size_of::<Icon>(), ICON_SIZE);
        let list = [icons.as_ptr() as usize, icons.len()];
        let table = list.as_ptr();
        let found = unsafe { read_icons(&raw const table as usize) };
        assert_eq!(found.len(), 1);
        assert_eq!(found.get("icons/Valid.svg"), Some(&5));
    }

    #[test]
    fn button_clicked_ignores_null_misaligned_and_out_of_range_name_pointers() {
        let target = click_target("guard-test", "a");
        let valid_ptr = &raw const target.name as *const c_void;
        assert!(is_valid_button_name_ptr(valid_ptr));

        let misaligned_ptr = ((valid_ptr as usize) + 1) as *mut c_void;
        let low_ptr = (ffi_guard::MIN_VALID_USER_PTR - 8) as *mut c_void;
        let end_overflow_ptr =
            ((ffi_guard::MAX_VALID_USER_PTR - size_of::<ButtonName>() + 8) & !(align_of::<ButtonName>() - 1))
                as *mut c_void;

        assert!(!is_valid_button_name_ptr(std::ptr::null()));
        assert!(!is_valid_button_name_ptr(misaligned_ptr));
        assert!(!is_valid_button_name_ptr(low_ptr));
        assert!(!is_valid_button_name_ptr(end_overflow_ptr));

        let calls_before = LISTENER_CALLS.load(Ordering::Relaxed);
        let nothing = std::ptr::null_mut();
        for bad_ptr in [std::ptr::null_mut(), misaligned_ptr, low_ptr, end_overflow_ptr] {
            unsafe { button_clicked(bad_ptr, nothing, nothing, nothing) };
        }
        assert_eq!(LISTENER_CALLS.load(Ordering::Relaxed), calls_before);
    }
}
