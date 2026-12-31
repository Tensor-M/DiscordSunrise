use parking_lot::{Mutex, RwLock};
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use sunrise_abi::{
    ContextMenuItemSpec, LocatorTable, MenuTarget, MenuType, OFF_MENU_ITEM_COLOR,
    OFF_MENU_ITEM_DISABLED, Snowflake, UiEvent,
};

use crate::expression_menu::{
    ITEM_WORDS, MessageItems, PROPS_AT, SEPARATOR, bindings, is_expression_menu_installed,
    is_message_known, is_usable, new_closure, new_item, push,
};
use crate::ffi_guard::{checked_aligned_user_ptr, checked_aligned_user_ptr_mut, checked_read_at};
use crate::interaction::emit_owned_ui_event;
use crate::settings_nav::read_phoenix_shared_string_24;
use crate::splicer::{PhoenixHostOps, global_materializer};
use crate::title_bar::{ClickVtable, drop_nothing};

const DANGER: u8 = 2;
const ITEM_FIELDS: std::ops::Range<usize> = PROPS_AT * 8..ITEM_WORDS * 8;
const MAX_ITEMS_PER_PLUGIN: usize = 16;
const REBUILD_TIME: Duration = Duration::from_millis(250);
const KEYS: [(&str, MenuType); 9] = [
    ("user-menu-", MenuType::User),
    ("member-menu-", MenuType::User),
    ("friend-menu-", MenuType::User),
    ("ch-menu-", MenuType::Channel),
    ("dm-menu-", MenuType::Channel),
    ("channel-title-menu-", MenuType::Channel),
    ("dm-title-menu-", MenuType::Channel),
    ("guild-menu-", MenuType::Guild),
    ("guild-header-menu-", MenuType::Guild),
];

pub type FnMenuOpen = unsafe extern "C" fn(
    out: usize,
    workspace: usize,
    key: *const u8,
    x: f32,
    y: f32,
    a: usize,
    builder: *const Builder,
    options: usize,
    b: usize,
    cx: usize,
) -> usize;
pub type FnMenuBuild = unsafe extern "C" fn(
    items: *mut MessageItems,
    scope: usize,
    window: usize,
    cx: usize,
    builder: *const Builder,
) -> *mut MessageItems;
type FitItems = Arc<
    dyn Fn(MenuTarget, Vec<ContextMenuItemSpec>) -> (MenuTarget, Vec<ContextMenuItemSpec>)
        + Send
        + Sync,
>;
type Builder = [usize; 2];

#[derive(Clone, Copy)]
struct Looks {
    color: usize,
    disabled: usize,
}

#[derive(Clone, Copy)]
struct ItemClicked {
    key: u64,
    target: MenuTarget,
}

#[derive(Clone)]
struct Shown {
    key: u64,
    item: ContextMenuItemSpec,
}

struct Opened {
    builder: Builder,
    target: MenuTarget,
    items: Vec<Shown>,
}

struct Rebuilt {
    at: Instant,
    asked: MenuTarget,
    target: MenuTarget,
    items: Vec<Shown>,
}

static LOOKS: OnceLock<Looks> = OnceLock::new();
static ORIG_OPEN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_BUILD: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ITEMS: Mutex<Vec<Shown>> = Mutex::new(Vec::new());
static OPENED: Mutex<Option<Opened>> = Mutex::new(None);
static REBUILT: Mutex<Option<Rebuilt>> = Mutex::new(None);
static FIT_ITEMS: RwLock<Option<FitItems>> = RwLock::new(None);
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
static CLICK_VTABLE: ClickVtable = ClickVtable {
    drop_in_place: drop_nothing,
    size: std::mem::size_of::<ItemClicked>(),
    align: std::mem::align_of::<ItemClicked>(),
    call_once: sunrise_menu_item_clicked,
    call_mut: sunrise_menu_item_clicked,
    call: sunrise_menu_item_clicked,
};

pub fn menu_open_hook_target() -> *const c_void {
    sunrise_menu_open_detour as *const c_void
}

pub fn install_menu_open_orig_ptr(orig: *mut c_void) {
    ORIG_OPEN.store(orig, Ordering::Release);
}

pub fn menu_build_hook_target() -> *const c_void {
    sunrise_menu_build_detour as *const c_void
}

pub fn install_menu_build_orig_ptr(orig: *mut c_void) {
    ORIG_BUILD.store(orig, Ordering::Release);
}

pub fn install_context_menu_from_locators(locators: &LocatorTable) {
    let field = |key: &str| locators.offset(key).filter(|off| ITEM_FIELDS.contains(off));
    if let (Some(color), Some(disabled)) = (field(OFF_MENU_ITEM_COLOR), field(OFF_MENU_ITEM_DISABLED)) {
        let _ = LOOKS.set(Looks { color, disabled });
    }
}

pub fn register_fit_menu_items(
    fit: impl Fn(MenuTarget, Vec<ContextMenuItemSpec>) -> (MenuTarget, Vec<ContextMenuItemSpec>)
    + Send
    + Sync
    + 'static,
) {
    *FIT_ITEMS.write() = Some(Arc::new(fit));
}

pub fn can_add_items_to(menu: MenuType) -> bool {
    let is_hooked = |orig: &AtomicPtr<c_void>| !orig.load(Ordering::Acquire).is_null();
    match menu {
        MenuType::Message => is_expression_menu_installed() && is_message_known(),
        _ => bindings().is_some() && is_hooked(&ORIG_OPEN) && is_hooked(&ORIG_BUILD),
    }
}

pub fn add_context_menu_item(item: ContextMenuItemSpec) -> Result<(), String> {
    let mut items = ITEMS.lock();
    let is_same = |it: &Shown| {
        it.item.plugin_id == item.plugin_id && it.item.item_id == item.item_id
    };
    if let Some(existing) = items.iter_mut().find(|it| is_same(it)) {
        existing.item = item;
        return Ok(());
    }
    let end = items.partition_point(|it| it.item.plugin_id <= item.plugin_id);
    let own = items.iter().filter(|it| it.item.plugin_id == item.plugin_id).count();
    if own >= MAX_ITEMS_PER_PLUGIN {
        return Err(format!("a plugin can have {MAX_ITEMS_PER_PLUGIN} menu items"));
    }
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    items.insert(end, Shown { key, item });
    Ok(())
}

pub fn remove_context_menu_items(plugin_id: &str, item_id: Option<&str>) {
    ITEMS.lock().retain(|it| {
        it.item.plugin_id != plugin_id || item_id.is_some_and(|id| it.item.item_id != id)
    });
}

pub fn context_menu_items() -> Vec<ContextMenuItemSpec> {
    ITEMS.lock().iter().map(|it| it.item.clone()).collect()
}

fn items_for(target: MenuTarget) -> (MenuTarget, Vec<Shown>) {
    let items = ITEMS.lock().clone();
    let Some(fit) = FIT_ITEMS.read().clone().filter(|_| !items.is_empty()) else {
        return (target, Vec::new());
    };
    let (target, fitting) = fit(target, items.iter().map(|it| it.item.clone()).collect());
    let shown = fitting
        .into_iter()
        .filter_map(|item| {
            let it = items.iter().find(|it| {
                it.item.plugin_id == item.plugin_id && it.item.item_id == item.item_id
            })?;
            Some(Shown { key: it.key, item })
        })
        .collect();
    (target, shown)
}

fn target_in(key: &str) -> Option<MenuTarget> {
    let (id, menu) =
        KEYS.iter().find_map(|(start, menu)| Some((key.strip_prefix(start)?, *menu)))?;
    let id = Some(id.parse::<Snowflake>().ok()?);
    let target = MenuTarget::new(menu);
    Some(match menu {
        MenuType::Message => return None,
        MenuType::User => MenuTarget { user_id: id, ..target },
        MenuType::Channel => MenuTarget { channel_id: id, ..target },
        MenuType::Guild => MenuTarget { guild_id: id, ..target },
    })
}

fn opened_with(builder: Builder) -> Option<(MenuTarget, Vec<Shown>)> {
    let opened = OPENED.lock();
    let opened = opened.as_ref().filter(|opened| opened.builder == builder)?;
    Some((opened.target, still_there(&opened.items)))
}

fn still_there(shown: &[Shown]) -> Vec<Shown> {
    let items = ITEMS.lock();
    shown.iter().filter(|shown| items.iter().any(|it| it.key == shown.key)).cloned().collect()
}

pub(crate) unsafe fn add_items_for(
    host: &dyn PhoenixHostOps,
    items: &mut MessageItems,
    target: MenuTarget,
) {
    if !is_usable(items) || ITEMS.lock().is_empty() {
        return;
    }
    let mut rebuilt = REBUILT.lock();
    let last = rebuilt.take_if(|last| last.asked == target && last.at.elapsed() < REBUILD_TIME);
    let (completed, shown) = match last {
        Some(last) => (last.target, last.items),
        None => items_for(target),
    };
    unsafe { add_items(host, items, completed, still_there(&shown)) };
    *rebuilt = Some(Rebuilt { at: Instant::now(), asked: target, target: completed, items: shown });
}

unsafe fn add_items_raw(
    host: &dyn PhoenixHostOps,
    items: *mut MessageItems,
    target: MenuTarget,
    shown: Vec<Shown>,
) {
    let Some(items) = checked_aligned_user_ptr_mut::<MessageItems>(items as usize) else {
        return;
    };
    unsafe { add_items(host, &mut *items, target, shown) };
}

unsafe fn add_items(
    host: &dyn PhoenixHostOps,
    items: &mut MessageItems,
    target: MenuTarget,
    shown: Vec<Shown>,
) {
    let Some(bindings) = bindings().filter(|_| is_usable(items) && items.len > 0) else {
        return;
    };
    let listed = unsafe { std::slice::from_raw_parts(items.items, items.len) };
    let mut at = listed.iter().rposition(|item| item[0] == SEPARATOR).unwrap_or(items.len);
    for Shown { key, item } in shown {
        let len = items.len;
        unsafe {
            push(host, items, || {
                let closure = new_closure(host, ItemClicked { key, target })? as u64;
                let id = format!("sunrise-{key}");
                let icon = item.icon.as_deref();
                let new = new_item(bindings, &id, &item.label, icon, closure, &CLICK_VTABLE);
                Some(with_looks(new, &item))
            });
        }
        if items.len == len + 1 {
            unsafe { std::slice::from_raw_parts_mut(items.items, items.len)[at..].rotate_right(1) };
            at += 1;
        }
    }
}

fn with_looks(mut new: [u64; ITEM_WORDS], item: &ContextMenuItemSpec) -> [u64; ITEM_WORDS] {
    let Some(looks) = LOOKS.get() else {
        return new;
    };
    let bytes = unsafe {
        std::slice::from_raw_parts_mut(new.as_mut_ptr().cast::<u8>(), std::mem::size_of_val(&new))
    };
    if item.danger {
        bytes[looks.color] = DANGER;
    }
    bytes[looks.disabled] = item.disabled.into();
    new
}

pub unsafe extern "C" fn sunrise_menu_open_detour(
    out: usize,
    workspace: usize,
    key: *const u8,
    x: f32,
    y: f32,
    a: usize,
    builder: *const Builder,
    options: usize,
    b: usize,
    cx: usize,
) -> usize {
    sunrise_abi::ffi_guard!(
        "sunrise_menu_open_detour",
        {
            let target = unsafe { read_phoenix_shared_string_24(key) }.and_then(target_in);
            let builder = unsafe { checked_read_at::<Builder>(builder as usize, 0) };
            if let Some(builder) = builder {
                OPENED.lock().take_if(|opened| opened.builder == builder);
                let target = target.filter(|_| builder[0] != 0 && !ITEMS.lock().is_empty());
                if let Some((target, items)) = target.map(items_for) {
                    *OPENED.lock() = Some(Opened { builder, target, items });
                }
            }
        },
        fallback => ()
    );
    let orig = ORIG_OPEN.load(Ordering::Acquire);
    if orig.is_null() {
        return out;
    }
    let orig: FnMenuOpen = unsafe { std::mem::transmute(orig) };
    unsafe { orig(out, workspace, key, x, y, a, builder, options, b, cx) }
}

pub unsafe extern "C" fn sunrise_menu_build_detour(
    items: *mut MessageItems,
    scope: usize,
    window: usize,
    cx: usize,
    builder: *const Builder,
) -> *mut MessageItems {
    let orig = ORIG_BUILD.load(Ordering::Acquire);
    if orig.is_null() {
        return items;
    }
    let orig: FnMenuBuild = unsafe { std::mem::transmute(orig) };
    let returned = unsafe { orig(items, scope, window, cx, builder) };
    sunrise_abi::ffi_guard!(
        "sunrise_menu_build_detour",
        {
            let builder = unsafe { checked_read_at::<Builder>(builder as usize, 0) };
            let opened = builder.and_then(opened_with);
            if let (Some((target, shown)), Some(materializer)) = (opened, global_materializer()) {
                let host = materializer.host().as_ref();
                unsafe { add_items_raw(host, items, target, shown) };
            }
        },
        fallback => ()
    );
    returned
}

unsafe extern "C" fn sunrise_menu_item_clicked(
    clicked: *mut c_void,
    _event: *mut c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_menu_item_clicked",
        if let Some(clicked) = checked_aligned_user_ptr::<ItemClicked>(clicked as usize) {
            let ItemClicked { key, target } = unsafe { *clicked };
            let owner = ITEMS
                .lock()
                .iter()
                .find(|it| it.key == key)
                .map(|it| (it.item.plugin_id.clone(), it.item.handler_id));
            if let Some((plugin_id, handler_id)) = owner {
                let event = UiEvent::MenuClick(target);
                emit_owned_ui_event(Some(&plugin_id), handler_id, None, None, event);
            }
        },
        fallback => ()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expression_menu::tests::{ACTION_ITEM, LABEL_WORD, use_test_bindings};
    use crate::interaction::register_owned_ui_event_sink;
    use crate::splicer::SimulatedPhoenixHostOps;
    use crate::title_bar::ClickCounters;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn item(plugin_id: &str, item_id: &str) -> ContextMenuItemSpec {
        ContextMenuItemSpec {
            item_id: item_id.to_owned(),
            plugin_id: plugin_id.to_owned(),
            menus: vec![MenuType::User],
            label: format!("{plugin_id} {item_id}"),
            icon: None,
            danger: false,
            disabled: false,
            has_filter: false,
            handler_id: 4,
        }
    }

    fn labels(items: &MessageItems) -> Vec<String> {
        let listed = unsafe { std::slice::from_raw_parts(items.items, items.len) };
        let label = |item: &[u64; ITEM_WORDS]| match item[0] {
            SEPARATOR => "-".to_owned(),
            _ => unsafe { read_phoenix_shared_string_24(item[LABEL_WORD..].as_ptr().cast()) }
                .unwrap_or("Discord's")
                .to_owned(),
        };
        listed.iter().map(label).collect()
    }

    fn discords_menu(host: &SimulatedPhoenixHostOps) -> MessageItems {
        let mut list = MessageItems { capacity: 0, items: std::ptr::dangling_mut(), len: 0 };
        for tag in [ACTION_ITEM, SEPARATOR, ACTION_ITEM] {
            let mut item = [0; ITEM_WORDS];
            item[0] = tag;
            unsafe { push(host, &mut list, || Some(item)) };
        }
        list
    }

    fn user(id: Snowflake) -> MenuTarget {
        MenuTarget { user_id: Some(id), ..MenuTarget::new(MenuType::User) }
    }

    #[test]
    fn what_a_menu_is_of_is_in_its_key() {
        assert_eq!(target_in("member-menu-7"), Some(user(7)));
        let channel = target_in("dm-title-menu-8").unwrap();
        assert_eq!((channel.menu, channel.channel_id), (MenuType::Channel, Some(8)));
        let guild = target_in("guild-menu-9").unwrap();
        assert_eq!((guild.menu, guild.guild_id), (MenuType::Guild, Some(9)));
        for other in ["guild-menu-", "guild-menu-x", "tile-menu-7", "my-user-menu-7", "user-menu-7-8", ""] {
            assert_eq!(target_in(other), None, "{other}");
        }
    }

    #[test]
    fn plugins_share_a_menu_and_only_touch_their_own_items() {
        let _guard = TEST_LOCK.lock();
        use_test_bindings();
        const FIRST: &str = "menu-a";
        const SECOND: &str = "menu-b";
        static SENT: Mutex<Vec<(String, UiEvent)>> = Mutex::new(Vec::new());
        register_owned_ui_event_sink(|event| {
            if [FIRST, SECOND].contains(&event.plugin_id.as_str()) {
                SENT.lock().push((event.plugin_id, event.event));
            }
        });
        static ASKED: AtomicU64 = AtomicU64::new(0);
        register_fit_menu_items(|target, items| {
            ASKED.fetch_add(1, Ordering::Relaxed);
            let fits = |item: &ContextMenuItemSpec| item.item_id != "hidden";
            (target, items.into_iter().filter(fits).collect())
        });
        let host = SimulatedPhoenixHostOps::new(64);
        let open = |id| {
            let mut list = discords_menu(&host);
            unsafe { add_items_for(&host, &mut list, user(id)) };
            list
        };
        let discords = ["Discord's", "-", "Discord's"];
        assert_eq!(labels(&open(1)), discords);

        for (plugin_id, item_id) in [(SECOND, "1"), (FIRST, "2"), (FIRST, "hidden"), (SECOND, "3"), (FIRST, "4")] {
            add_context_menu_item(item(plugin_id, item_id)).unwrap();
        }
        let all = ["Discord's", "menu-a 2", "menu-a 4", "menu-b 1", "menu-b 3", "-", "Discord's"];
        let menu = open(5);
        assert_eq!(labels(&menu), all);
        assert_eq!(labels(&open(5)), all);
        assert_eq!(ASKED.load(Ordering::Relaxed), 1, "Discord only built the menu again");

        let renamed = ContextMenuItemSpec { label: "New name".to_owned(), ..item(FIRST, "2") };
        add_context_menu_item(renamed).unwrap();
        assert_eq!(labels(&open(6))[1..3], ["New name", "menu-a 4"]);

        let click = |at: usize| unsafe {
            let data = (*menu.items.add(at))[2] as usize + std::mem::size_of::<ClickCounters>();
            let nothing = std::ptr::null_mut();
            (CLICK_VTABLE.call)(data as *mut c_void, nothing, nothing, nothing);
        };
        click(1);
        click(4);
        let builder = [7, 8];
        let (target, items) = items_for(user(5));
        *OPENED.lock() = Some(Opened { builder, target, items });
        assert!(opened_with([7, 9]).is_none());
        assert_eq!(opened_with(builder).unwrap().1.len(), 4);
        remove_context_menu_items(FIRST, None);
        assert_eq!(opened_with(builder).unwrap().1.len(), 2);
        click(1);
        assert_eq!(
            std::mem::take(&mut *SENT.lock()),
            [FIRST, SECOND].map(|id| (id.to_owned(), UiEvent::MenuClick(user(5))))
        );
        remove_context_menu_items(SECOND, Some("1"));
        assert_eq!(labels(&open(6)), ["Discord's", "menu-b 3", "-", "Discord's"]);

        for at in 0..MAX_ITEMS_PER_PLUGIN - 1 {
            add_context_menu_item(item(SECOND, &format!("more-{at}"))).unwrap();
        }
        assert!(add_context_menu_item(item(SECOND, "too-many")).is_err());
        assert!(add_context_menu_item(item(SECOND, "3")).is_ok());
        remove_context_menu_items(SECOND, None);
        assert_eq!(labels(&open(5)), discords);
    }

    #[test]
    fn an_item_is_red_or_gray_where_discord_keeps_that() {
        let mut locators = LocatorTable::default();
        let mut install = |color, disabled| {
            for (key, off) in [(OFF_MENU_ITEM_COLOR, color), (OFF_MENU_ITEM_DISABLED, disabled)] {
                locators.struct_offsets.insert(key.to_owned(), off);
            }
            install_context_menu_from_locators(&locators);
        };
        install(0x20e, 16);
        install(ITEM_WORDS * 8, 0x203);
        assert!(LOOKS.get().is_none());
        install(0x20e, 0x203);
        let looks = |danger, disabled| {
            let item = ContextMenuItemSpec { danger, disabled, ..item("looks", "1") };
            let new = with_looks([0; ITEM_WORDS], &item);
            assert!(new[..0x200 / 8].iter().all(|word| *word == 0));
            [new[0x200 / 8].to_le_bytes()[3], new[0x208 / 8].to_le_bytes()[6]]
        };
        assert_eq!(looks(false, false), [0, 0]);
        assert_eq!(looks(true, false), [0, 2]);
        assert_eq!(looks(false, true), [1, 0]);
    }

    #[test]
    fn bad_menu_and_clicked_pointers_are_ignored_safely() {
        use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};

        let _guard = TEST_LOCK.lock();
        use_test_bindings();
        const PLUGIN: &str = "context-menu-bad-ptr";
        static SENT: Mutex<Vec<UiEvent>> = Mutex::new(Vec::new());
        register_owned_ui_event_sink(|event| {
            if event.plugin_id == PLUGIN {
                SENT.lock().push(event.event);
            }
        });
        add_context_menu_item(item(PLUGIN, "entry")).unwrap();
        let key = ITEMS
            .lock()
            .iter()
            .find(|it| it.item.plugin_id == PLUGIN)
            .expect("registered item should exist")
            .key;

        let host = SimulatedPhoenixHostOps::new(64);
        let mut valid_menu = discords_menu(&host);
        let valid_menu_addr = &raw mut valid_menu as usize;
        let last_aligned = MAX_VALID_USER_PTR & !7;
        let shown = vec![Shown { key, item: item(PLUGIN, "entry") }];
        for bad in [
            0usize,
            MIN_VALID_USER_PTR - 8,
            valid_menu_addr + 1,
            last_aligned,
            MAX_VALID_USER_PTR + 1,
        ] {
            unsafe { add_items_raw(&host, bad as *mut MessageItems, user(10), shown.clone()) };
        }
        unsafe { add_items_raw(&host, &raw mut valid_menu, user(10), shown) };
        assert_eq!(labels(&valid_menu), ["Discord's", "context-menu-bad-ptr entry", "-", "Discord's"]);

        let clicked = ItemClicked { key, target: user(10) };
        let clicked_addr = &raw const clicked as usize;
        let nothing = std::ptr::null_mut();
        for bad in [
            0usize,
            MIN_VALID_USER_PTR - 8,
            clicked_addr + 1,
            last_aligned,
            MAX_VALID_USER_PTR + 1,
        ] {
            unsafe { sunrise_menu_item_clicked(bad as *mut c_void, nothing, nothing, nothing) };
        }
        assert!(SENT.lock().is_empty());

        unsafe { sunrise_menu_item_clicked(clicked_addr as *mut c_void, nothing, nothing, nothing) };
        assert_eq!(std::mem::take(&mut *SENT.lock()), [UiEvent::MenuClick(user(10))]);
        remove_context_menu_items(PLUGIN, None);
    }
}
