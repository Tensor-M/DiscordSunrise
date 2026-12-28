use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use serde_json::json;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};
use sunrise_abi::{
    ExpressionKind, ExpressionMenuItem, HandlerId, LocatorTable, MessageMenuItem,
    OFF_MENU_EXPRESSION, OFF_MENU_MESSAGE, RVA_MENU_ITEM_NEW, RVA_MENU_ITEM_WITH_ICON,
    RVA_MENU_ITEM_WITH_ID, RVA_PICKER_ITEM_NEW, Snowflake, UiEvent,
};

use crate::ffi_guard::{bounded_raw_slice, checked_read_at, is_valid_user_addr};
use crate::interaction::emit_owned_ui_event;
use crate::settings_nav::read_phoenix_shared_string_24;
use crate::settings_shell::{PhoenixSharedString24, make_phoenix_shared_string_24};
use crate::splicer::{PhoenixHostOps, global_materializer};
use crate::title_bar::{ClickCounters, ClickVtable, drop_nothing};
use crate::title_bar_buttons::discord_icon;
use crate::wndproc::press_escape_in_discord;

const ITEM_WORDS: usize = 0x220 / 8;
const PROPS_AT: usize = 4;
const ACTION: u64 = 2;
const SEPARATOR: u64 = 4;
const ITEM_ID: &str = "sunrise-clone";
const MAX_ITEMS: usize = 256;
const MESSAGE_ITEM_IDS: [&str; 4] =
    ["sunrise-message-0", "sunrise-message-1", "sunrise-message-2", "sunrise-message-3"];
const MAX_SHOWN_MESSAGES: usize = 10_000;

const PICKER_ITEM_WORDS: usize = 0x4B0 / 8;
const PICKER_ICON: usize = 0x496;
const PICKER_ID: usize = 0x18;
const PICKER_IS_STICKER: usize = 0x60;
const CHOSEN_EMOJI_ID: usize = 0x30;
const CHOSEN_STICKER_ID: usize = 0x18;
const CHOSEN_MARKUP_AFTER_ID: usize = 0x18;
const CHOSEN_LINK_AFTER_ID: usize = 0x30;
const NO_TEXT: usize = usize::MAX;

const EMOJI: u64 = 1 << 63;
const MAX_URL_LEN: usize = 512;

pub type FnMessageMenuItems = unsafe extern "C" fn(
    items: *mut MessageItems,
    props: *const c_void,
    cx: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
) -> *mut MessageItems;
type FnItemNew = unsafe extern "C" fn(
    props: *mut u64,
    label: *const PhoenixSharedString24,
    is_toggle: u8,
    is_on: u8,
) -> *mut u64;
type FnItemWithId =
    unsafe extern "C" fn(out: *mut u64, item: *mut u64, id: *const u8, len: usize) -> *mut u64;
type FnItemWithIcon =
    unsafe extern "C" fn(out: *mut u64, item: *mut u64, icon: u16) -> *mut u64;

pub type FnPickerMenu = unsafe extern "C" fn(
    items: *mut PickerItems,
    expression: *const c_void,
    has_link: usize,
) -> *mut PickerItems;
type FnPickerItemNew = unsafe extern "C" fn(
    item: *mut u64,
    id: *const u8,
    len: usize,
    label: *const PhoenixSharedString24,
) -> *mut u64;
pub type FnPickerChosen =
    unsafe extern "C" fn(texts: *const c_void, id: *const u8, app: usize, a: usize) -> usize;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct ItemList<const WORDS: usize> {
    capacity: usize,
    items: *mut [u64; WORDS],
    len: usize,
}

type MessageItems = ItemList<ITEM_WORDS>;
type PickerItems = ItemList<PICKER_ITEM_WORDS>;

#[derive(Clone, Copy)]
struct Bindings {
    item_new: FnItemNew,
    with_id: FnItemWithId,
    with_icon: FnItemWithIcon,
    expression_off: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Png,
    Gif,
    Lottie,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Clicked {
    kind: ExpressionKind,
    id: u64,
    is_animated: bool,
    format: Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MessageClicked {
    key: u64,
    message: Snowflake,
}

#[repr(C)]
pub struct ClickClosure<T> {
    counters: ClickCounters,
    clicked: T,
}

struct MessageItem {
    key: u64,
    item: MessageMenuItem,
    shown: FxHashSet<Snowflake>,
}

static BINDINGS: OnceLock<Bindings> = OnceLock::new();
static ORIG_ITEMS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PICKER_ITEM_NEW: OnceLock<FnPickerItemNew> = OnceLock::new();
static ORIG_PICKER_MENU: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_EMOJI_CHOSEN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_STICKER_CHOSEN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OWNER: Mutex<Option<ExpressionMenuItem>> = Mutex::new(None);
static MESSAGE_OFF: OnceLock<usize> = OnceLock::new();
static MESSAGE_ITEMS: Mutex<Vec<MessageItem>> = Mutex::new(Vec::new());
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);
static MESSAGE_CLICK_VTABLE: ClickVtable = ClickVtable {
    drop_in_place: drop_nothing,
    size: std::mem::size_of::<MessageClicked>(),
    align: std::mem::align_of::<MessageClicked>(),
    call_once: sunrise_message_item_clicked,
    call_mut: sunrise_message_item_clicked,
    call: sunrise_message_item_clicked,
};
static CLICK_VTABLE: ClickVtable = ClickVtable {
    drop_in_place: drop_nothing,
    size: std::mem::size_of::<Clicked>(),
    align: std::mem::align_of::<Clicked>(),
    call_once: sunrise_clone_clicked,
    call_mut: sunrise_clone_clicked,
    call: sunrise_clone_clicked,
};

pub fn message_menu_items_hook_target() -> *const c_void {
    sunrise_message_menu_items_detour as *const c_void
}

pub fn install_message_menu_items_orig_ptr(orig: *mut c_void) {
    ORIG_ITEMS.store(orig, Ordering::Release);
}

pub fn picker_menu_hook_target() -> *const c_void {
    sunrise_picker_menu_detour as *const c_void
}

pub fn install_picker_menu_orig_ptr(orig: *mut c_void) {
    ORIG_PICKER_MENU.store(orig, Ordering::Release);
}

pub fn picker_emoji_chosen_hook_target() -> *const c_void {
    sunrise_picker_emoji_chosen_detour as *const c_void
}

pub fn install_picker_emoji_chosen_orig_ptr(orig: *mut c_void) {
    ORIG_EMOJI_CHOSEN.store(orig, Ordering::Release);
}

pub fn picker_sticker_chosen_hook_target() -> *const c_void {
    sunrise_picker_sticker_chosen_detour as *const c_void
}

pub fn install_picker_sticker_chosen_orig_ptr(orig: *mut c_void) {
    ORIG_STICKER_CHOSEN.store(orig, Ordering::Release);
}

pub fn install_expression_menu_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) {
    let function = |key: &str| {
        let rva = locators.rva(key).filter(|rva| *rva > 0)?;
        wrap(module_base.saturating_add(rva as usize))
    };
    if let (Some(item_new), Some(with_id), Some(with_icon), Some(expression_off)) = (
        function(RVA_MENU_ITEM_NEW),
        function(RVA_MENU_ITEM_WITH_ID),
        function(RVA_MENU_ITEM_WITH_ICON),
        locators.offset(OFF_MENU_EXPRESSION),
    ) {
        let _ = BINDINGS.set(unsafe {
            Bindings {
                item_new: std::mem::transmute::<usize, FnItemNew>(item_new),
                with_id: std::mem::transmute::<usize, FnItemWithId>(with_id),
                with_icon: std::mem::transmute::<usize, FnItemWithIcon>(with_icon),
                expression_off,
            }
        });
    }
    if let Some(item_new) = function(RVA_PICKER_ITEM_NEW) {
        let _ = PICKER_ITEM_NEW
            .set(unsafe { std::mem::transmute::<usize, FnPickerItemNew>(item_new) });
    }
    if let Some(message_off) = locators.offset(OFF_MENU_MESSAGE) {
        let _ = MESSAGE_OFF.set(message_off);
    }
}

pub fn is_expression_menu_installed() -> bool {
    BINDINGS.get().is_some() && !ORIG_ITEMS.load(Ordering::Acquire).is_null()
}

pub fn show_expression_menu_item(item: ExpressionMenuItem) -> Result<(), String> {
    let mut owner = OWNER.lock();
    if let Some(existing) = owner.as_ref()
        && existing.plugin_id != item.plugin_id
    {
        return Err(format!(
            "expression menu item is already owned by plugin '{}'",
            existing.plugin_id
        ));
    }
    *owner = Some(item);
    Ok(())
}

pub fn hide_expression_menu_item(plugin_id: &str) {
    OWNER.lock().take_if(|item| item.plugin_id == plugin_id);
}

pub fn can_add_message_menu_items() -> bool {
    is_expression_menu_installed() && MESSAGE_OFF.get().is_some()
}

pub fn add_message_menu_item(item: MessageMenuItem) {
    let mut items = MESSAGE_ITEMS.lock();
    items.retain(|it| !(it.item.plugin_id == item.plugin_id && it.item.handler_id == item.handler_id));
    let key = NEXT_KEY.fetch_add(1, Ordering::Relaxed);
    items.push(MessageItem { key, item, shown: FxHashSet::default() });
}

pub fn show_message_menu_item(
    plugin_id: &str,
    handler_id: HandlerId,
    ids: Option<Vec<Snowflake>>,
    is_shown: bool,
) {
    let mut items = MESSAGE_ITEMS.lock();
    let Some(it) = items
        .iter_mut()
        .find(|it| it.item.plugin_id == plugin_id && it.item.handler_id == handler_id)
    else {
        return;
    };
    match (ids, is_shown) {
        (Some(ids), true) => {
            let room = MAX_SHOWN_MESSAGES.saturating_sub(it.shown.len());
            it.shown.extend(ids.into_iter().take(room));
        }
        (Some(ids), false) => ids.iter().for_each(|id| {
            it.shown.remove(id);
        }),
        (None, false) => it.shown.clear(),
        (None, true) => {}
    }
}

pub fn remove_message_menu_items(plugin_id: &str, handler_id: Option<HandlerId>) {
    MESSAGE_ITEMS.lock().retain(|it| {
        it.item.plugin_id != plugin_id || handler_id.is_some_and(|id| it.item.handler_id != id)
    });
}

fn is_valid_host_span<T>(ptr: *const T, count: usize) -> bool {
    if count == 0 || ptr.is_null() {
        return false;
    }
    let start = ptr as usize;
    let align = std::mem::align_of::<T>();
    if !is_valid_user_addr(start) || !start.is_multiple_of(align) {
        return false;
    }
    let elem_size = std::mem::size_of::<T>();
    if elem_size == 0 {
        return count <= isize::MAX as usize;
    }
    let Some(byte_len) = count.checked_mul(elem_size) else {
        return false;
    };
    if byte_len > isize::MAX as usize {
        return false;
    }
    let Some(end) = start.checked_add(byte_len - 1) else {
        return false;
    };
    is_valid_user_addr(end)
}

fn is_valid_host_ptr<T>(ptr: *const T) -> bool {
    is_valid_host_span(ptr, 1)
}

unsafe fn read_clicked(at: usize) -> Option<Clicked> {
    unsafe {
        let tag = checked_read_at::<u64>(at, 0)?;
        if tag == EMOJI {
            return Some(Clicked {
                kind: ExpressionKind::Emoji,
                id: checked_read_at(at, 8)?,
                is_animated: checked_read_at::<u8>(at, 16)? != 0,
                format: Format::Png,
            });
        }
        if tag > EMOJI {
            return None;
        }
        let format = sticker_format(read_text(at)?);
        Some(Clicked {
            kind: ExpressionKind::Sticker,
            id: checked_read_at(at, 24)?,
            is_animated: format != Format::Png,
            format,
        })
    }
}

/// Discord's texts are a capacity, an address and a length.
unsafe fn read_text<'a>(at: usize) -> Option<&'a str> {
    unsafe {
        let [capacity, text, len] = checked_read_at::<[usize; 3]>(at, 0)?;
        if capacity == NO_TEXT {
            return None;
        }
        std::str::from_utf8(bounded_raw_slice(text as *const u8, len, MAX_URL_LEN)?).ok()
    }
}

/// The picker offers to copy the id only of custom emojis and of stickers.
unsafe fn read_picked_kind(expression: usize) -> Option<ExpressionKind> {
    unsafe {
        let id_at = expression.checked_add(PICKER_ID)?;
        read_text(id_at)?.parse::<u64>().ok()?;
        let is_sticker = checked_read_at::<u8>(expression, PICKER_IS_STICKER)? != 0;
        Some(if is_sticker { ExpressionKind::Sticker } else { ExpressionKind::Emoji })
    }
}

unsafe fn read_chosen<'a>(
    kind: ExpressionKind,
    id_at: usize,
) -> Option<(Clicked, Option<&'a str>)> {
    let (id, markup, link) = unsafe {
        (
            read_text(id_at)?.parse().ok()?,
            id_at.checked_add(CHOSEN_MARKUP_AFTER_ID).and_then(|at| read_text(at)),
            id_at.checked_add(CHOSEN_LINK_AFTER_ID).and_then(|at| read_text(at)),
        )
    };
    let name = markup.and_then(name_in_markup);
    let (is_animated, format) = match kind {
        ExpressionKind::Sticker => {
            let format = link.map_or(Format::Lottie, sticker_format);
            (format != Format::Png, format)
        }
        ExpressionKind::Emoji => {
            (markup.is_some_and(|markup| markup.starts_with("<a:")), Format::Png)
        }
    };
    Some((Clicked { kind, id, is_animated, format }, name))
}

/// From `<a:name:id>` or `<:name:id>`.
fn name_in_markup(markup: &str) -> Option<&str> {
    markup.strip_prefix('<')?.split(':').nth(1).filter(|name| !name.is_empty())
}

fn sticker_format(url: &str) -> Format {
    let path = url.split(['?', '#']).next().unwrap_or_default();
    match path.rsplit('.').next() {
        Some("gif") => Format::Gif,
        Some("json") => Format::Lottie,
        _ => Format::Png,
    }
}

pub unsafe extern "C" fn sunrise_message_menu_items_detour(
    items: *mut MessageItems,
    props: *const c_void,
    cx: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
) -> *mut MessageItems {
    let clicked = sunrise_abi::ffi_guard!(
        "sunrise_message_menu_items_detour",
        {
            let bindings = BINDINGS.get().filter(|_| OWNER.lock().is_some());
            bindings.and_then(|bindings| {
                let at = (props as usize).checked_add(bindings.expression_off)?;
                unsafe { read_clicked(at) }
            })
        },
        fallback => None
    );
    let message = sunrise_abi::ffi_guard!(
        "sunrise_message_menu_message",
        {
            let off = MESSAGE_OFF.get().filter(|_| !MESSAGE_ITEMS.lock().is_empty());
            off.and_then(|off| unsafe { checked_read_at::<u64>(props as usize, *off) })
        },
        fallback => None
    );
    let orig = ORIG_ITEMS.load(Ordering::Acquire);
    if orig.is_null() {
        return items;
    }
    let orig: FnMessageMenuItems = unsafe { std::mem::transmute(orig) };
    let returned = unsafe { orig(items, props, cx, a, b, c, d) };
    if let Some(clicked) = clicked {
        sunrise_abi::ffi_guard!(
            "sunrise_clone_menu_item",
            {
                let owner = OWNER.lock().clone();
                if let (Some(owner), Some(bindings), Some(materializer)) =
                    (owner, BINDINGS.get(), global_materializer())
                    && is_valid_host_ptr(items)
                {
                    let host = materializer.host().as_ref();
                    unsafe {
                        push(host, &mut *items, || build_item(host, bindings, &owner, clicked));
                    }
                }
            },
            fallback => ()
        );
    }
    if let Some(message) = message {
        sunrise_abi::ffi_guard!(
            "sunrise_message_menu_item",
            if let (Some(bindings), Some(materializer)) = (BINDINGS.get(), global_materializer())
                && is_valid_host_ptr(items)
            {
                let host = materializer.host().as_ref();
                unsafe { add_message_items(host, bindings, &mut *items, message) };
            },
            fallback => ()
        );
    }
    returned
}

unsafe fn add_message_items(
    host: &dyn PhoenixHostOps,
    bindings: &Bindings,
    items: &mut MessageItems,
    message: Snowflake,
) {
    if items.len > MAX_ITEMS || items.len > items.capacity {
        return;
    }
    if items.capacity > 0 && !is_valid_host_span(items.items, items.capacity) {
        return;
    }
    let shown: Vec<(u64, String, Option<String>)> = MESSAGE_ITEMS
        .lock()
        .iter()
        .filter(|it| it.shown.contains(&message))
        .map(|it| (it.key, it.item.label.clone(), it.item.icon.clone()))
        .collect();
    if shown.is_empty() {
        return;
    }
    let mut at = if items.len > 0 {
        let listed = unsafe { std::slice::from_raw_parts(items.items, items.len) };
        listed.iter().rposition(|item| item[0] == SEPARATOR).unwrap_or(items.len)
    } else {
        0
    };
    for ((key, label, icon), id) in shown.into_iter().zip(MESSAGE_ITEM_IDS) {
        let clicked = MessageClicked { key, message };
        let len = items.len;
        unsafe {
            push(host, items, || {
                let closure = new_closure(host, clicked)?;
                let vtable = &MESSAGE_CLICK_VTABLE;
                Some(new_item(bindings, id, &label, icon.as_deref(), closure as u64, vtable))
            });
        }
        if items.len == len + 1 {
            unsafe { std::slice::from_raw_parts_mut(items.items, items.len)[at..].rotate_right(1) };
            at += 1;
        }
    }
}

pub unsafe extern "C" fn sunrise_picker_menu_detour(
    items: *mut PickerItems,
    expression: *const c_void,
    has_link: usize,
) -> *mut PickerItems {
    let orig = ORIG_PICKER_MENU.load(Ordering::Acquire);
    if orig.is_null() {
        return items;
    }
    let orig: FnPickerMenu = unsafe { std::mem::transmute(orig) };
    let returned = unsafe { orig(items, expression, has_link) };
    sunrise_abi::ffi_guard!(
        "sunrise_picker_menu_detour",
        {
            let owner = OWNER.lock().clone();
            let kind = unsafe { read_picked_kind(expression as usize) };
            if let (Some(owner), Some(kind), Some(item_new), Some(materializer)) =
                (owner, kind, PICKER_ITEM_NEW.get(), global_materializer())
                && can_choose()
                && is_valid_host_ptr(items)
            {
                let host = materializer.host().as_ref();
                unsafe {
                    push(host, &mut *items, || Some(build_picker_item(*item_new, &owner, kind)));
                }
            }
        },
        fallback => ()
    );
    returned
}

fn can_choose() -> bool {
    [&ORIG_EMOJI_CHOSEN, &ORIG_STICKER_CHOSEN]
        .iter()
        .all(|orig| !orig.load(Ordering::Acquire).is_null())
}

pub unsafe extern "C" fn sunrise_picker_emoji_chosen_detour(
    texts: *const c_void,
    id: *const u8,
    app: usize,
    a: usize,
) -> usize {
    sunrise_abi::ffi_guard!(
        "sunrise_picker_emoji_chosen_detour",
        if let Some(id_at) = (texts as usize).checked_add(CHOSEN_EMOJI_ID) {
            unsafe { on_chosen(ExpressionKind::Emoji, id_at, id) };
        },
        fallback => ()
    );
    unsafe { go_on_choosing(&ORIG_EMOJI_CHOSEN, texts, id, app, a) }
}

pub unsafe extern "C" fn sunrise_picker_sticker_chosen_detour(
    texts: *const c_void,
    id: *const u8,
    app: usize,
    a: usize,
) -> usize {
    sunrise_abi::ffi_guard!(
        "sunrise_picker_sticker_chosen_detour",
        if let Some(id_at) = (texts as usize).checked_add(CHOSEN_STICKER_ID) {
            unsafe { on_chosen(ExpressionKind::Sticker, id_at, id) };
        },
        fallback => ()
    );
    unsafe { go_on_choosing(&ORIG_STICKER_CHOSEN, texts, id, app, a) }
}

unsafe fn on_chosen(kind: ExpressionKind, id_at: usize, item_id: *const u8) {
    if unsafe { read_phoenix_shared_string_24(item_id) } != Some(ITEM_ID) {
        return;
    }
    if let Some((clicked, name)) = unsafe { read_chosen(kind, id_at) } {
        press_escape_in_discord();
        send_clicked(clicked, name);
    }
}

unsafe fn go_on_choosing(
    orig: &AtomicPtr<c_void>,
    texts: *const c_void,
    id: *const u8,
    app: usize,
    a: usize,
) -> usize {
    let orig = orig.load(Ordering::Acquire);
    if orig.is_null() {
        return 0;
    }
    let orig: FnPickerChosen = unsafe { std::mem::transmute(orig) };
    unsafe { orig(texts, id, app, a) }
}

fn build_picker_item(
    item_new: FnPickerItemNew,
    owner: &ExpressionMenuItem,
    kind: ExpressionKind,
) -> [u64; PICKER_ITEM_WORDS] {
    let (label, icon) = look(owner, kind);
    let label = make_phoenix_shared_string_24(label);
    let mut item = [0u64; PICKER_ITEM_WORDS];
    unsafe { item_new(item.as_mut_ptr(), ITEM_ID.as_ptr(), ITEM_ID.len(), &label) };
    if let Some(icon) = discord_icon(icon).and_then(|icon| u16::try_from(icon).ok()) {
        unsafe { item.as_mut_ptr().cast::<u8>().add(PICKER_ICON).cast::<u16>().write(icon) };
    }
    item
}

unsafe fn push<const WORDS: usize>(
    host: &dyn PhoenixHostOps,
    list: &mut ItemList<WORDS>,
    build: impl FnOnce() -> Option<[u64; WORDS]>,
) {
    if list.len > MAX_ITEMS || list.len > list.capacity {
        return;
    }
    if list.capacity > 0 && !is_valid_host_span(list.items, list.capacity) {
        return;
    }
    if list.len == list.capacity && !unsafe { grow(host, list) } {
        return;
    }
    let Some(item) = build() else {
        return;
    };
    unsafe { list.items.add(list.len).write(item) };
    list.len += 1;
}

unsafe fn grow<const WORDS: usize>(host: &dyn PhoenixHostOps, list: &mut ItemList<WORDS>) -> bool {
    if list.len > list.capacity {
        return false;
    }
    let size = std::mem::size_of::<[u64; WORDS]>();
    let align = std::mem::align_of::<[u64; WORDS]>();
    let old_bytes = if list.capacity > 0 {
        if !is_valid_host_span(list.items, list.capacity) {
            return false;
        }
        let Some(bytes) = list.capacity.checked_mul(size) else {
            return false;
        };
        Some(bytes)
    } else {
        None
    };
    let Some(capacity) = list.capacity.checked_mul(2).map(|cap| cap.max(4)) else {
        return false;
    };
    let Some(new_bytes) = capacity.checked_mul(size) else {
        return false;
    };
    let items = host.tracking_alloc(new_bytes, align).cast::<[u64; WORDS]>();
    if !is_valid_host_span(items, capacity) {
        return false;
    }
    if let Some(old_bytes) = old_bytes {
        if list.len > 0 {
            unsafe { std::ptr::copy_nonoverlapping(list.items, items, list.len) };
        }
        host.tracking_dealloc(list.items.cast(), old_bytes, align);
    }
    (list.items, list.capacity) = (items, capacity);
    true
}

fn look(owner: &ExpressionMenuItem, kind: ExpressionKind) -> (&str, &'static str) {
    match kind {
        ExpressionKind::Emoji => (&owner.emoji_label, "icons/ReactionPlus.svg"),
        ExpressionKind::Sticker => (&owner.sticker_label, "icons/StickerPlus.svg"),
    }
}

/// Discord frees it together with the menu.
fn new_closure<T>(host: &dyn PhoenixHostOps, clicked: T) -> Option<*mut ClickClosure<T>> {
    let closure = host
        .tracking_alloc(std::mem::size_of::<ClickClosure<T>>(), 8)
        .cast::<ClickClosure<T>>();
    if !is_valid_host_ptr(closure) {
        return None;
    }
    unsafe {
        closure.write(ClickClosure {
            counters: ClickCounters {
                strong: AtomicUsize::new(1),
                weak: AtomicUsize::new(1),
            },
            clicked,
        });
    }
    Some(closure)
}

unsafe fn build_item(
    host: &dyn PhoenixHostOps,
    bindings: &Bindings,
    owner: &ExpressionMenuItem,
    clicked: Clicked,
) -> Option<[u64; ITEM_WORDS]> {
    let closure = new_closure(host, clicked)?;
    let (label, icon) = look(owner, clicked.kind);
    Some(unsafe { new_item(bindings, ITEM_ID, label, Some(icon), closure as u64, &CLICK_VTABLE) })
}

unsafe fn new_item(
    bindings: &Bindings,
    id: &'static str,
    label: &str,
    icon: Option<&str>,
    closure: u64,
    vtable: &'static ClickVtable,
) -> [u64; ITEM_WORDS] {
    let label = make_phoenix_shared_string_24(label);
    let mut item = [0u64; ITEM_WORDS];
    let mut with_id = [0u64; ITEM_WORDS];
    unsafe {
        (bindings.item_new)(item[PROPS_AT..].as_mut_ptr(), &label, 0, 0);
        item[0] = ACTION;
        item[2] = closure;
        item[3] = vtable as *const ClickVtable as u64;
        (bindings.with_id)(with_id.as_mut_ptr(), item.as_mut_ptr(), id.as_ptr(), id.len());
        let icon = icon.and_then(discord_icon).and_then(|icon| u16::try_from(icon).ok());
        let Some(icon) = icon else {
            return with_id;
        };
        (bindings.with_icon)(item.as_mut_ptr(), with_id.as_mut_ptr(), icon);
    }
    item
}

unsafe extern "C" fn sunrise_clone_clicked(
    clicked: *mut c_void,
    _event: *mut c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_clone_clicked",
        {
            let clicked = clicked.cast::<Clicked>();
            if !is_valid_host_ptr(clicked) {
                return;
            }
            send_clicked(unsafe { *clicked }, None);
        },
        fallback => ()
    )
}

unsafe extern "C" fn sunrise_message_item_clicked(
    clicked: *mut c_void,
    _event: *mut c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_message_item_clicked",
        {
            let clicked = clicked.cast::<MessageClicked>();
            if !is_valid_host_ptr(clicked) {
                return;
            }
            let MessageClicked { key, message } = unsafe { *clicked };
            let owner = MESSAGE_ITEMS
                .lock()
                .iter()
                .find(|it| it.key == key)
                .map(|it| (it.item.plugin_id.clone(), it.item.handler_id));
            if let Some((plugin_id, handler_id)) = owner {
                let event = UiEvent::Submit(message.to_string());
                emit_owned_ui_event(Some(&plugin_id), handler_id, None, None, event);
            }
        },
        fallback => ()
    )
}

fn send_clicked(clicked: Clicked, name: Option<&str>) {
    if let Some(owner) = OWNER.lock().clone() {
        let event = UiEvent::Submit(clicked_json(clicked, name));
        emit_owned_ui_event(Some(&owner.plugin_id), owner.handler_id, None, None, event);
    }
}

fn clicked_json(clicked: Clicked, name: Option<&str>) -> String {
    let format = match clicked.format {
        Format::Png => "png",
        Format::Gif => "gif",
        Format::Lottie => "lottie",
    };
    json!({
        "kind": clicked.kind.as_str(),
        "id": clicked.id.to_string(),
        "animated": clicked.is_animated,
        "format": format,
        "name": name,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interaction::register_owned_ui_event_sink;
    use crate::splicer::SimulatedPhoenixHostOps;

    const LABEL_AT: usize = 144 / 8;
    const ID_AT: usize = 60;
    const PLUGIN: &str = "expression-menu-test";
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    unsafe extern "C" fn item_new(
        props: *mut u64,
        label: *const PhoenixSharedString24,
        _: u8,
        _: u8,
    ) -> *mut u64 {
        unsafe { props.add(LABEL_AT).cast::<PhoenixSharedString24>().write(*label) };
        props
    }

    unsafe extern "C" fn with_id(
        out: *mut u64,
        item: *mut u64,
        id: *const u8,
        len: usize,
    ) -> *mut u64 {
        unsafe {
            std::ptr::copy_nonoverlapping(item, out, ITEM_WORDS);
            out.add(ID_AT).write(id as u64);
            out.add(ID_AT + 1).write(len as u64);
        }
        out
    }

    unsafe extern "C" fn with_icon(out: *mut u64, item: *mut u64, _: u16) -> *mut u64 {
        unsafe { std::ptr::copy_nonoverlapping(item, out, ITEM_WORDS) };
        out
    }

    fn bindings() -> Bindings {
        Bindings { item_new, with_id, with_icon, expression_off: 0x60 }
    }

    fn owner() -> ExpressionMenuItem {
        ExpressionMenuItem {
            plugin_id: PLUGIN.to_owned(),
            emoji_label: "Clone Emoji".to_owned(),
            sticker_label: "Clone Sticker".to_owned(),
            handler_id: 9,
        }
    }

    #[test]
    fn what_was_clicked_is_read_from_the_menu() {
        let url = "https://media.discordapp.net/stickers/1300000000000000301.gif?size=160";
        let emoji = [EMOJI, 1_300_000_000_000_000_300, 1, 0];
        let unicode = [EMOJI | 1, 0, 0, 0];
        let none = [-2i64 as u64, 0, 0, 0];
        let sticker = [
            url.len() as u64,
            url.as_ptr() as u64,
            url.len() as u64,
            1_300_000_000_000_000_301,
        ];
        let read = |words: &[u64; 4]| unsafe { read_clicked(words.as_ptr() as usize) };
        let sent = |words, name| -> serde_json::Value {
            serde_json::from_str(&clicked_json(read(words).unwrap(), name)).unwrap()
        };
        assert_eq!(
            sent(&emoji, Some("cat")),
            json!({
                "kind": "emoji", "id": "1300000000000000300", "animated": true, "format": "png",
                "name": "cat"
            })
        );
        assert_eq!(
            sent(&sticker, None),
            json!({
                "kind": "sticker", "id": "1300000000000000301", "animated": true, "format": "gif",
                "name": null
            })
        );
        assert_eq!(read(&unicode), None);
        assert_eq!(read(&none), None);
        assert_eq!(unsafe { read_clicked(0x100) }, None);
        assert_eq!(sticker_format("https://a.test/stickers/1.json"), Format::Lottie);
        assert_eq!(sticker_format("https://a.test/stickers/1.png?a=b.gif"), Format::Png);
    }

    fn words(text: Option<&str>) -> [usize; 3] {
        text.map_or([NO_TEXT, 0, 0], |text| [text.len(), text.as_ptr() as usize, text.len()])
    }

    #[test]
    fn what_was_clicked_in_the_picker_is_read() {
        let kind = |id: Option<&str>, is_sticker: bool| {
            let mut expression = [0usize; 13];
            expression[3..6].copy_from_slice(&words(id));
            expression[12] = usize::from(is_sticker);
            unsafe { read_picked_kind(expression.as_ptr() as usize) }
        };
        let (emoji, sticker) = (ExpressionKind::Emoji, ExpressionKind::Sticker);
        assert_eq!(kind(Some("300"), false), Some(emoji));
        assert_eq!(kind(Some("301"), true), Some(sticker));
        assert_eq!(kind(None, false), None);

        let read = |kind, id: Option<&str>, markup: Option<&str>, link: Option<&str>| {
            let texts = [words(id), words(markup), words(link)];
            let clicked = unsafe { read_chosen(kind, texts.as_ptr() as usize) };
            clicked.map(|(it, name)| {
                (it.kind, it.id, it.is_animated, it.format, name.map(str::to_owned))
            })
        };
        let cat = Some("cat".to_owned());
        assert_eq!(
            read(emoji, Some("300"), Some("<a:cat:300>"), None),
            Some((emoji, 300, true, Format::Png, cat.clone()))
        );
        assert_eq!(
            read(emoji, Some("300"), Some("<:cat:300>"), None),
            Some((emoji, 300, false, Format::Png, cat))
        );
        let link = "https://media.discordapp.net/stickers/301.png";
        assert_eq!(
            read(sticker, Some("301"), None, Some(link)),
            Some((sticker, 301, false, Format::Png, None))
        );
        assert_eq!(
            read(sticker, Some("301"), None, None),
            Some((sticker, 301, true, Format::Lottie, None))
        );
        assert_eq!(read(emoji, None, None, None), None);
    }

    #[test]
    fn the_pickers_item_has_a_name_an_id_and_an_icon() {
        unsafe extern "C" fn item_new(
            item: *mut u64,
            id: *const u8,
            len: usize,
            label: *const PhoenixSharedString24,
        ) -> *mut u64 {
            unsafe {
                item.write(id as u64);
                item.add(1).write(len as u64);
                item.add(2).cast::<PhoenixSharedString24>().write(*label);
            }
            item
        }
        let item = build_picker_item(item_new, &owner(), ExpressionKind::Emoji);
        let id = unsafe { std::slice::from_raw_parts(item[0] as *const u8, item[1] as usize) };
        assert_eq!(id, ITEM_ID.as_bytes());
        let label = item[2..].as_ptr().cast();
        assert_eq!(unsafe { read_phoenix_shared_string_24(label) }, Some("Clone Emoji"));
    }

    #[test]
    fn the_item_goes_to_the_end_and_a_click_reaches_the_plugin() {
        let _guard = TEST_LOCK.lock();
        *OWNER.lock() = None;
        static SENT: Mutex<Vec<(u32, UiEvent)>> = Mutex::new(Vec::new());
        register_owned_ui_event_sink(|event| {
            if event.plugin_id == PLUGIN {
                SENT.lock().push((event.handler_id, event.event));
            }
        });
        let host = SimulatedPhoenixHostOps::new(64);
        let items = host.tracking_alloc(ITEM_WORDS * 8, 8).cast::<[u64; ITEM_WORDS]>();
        unsafe { items.write([7; ITEM_WORDS]) };
        let mut list = ItemList { capacity: 1, items, len: 1 };
        let clicked = Clicked {
            kind: ExpressionKind::Sticker,
            id: 5,
            is_animated: false,
            format: Format::Png,
        };
        let build = || unsafe { build_item(&host, &bindings(), &owner(), clicked) };
        unsafe { push(&host, &mut list, build) };

        assert_eq!((list.len, list.capacity), (2, 4));
        let shown = unsafe { std::slice::from_raw_parts(list.items, list.len) };
        assert_eq!(shown[0], [7; ITEM_WORDS]);
        assert_eq!(shown[1][0], ACTION);
        let label = shown[1][PROPS_AT + LABEL_AT..].as_ptr().cast();
        assert_eq!(unsafe { read_phoenix_shared_string_24(label) }, Some("Clone Sticker"));
        assert_eq!(shown[1][ID_AT + 1], ITEM_ID.len() as u64);

        assert!(show_expression_menu_item(owner()).is_ok());
        let data = shown[1][2] as usize + std::mem::size_of::<ClickCounters>();
        let nothing = std::ptr::null_mut();
        let click = || unsafe {
            (CLICK_VTABLE.call)(data as *mut c_void, nothing, nothing, nothing);
        };
        click();
        hide_expression_menu_item("another");
        click();
        hide_expression_menu_item(PLUGIN);
        click();
        let sent = UiEvent::Submit(clicked_json(clicked, None));
        assert_eq!(std::mem::take(&mut *SENT.lock()), [(9, sent.clone()), (9, sent)]);
    }

    #[test]
    fn another_plugin_cannot_hijack_the_expression_menu_slot() {
        let _guard = TEST_LOCK.lock();
        *OWNER.lock() = None;
        const PLUGIN_A: &str = "expression-menu-owner-a";
        const PLUGIN_B: &str = "expression-menu-owner-b";
        static SENT: Mutex<Vec<(String, u32, UiEvent)>> = Mutex::new(Vec::new());
        register_owned_ui_event_sink(|event| {
            if event.plugin_id == PLUGIN_A || event.plugin_id == PLUGIN_B {
                SENT.lock().push((event.plugin_id, event.handler_id, event.event));
            }
        });

        let item_a = ExpressionMenuItem {
            plugin_id: PLUGIN_A.to_owned(),
            emoji_label: "Clone Emoji A".to_owned(),
            sticker_label: "Clone Sticker A".to_owned(),
            handler_id: 11,
        };
        let item_a_updated = ExpressionMenuItem {
            plugin_id: PLUGIN_A.to_owned(),
            emoji_label: "Copy Emoji A".to_owned(),
            sticker_label: "Copy Sticker A".to_owned(),
            handler_id: 12,
        };
        let item_b = ExpressionMenuItem {
            plugin_id: PLUGIN_B.to_owned(),
            emoji_label: "Steal Emoji B".to_owned(),
            sticker_label: "Steal Sticker B".to_owned(),
            handler_id: 22,
        };
        let clicked = Clicked {
            kind: ExpressionKind::Emoji,
            id: 42,
            is_animated: false,
            format: Format::Png,
        };
        let expected_event = UiEvent::Submit(clicked_json(clicked, None));

        assert!(show_expression_menu_item(item_a).is_ok());
        // Same owning plugin can update its own registration idempotently.
        assert!(show_expression_menu_item(item_a_updated.clone()).is_ok());
        assert_eq!(OWNER.lock().as_ref(), Some(&item_a_updated));

        // Another plugin must be rejected and cannot overwrite OWNER or intercept clicks.
        let err = show_expression_menu_item(item_b.clone()).unwrap_err();
        assert!(err.contains(PLUGIN_A), "unexpected error: {err}");
        assert_eq!(OWNER.lock().as_ref(), Some(&item_a_updated));

        send_clicked(clicked, None);
        assert_eq!(
            std::mem::take(&mut *SENT.lock()),
            [(PLUGIN_A.to_owned(), 12, expected_event.clone())]
        );

        // Non-owner hide must not release the slot.
        hide_expression_menu_item(PLUGIN_B);
        assert_eq!(OWNER.lock().as_ref(), Some(&item_a_updated));

        // Owner hide releases the slot so Plugin B can claim it afterward.
        hide_expression_menu_item(PLUGIN_A);
        assert!(OWNER.lock().is_none());
        assert!(show_expression_menu_item(item_b.clone()).is_ok());
        assert_eq!(OWNER.lock().as_ref(), Some(&item_b));

        send_clicked(clicked, None);
        assert_eq!(std::mem::take(&mut *SENT.lock()), [(PLUGIN_B.to_owned(), 22, expected_event)]);

        hide_expression_menu_item(PLUGIN_B);
        assert!(OWNER.lock().is_none());
    }

    #[test]
    fn a_plugins_item_is_only_in_the_menu_of_its_messages() {
        const LOGGER: &str = "message-menu-test";
        static SENT: Mutex<Vec<(u32, UiEvent)>> = Mutex::new(Vec::new());
        register_owned_ui_event_sink(|event| {
            if event.plugin_id == LOGGER {
                SENT.lock().push((event.handler_id, event.event));
            }
        });
        let host = SimulatedPhoenixHostOps::new(64);
        let mut list = ItemList { capacity: 0, items: std::ptr::dangling_mut(), len: 0 };
        for tag in [ACTION, SEPARATOR, ACTION] {
            unsafe { push(&host, &mut list, || Some([tag; ITEM_WORDS])) };
        }
        let item = MessageMenuItem {
            plugin_id: LOGGER.to_owned(),
            handler_id: 4,
            label: "Clear history".to_owned(),
            icon: None,
        };
        add_message_menu_item(item.clone());
        show_message_menu_item(LOGGER, 4, Some(vec![5, 6, 7]), true);
        show_message_menu_item(LOGGER, 4, Some(vec![6]), false);
        show_message_menu_item(LOGGER, 3, Some(vec![6]), true);
        let open = |list: &mut MessageItems, message| unsafe {
            add_message_items(&host, &bindings(), list, message);
            list.len
        };
        assert_eq!(open(&mut list, 6), 3);
        assert_eq!(open(&mut list, 5), 4);

        let shown = unsafe { std::slice::from_raw_parts(list.items, list.len) };
        let tags = shown.iter().map(|item| item[0]).collect::<Vec<_>>();
        assert_eq!(tags, [ACTION, ACTION, SEPARATOR, ACTION]);
        assert_eq!((shown[0], shown[3]), ([ACTION; ITEM_WORDS], [ACTION; ITEM_WORDS]));
        let label = shown[1][PROPS_AT + LABEL_AT..].as_ptr().cast();
        assert_eq!(unsafe { read_phoenix_shared_string_24(label) }, Some("Clear history"));
        assert_eq!(shown[1][ID_AT + 1], MESSAGE_ITEM_IDS[0].len() as u64);
        let data = shown[1][2] as usize + std::mem::size_of::<ClickCounters>();
        let nothing = std::ptr::null_mut();
        let click = || unsafe {
            (MESSAGE_CLICK_VTABLE.call)(data as *mut c_void, nothing, nothing, nothing);
        };
        click();
        remove_message_menu_items(LOGGER, Some(3));
        click();
        assert_eq!(
            std::mem::take(&mut *SENT.lock()),
            [(4, UiEvent::Submit("5".to_owned())), (4, UiEvent::Submit("5".to_owned()))]
        );

        show_message_menu_item(LOGGER, 4, None, false);
        assert_eq!(open(&mut list, 7), 4);
        show_message_menu_item(LOGGER, 4, Some(vec![7]), true);
        add_message_menu_item(item);
        assert_eq!(open(&mut list, 7), 4);
        remove_message_menu_items(LOGGER, None);
        click();
        assert!(SENT.lock().is_empty());
    }

    struct FixedAllocHost {
        inner: SimulatedPhoenixHostOps,
        returned_ptr: usize,
        alloc_calls: AtomicUsize,
        dealloc_calls: AtomicUsize,
    }

    impl FixedAllocHost {
        fn new(returned_ptr: usize) -> Self {
            Self {
                inner: SimulatedPhoenixHostOps::new(64),
                returned_ptr,
                alloc_calls: AtomicUsize::new(0),
                dealloc_calls: AtomicUsize::new(0),
            }
        }
    }

    impl PhoenixHostOps for FixedAllocHost {
        fn tracking_alloc(&self, _size: usize, _align: usize) -> *mut u8 {
            self.alloc_calls.fetch_add(1, Ordering::Relaxed);
            self.returned_ptr as *mut u8
        }

        fn tracking_dealloc(&self, _ptr: *mut u8, _size: usize, _align: usize) {
            self.dealloc_calls.fetch_add(1, Ordering::Relaxed);
        }

        fn read_live_bytes(&self) -> i64 {
            self.inner.read_live_bytes()
        }

        fn gpui_div_new(&self, out_div: &mut [u8; crate::splicer::PHOENIX_DIV_SIZE]) {
            self.inner.gpui_div_new(out_div);
        }

        fn gpui_div_into_any(
            &self,
            div_buf: &mut [u8; crate::splicer::PHOENIX_DIV_SIZE],
        ) -> crate::splicer::PhoenixAnyElement {
            self.inner.gpui_div_into_any(div_buf)
        }

        fn gpui_style_default(
            &self,
            out_style: &mut [u8; crate::seams::STYLE_REFINEMENT_SIZE],
        ) {
            self.inner.gpui_style_default(out_style);
        }

        fn div_children_offset(&self) -> usize {
            self.inner.div_children_offset()
        }

        fn interactivity_style_ptr_offset(&self) -> usize {
            self.inner.interactivity_style_ptr_offset()
        }

        fn release_any_element(&self, elem: crate::splicer::PhoenixAnyElement) {
            self.inner.release_any_element(elem);
        }
    }

    #[test]
    fn host_pointer_and_span_validation_rejects_invalid_pointers() {
        use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};

        let aligned = [0u64; 4];
        assert!(is_valid_host_ptr(aligned.as_ptr()));
        assert!(is_valid_host_span(aligned.as_ptr(), 4));

        // Null and zero-count spans.
        assert!(!is_valid_host_ptr(std::ptr::null::<u64>()));
        assert!(!is_valid_host_span(aligned.as_ptr(), 0));

        // Misaligned pointer.
        let unaligned = unsafe { (aligned.as_ptr() as *const u8).add(1) as *const u64 };
        assert!(!is_valid_host_ptr(unaligned));
        assert!(!is_valid_host_span(unaligned, 1));

        // Out-of-range low and high pointers, plus span crossing MAX_VALID_USER_PTR.
        assert!(!is_valid_host_ptr((MIN_VALID_USER_PTR - 8) as *const u64));
        assert!(!is_valid_host_ptr((MAX_VALID_USER_PTR + 1) as *const u64));
        let near_max = (MAX_VALID_USER_PTR & !7) as *const u64;
        assert!(!is_valid_host_span(near_max, 2));

        // Multiplication overflow.
        assert!(!is_valid_host_span(aligned.as_ptr(), usize::MAX));
    }

    #[test]
    fn push_and_grow_reject_invalid_buffers_and_handle_empty_capacity_safely() {
        use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};

        let host = SimulatedPhoenixHostOps::new(64);
        let mut backing = [[0u64; 2]; 4];
        let unaligned = unsafe { (backing.as_mut_ptr() as *mut u8).add(1) as *mut [u64; 2] };
        let invalid_ptrs: [*mut [u64; 2]; 4] = [
            std::ptr::null_mut(),
            unaligned,
            (MIN_VALID_USER_PTR - 8) as *mut [u64; 2],
            (MAX_VALID_USER_PTR & !7) as *mut [u64; 2],
        ];

        for bad_ptr in invalid_ptrs {
            // push with capacity > 0 and invalid items must bail out without calling build.
            let mut list = ItemList { capacity: 2, items: bad_ptr, len: 0 };
            let mut built = false;
            unsafe {
                push(&host, &mut list, || {
                    built = true;
                    Some([1, 2])
                });
            }
            assert!(!built);
            assert_eq!((list.len, list.capacity, list.items), (0, 2, bad_ptr));

            // grow with capacity > 0 and invalid items must return false without mutating list.
            let mut full = ItemList { capacity: 1, items: bad_ptr, len: 1 };
            assert!(!unsafe { grow(&host, &mut full) });
            assert_eq!((full.len, full.capacity, full.items), (1, 1, bad_ptr));
        }

        // capacity == 0 with null or sentinel items pointer is allowed in push.
        for empty_ptr in [std::ptr::null_mut(), 0x8 as *mut [u64; 2]] {
            let mut empty = ItemList { capacity: 0, items: empty_ptr, len: 0 };
            unsafe { push(&host, &mut empty, || Some([42, 99])) };
            assert_eq!((empty.len, empty.capacity), (1, 4));
            assert!(is_valid_host_span(empty.items, empty.capacity));
            let shown = unsafe { std::slice::from_raw_parts(empty.items, empty.len) };
            assert_eq!(shown, &[[42, 99]]);
        }

        // grow with capacity > 0 and len == 0 skips copy_nonoverlapping but still deallocates.
        let valid_old = host.tracking_alloc(std::mem::size_of::<[u64; 2]>(), 8).cast::<[u64; 2]>();
        let mut zero_len = ItemList { capacity: 1, items: valid_old, len: 0 };
        assert!(unsafe { grow(&host, &mut zero_len) });
        assert_eq!((zero_len.len, zero_len.capacity), (0, 4));
        assert!(is_valid_host_span(zero_len.items, zero_len.capacity));

        // grow rejects overflowing capacity multiplication.
        let mut overflow = ItemList { capacity: usize::MAX, items: backing.as_mut_ptr(), len: 0 };
        assert!(!unsafe { grow(&host, &mut overflow) });
        assert_eq!((overflow.len, overflow.capacity), (0, usize::MAX));

        // grow rejects invalid pointers returned by host.tracking_alloc without deallocating old buffer.
        for bad_alloc in [0usize, unaligned as usize, 0x100, MAX_VALID_USER_PTR & !7] {
            let bad_host = FixedAllocHost::new(bad_alloc);
            let mut list = ItemList { capacity: 1, items: backing.as_mut_ptr(), len: 1 };
            assert!(!unsafe { grow(&bad_host, &mut list) });
            assert_eq!(bad_host.alloc_calls.load(Ordering::Relaxed), 1);
            assert_eq!(bad_host.dealloc_calls.load(Ordering::Relaxed), 0);
            assert_eq!((list.len, list.capacity, list.items), (1, 1, backing.as_mut_ptr()));
        }
    }

    #[test]
    fn click_callbacks_ignore_invalid_pointers() {
        use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};

        let nothing = std::ptr::null_mut();
        let aligned = [0u64; std::mem::size_of::<Clicked>().div_ceil(8) + 1];
        let unaligned = unsafe { aligned.as_ptr().cast::<u8>().add(1) as *mut c_void };
        let invalid_ptrs: [*mut c_void; 5] = [
            std::ptr::null_mut(),
            unaligned,
            (MIN_VALID_USER_PTR - 8) as *mut c_void,
            (MAX_VALID_USER_PTR + 1) as *mut c_void,
            (MAX_VALID_USER_PTR & !7) as *mut c_void,
        ];
        for ptr in invalid_ptrs {
            unsafe { sunrise_clone_clicked(ptr, nothing, nothing, nothing) };
            unsafe { sunrise_message_item_clicked(ptr, nothing, nothing, nothing) };
        }
    }

    #[test]
    fn picker_readers_reject_overflowing_offsets() {
        assert_eq!(unsafe { read_picked_kind(usize::MAX) }, None);
        assert_eq!(unsafe { read_picked_kind(usize::MAX - PICKER_ID + 1) }, None);

        assert_eq!(unsafe { read_chosen(ExpressionKind::Emoji, usize::MAX) }, None);
        assert_eq!(
            unsafe { read_chosen(ExpressionKind::Emoji, usize::MAX - CHOSEN_MARKUP_AFTER_ID + 1) },
            None
        );
        assert_eq!(
            unsafe { read_chosen(ExpressionKind::Sticker, usize::MAX - CHOSEN_LINK_AFTER_ID + 1) },
            None
        );
    }
}
