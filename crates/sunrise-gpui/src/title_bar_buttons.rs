use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use std::time::Duration;
use sunrise_abi::{
    BridgeError, HandlerId, LocatorTable, MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN,
    PluginTitleBarButtonQuotaTracker, RVA_ICON_TABLE, TitleBarButtonSpec, UiEvent,
    validate_title_bar_button_id, validate_title_bar_button_spec,
};

use crate::chatbar::RC_PINNED_SENTINEL;
use crate::dom_mutations::insert_child_into_phoenix_div;
use crate::interaction::emit_owned_ui_event;
use crate::redraw::read_at;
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
static ICONS: OnceLock<FxHashMap<&'static str, usize>> = OnceLock::new();
static BUTTON_QUOTAS: OnceLock<Mutex<PluginTitleBarButtonQuotaTracker>> = OnceLock::new();
static CLICK_TARGETS: OnceLock<Mutex<FxHashMap<String, FxHashMap<String, &'static ClickTarget>>>> =
    OnceLock::new();

fn button_quotas() -> &'static Mutex<PluginTitleBarButtonQuotaTracker> {
    BUTTON_QUOTAS.get_or_init(|| Mutex::new(PluginTitleBarButtonQuotaTracker::new()))
}

fn click_targets() -> &'static Mutex<FxHashMap<String, FxHashMap<String, &'static ClickTarget>>> {
    CLICK_TARGETS.get_or_init(|| Mutex::new(FxHashMap::default()))
}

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

pub fn upsert_title_bar_button(button: TitleBarButtonSpec) -> Result<(), BridgeError> {
    validate_title_bar_button_spec(&button)?;
    let has_changed = {
        let mut quotas = button_quotas().lock();
        quotas.check_can_upsert(&button)?;
        let plugin_id = button.plugin_id.clone();
        let button_id = button.button_id.clone();
        let changed = mutate_buttons(|buttons| {
            let same = buttons.iter().position(|old| {
                old.plugin_id == button.plugin_id && old.button_id == button.button_id
            });
            match same {
                Some(at) => buttons[at] = button,
                None => buttons.push(button),
            }
        });
        quotas.record_upserted(&plugin_id, button_id);
        changed
    };
    if has_changed {
        invalidate_phoenix_window();
    }
    Ok(())
}

pub fn remove_title_bar_button(plugin_id: &str, button_id: &str) {
    let has_changed = {
        let mut quotas = button_quotas().lock();
        let changed = mutate_buttons(|buttons| {
            buttons.retain(|old| old.plugin_id != plugin_id || old.button_id != button_id);
        });
        quotas.record_removed(plugin_id, button_id);
        changed
    };
    if has_changed {
        invalidate_phoenix_window();
    }
}

pub fn clear_title_bar_buttons(plugin_id: &str) {
    let has_changed = {
        let mut quotas = button_quotas().lock();
        let changed = mutate_buttons(|buttons| buttons.retain(|old| old.plugin_id != plugin_id));
        quotas.clear_active(plugin_id);
        changed
    };
    if has_changed {
        invalidate_phoenix_window();
    }
}

fn mutate_buttons(change: impl FnOnce(&mut Vec<TitleBarButtonSpec>)) -> bool {
    let mut buttons = BUTTONS.write();
    let before = buttons.clone();
    change(&mut buttons);
    HAS_BUTTONS.store(!buttons.is_empty(), Ordering::Relaxed);
    *buttons != before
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

unsafe fn read_icons(table: usize) -> FxHashMap<&'static str, usize> {
    unsafe {
        let list: usize = read_at(table, 0);
        let [icons, len]: [usize; 2] = read_at(list, 0);
        (0..len.min(MAX_ICONS))
            .filter_map(|icon| {
                let [variants, count]: [usize; 2] =
                    read_at(icons + icon * ICON_SIZE, ICON_VARIANTS);
                if count == 0 {
                    return None;
                }
                let [path, len]: [usize; 2] = read_at(variants, VARIANT_PATH);
                if len > MAX_ICON_PATH {
                    return None;
                }
                let path = std::slice::from_raw_parts(path as *const u8, len);
                Some((std::str::from_utf8(path).ok()?, icon))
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
    let target = click_target(&button.plugin_id, &button.button_id)?;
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

fn click_target(plugin_id: &str, button_id: &str) -> Option<&'static ClickTarget> {
    if plugin_id.trim().is_empty()
        || plugin_id.chars().any(char::is_control)
        || validate_title_bar_button_id(button_id).is_err()
    {
        return None;
    }
    let mut targets = click_targets().lock();
    if let Some(target) = targets
        .get(plugin_id)
        .and_then(|plugin_targets| plugin_targets.get(button_id))
        .copied()
    {
        return Some(target);
    }
    let plugin_targets = targets.entry(plugin_id.to_owned()).or_default();
    if plugin_targets.len() >= MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN {
        return None;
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
    plugin_targets.insert(button_id.to_owned(), target);
    Some(target)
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
        LISTENER_CALLS.fetch_add(1, Ordering::Relaxed);
        let name = unsafe { &*name.cast::<ButtonName>() };
        click_title_bar_button(&name.plugin_id, &name.button_id);
    },
        fallback => (),
    )
}

pub fn click_title_bar_button(plugin_id: &str, button_id: &str) -> bool {
    let handler = BUTTONS
        .read()
        .iter()
        .find(|button| button.plugin_id == plugin_id && button.button_id == button_id)
        .map(|button| button.handler_id);
    let Some(handler) = handler else {
        return false;
    };
    if let Some(target) = click_target(plugin_id, button_id) {
        CLICKED.store(std::ptr::from_ref(target).cast_mut(), Ordering::Release);
    }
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

    static CLICK_TEST_LOCK: Mutex<()> = Mutex::new(());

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
        let _guard = CLICK_TEST_LOCK.lock();
        let target = click_target("listener", "a").expect("click target");
        assert!(std::ptr::eq(
            target,
            click_target("listener", "a").expect("reused click target")
        ));
        let start = &raw const target.counters as usize;
        let header = (CLICK_VTABLE.align - 1) & !0xF;
        assert_eq!(start + header + 0x10, &raw const target.name as usize);
        assert_eq!(target.name.element_id, "sunrise-title-bar-listener-a");

        upsert_title_bar_button(button("listener")).expect("upsert");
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
        upsert_title_bar_button(waiting("outside-1", 71)).expect("upsert outside-1");
        upsert_title_bar_button(waiting("outside-2", 72)).expect("upsert outside-2");
        let (first, second) = (("outside-1".to_owned(), 71), ("outside-2".to_owned(), 72));
        assert_eq!(handlers_outside(None), [first, second.clone()]);
        let clicked = click_target("outside-1", "a").expect("click target");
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
        upsert_title_bar_button(button("own-1")).expect("upsert own-1");
        upsert_title_bar_button(button("own-2")).expect("upsert own-2");
        upsert_title_bar_button(TitleBarButtonSpec { danger: true, ..button("own-1") })
            .expect("update own-1");
        assert_eq!(mine().iter().map(|b| b.danger).collect::<Vec<_>>(), [true, false]);
        remove_title_bar_button("own-2", "other");
        clear_title_bar_buttons("own-1");
        assert_eq!(mine(), [button("own-2")]);
        remove_title_bar_button("own-2", "a");
        assert_eq!(mine(), []);
    }

    #[test]
    fn click_targets_and_button_quotas_stay_bounded() {
        let _guard = CLICK_TEST_LOCK.lock();
        let plugin_id = "bounded-click-targets";
        let target_count = || {
            click_targets()
                .lock()
                .get(plugin_id)
                .map_or(0, FxHashMap::len)
        };

        // Unknown clicks must never allocate leaked ClickTarget entries.
        assert!(!click_title_bar_button(plugin_id, "unknown-button"));
        assert_eq!(target_count(), 0);

        // Upsert and click distinct buttons up to the lifetime cap.
        for i in 0..MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN {
            let id = format!("btn-{i}");
            let spec = TitleBarButtonSpec {
                button_id: id.clone(),
                ..button(plugin_id)
            };
            upsert_title_bar_button(spec).expect("within quota");
            assert!(click_title_bar_button(plugin_id, &id));
            remove_title_bar_button(plugin_id, &id);
        }
        assert_eq!(target_count(), MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN);

        // Further distinct IDs must be rejected by both upsert and click_target.
        let overflow = TitleBarButtonSpec {
            button_id: "btn-overflow".to_owned(),
            ..button(plugin_id)
        };
        assert!(matches!(
            upsert_title_bar_button(overflow),
            Err(BridgeError::QuotaExceeded(_))
        ));
        assert!(click_target(plugin_id, "btn-overflow").is_none());
        assert_eq!(target_count(), MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN);

        // Re-registering a previously seen ID reuses its ClickTarget without growing the map.
        let reused = TitleBarButtonSpec {
            button_id: "btn-0".to_owned(),
            ..button(plugin_id)
        };
        upsert_title_bar_button(reused).expect("reused id succeeds");
        assert!(click_target(plugin_id, "btn-0").is_some());
        assert_eq!(target_count(), MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN);

        clear_title_bar_buttons(plugin_id);
    }
}
