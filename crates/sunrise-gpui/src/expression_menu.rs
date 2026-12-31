use parking_lot::Mutex;
use serde_json::json;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use sunrise_abi::{
    ExpressionKind, ExpressionMenuItem, LocatorTable, MenuTarget, MenuType, OFF_MENU_EXPRESSION,
    OFF_MENU_MESSAGE, RVA_MENU_ITEM_NEW, RVA_MENU_ITEM_WITH_ICON, RVA_MENU_ITEM_WITH_ID,
    RVA_PICKER_ITEM_NEW, Snowflake, UiEvent,
};

use crate::context_menu::add_items_for;
use crate::ffi_guard::{
    bounded_raw_slice, checked_aligned_user_ptr, checked_aligned_user_ptr_mut, checked_read_at,
    checked_user_add, validate_typed_slice_bounds,
};
use crate::interaction::emit_owned_ui_event;
use crate::settings_nav::read_phoenix_shared_string_24;
use crate::settings_shell::{
    PhoenixSharedString24, make_counted_shared_string_24, make_phoenix_shared_string_24,
};
use crate::splicer::{PhoenixHostOps, global_materializer};
use crate::title_bar::{ClickCounters, ClickVtable, drop_nothing};
use crate::title_bar_buttons::discord_icon;
use crate::wndproc::press_escape_in_discord;

pub(crate) const ITEM_WORDS: usize = 0x220 / 8;
pub(crate) const PROPS_AT: usize = 4;
const ACTION: u64 = 2;
pub(crate) const SEPARATOR: u64 = 4;
const ITEM_ID: &str = "sunrise-clone";
const MAX_ITEMS: usize = 256;
const MAX_CAPACITY: usize = 4096;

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
    pub(crate) capacity: usize,
    pub(crate) items: *mut [u64; WORDS],
    pub(crate) len: usize,
}

pub(crate) type MessageItems = ItemList<ITEM_WORDS>;
type PickerItems = ItemList<PICKER_ITEM_WORDS>;

#[derive(Clone, Copy)]
pub(crate) struct Bindings {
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

#[repr(C)]
pub struct ClickClosure<T> {
    counters: ClickCounters,
    clicked: T,
}

static BINDINGS: OnceLock<Bindings> = OnceLock::new();
static ORIG_ITEMS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static PICKER_ITEM_NEW: OnceLock<FnPickerItemNew> = OnceLock::new();
static ORIG_PICKER_MENU: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_EMOJI_CHOSEN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_STICKER_CHOSEN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static OWNER: Mutex<Option<ExpressionMenuItem>> = Mutex::new(None);
static MESSAGE_OFF: OnceLock<usize> = OnceLock::new();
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

pub(crate) fn bindings() -> Option<&'static Bindings> {
    BINDINGS.get()
}

pub(crate) fn is_message_known() -> bool {
    MESSAGE_OFF.get().is_some_and(|off| *off >= 8)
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
        let id_at = checked_user_add(expression, PICKER_ID)?;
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
            checked_user_add(id_at, CHOSEN_MARKUP_AFTER_ID).and_then(|at| read_text(at)),
            checked_user_add(id_at, CHOSEN_LINK_AFTER_ID).and_then(|at| read_text(at)),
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
            bindings
                .and_then(|bindings| checked_user_add(props as usize, bindings.expression_off))
                .and_then(|at| unsafe { read_clicked(at) })
        },
        fallback => None
    );
    let message = sunrise_abi::ffi_guard!(
        "sunrise_message_menu_message",
        {
            let channel_off = MESSAGE_OFF.get().and_then(|off| off.checked_sub(8));
            channel_off.and_then(|off| unsafe {
                checked_read_at::<[Snowflake; 2]>(props as usize, off)
            })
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
                {
                    let host = materializer.host().as_ref();
                    unsafe {
                        push_raw(host, items, || build_item(host, bindings, &owner, clicked));
                    }
                }
            },
            fallback => ()
        );
    }
    if let Some([channel, message]) = message {
        sunrise_abi::ffi_guard!(
            "sunrise_message_menu_item",
            if let (Some(materializer), Some(items)) = (
                global_materializer(),
                checked_aligned_user_ptr_mut::<MessageItems>(items as usize),
            ) {
                let target = MenuTarget {
                    message_id: Some(message),
                    channel_id: Some(channel),
                    ..MenuTarget::new(MenuType::Message)
                };
                unsafe { add_items_for(materializer.host().as_ref(), &mut *items, target) };
            },
            fallback => ()
        );
    }
    returned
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
            {
                let host = materializer.host().as_ref();
                unsafe {
                    push_raw(host, items, || Some(build_picker_item(*item_new, &owner, kind)));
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
        if let Some(id_at) = checked_user_add(texts as usize, CHOSEN_EMOJI_ID) {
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
        if let Some(id_at) = checked_user_add(texts as usize, CHOSEN_STICKER_ID) {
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

pub(crate) fn is_usable<const WORDS: usize>(list: &ItemList<WORDS>) -> bool {
    let (at, capacity) = (list.items as usize, list.capacity);
    let align = std::mem::align_of::<[u64; WORDS]>();
    list.len <= MAX_ITEMS
        && list.len <= capacity
        && if capacity == 0 {
            at != 0 && at.is_multiple_of(align)
        } else {
            validate_typed_slice_bounds::<[u64; WORDS]>(at, capacity, MAX_CAPACITY)
        }
}

unsafe fn push_raw<const WORDS: usize>(
    host: &dyn PhoenixHostOps,
    items: *mut ItemList<WORDS>,
    build: impl FnOnce() -> Option<[u64; WORDS]>,
) {
    let Some(items) = checked_aligned_user_ptr_mut::<ItemList<WORDS>>(items as usize) else {
        return;
    };
    unsafe { push(host, &mut *items, build) };
}

pub(crate) unsafe fn push<const WORDS: usize>(
    host: &dyn PhoenixHostOps,
    list: &mut ItemList<WORDS>,
    build: impl FnOnce() -> Option<[u64; WORDS]>,
) {
    if !is_usable(list) {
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
    let size = std::mem::size_of::<[u64; WORDS]>();
    let Some(capacity) = list.capacity.checked_mul(2).map(|cap| cap.max(4)) else {
        return false;
    };
    let Some(new_bytes) = capacity.checked_mul(size) else {
        return false;
    };
    if new_bytes > isize::MAX as usize {
        return false;
    }
    let old_bytes = if list.capacity > 0 {
        let Some(bytes) = list.capacity.checked_mul(size) else {
            return false;
        };
        bytes
    } else {
        0
    };
    let items = host.tracking_alloc(new_bytes, 8).cast::<[u64; WORDS]>();
    if items.is_null() {
        return false;
    }
    if list.capacity > 0 {
        unsafe { std::ptr::copy_nonoverlapping(list.items, items, list.len) };
        host.tracking_dealloc(list.items.cast(), old_bytes, 8);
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
pub(crate) fn new_closure<T>(host: &dyn PhoenixHostOps, clicked: T) -> Option<*mut ClickClosure<T>> {
    let closure = host
        .tracking_alloc(std::mem::size_of::<ClickClosure<T>>(), 8)
        .cast::<ClickClosure<T>>();
    if closure.is_null() {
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

pub(crate) unsafe fn new_item(
    bindings: &Bindings,
    id: &str,
    label: &str,
    icon: Option<&str>,
    closure: u64,
    vtable: &'static ClickVtable,
) -> [u64; ITEM_WORDS] {
    let label = make_counted_shared_string_24(label);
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
        if let Some(clicked) = checked_aligned_user_ptr::<Clicked>(clicked as usize) {
            send_clicked(unsafe { *clicked }, None);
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
pub(crate) mod tests {
    use super::*;
    use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};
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

    pub(crate) const ACTION_ITEM: u64 = ACTION;
    pub(crate) const LABEL_WORD: usize = PROPS_AT + LABEL_AT;

    pub(crate) fn use_test_bindings() {
        let _ = BINDINGS.set(bindings());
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
    fn a_list_with_a_bad_pointer_is_left_alone() {
        let host = SimulatedPhoenixHostOps::new(64);
        for at in [0, 8, MIN_VALID_USER_PTR + 1, MAX_VALID_USER_PTR & !7] {
            let mut list = ItemList { capacity: 2, items: at as *mut [u64; ITEM_WORDS], len: 1 };
            let mut is_built = false;
            unsafe {
                push(&host, &mut list, || {
                    is_built = true;
                    Some([ACTION; ITEM_WORDS])
                });
            }
            assert!(!is_built);
            assert_eq!((list.capacity, list.items as usize, list.len), (2, at, 1));
        }

        let mut list = ItemList { capacity: 0, items: std::ptr::dangling_mut(), len: 0 };
        unsafe { push(&host, &mut list, || Some([ACTION; ITEM_WORDS])) };
        assert_eq!((list.capacity, list.len), (4, 1));
        assert_eq!(unsafe { *list.items }, [ACTION; ITEM_WORDS]);
    }

    #[test]
    fn zero_capacity_list_rejects_null_and_misaligned_and_caps_capacity() {
        let host = SimulatedPhoenixHostOps::new(64);
        for bad in [0usize, 1, 4, MIN_VALID_USER_PTR + 1] {
            let mut list =
                ItemList::<ITEM_WORDS> { capacity: 0, items: bad as *mut [u64; ITEM_WORDS], len: 0 };
            assert!(!is_usable(&list), "zero-capacity ptr {bad:#x} must be rejected");
            let mut built = false;
            unsafe {
                push(&host, &mut list, || {
                    built = true;
                    Some([ACTION; ITEM_WORDS])
                });
            }
            assert!(!built);
            assert_eq!((list.capacity, list.items as usize, list.len), (0, bad, 0));
        }

        // Capacity above MAX_CAPACITY is rejected even with a valid aligned pointer.
        let backing = [[0u64; ITEM_WORDS]; 1];
        let oversized = ItemList::<ITEM_WORDS> {
            capacity: MAX_CAPACITY + 1,
            items: backing.as_ptr() as *mut [u64; ITEM_WORDS],
            len: 0,
        };
        assert!(!is_usable(&oversized));
    }

    #[test]
    fn grow_rejects_overflowing_capacity_and_byte_size_without_allocating() {
        let host = SimulatedPhoenixHostOps::new(64);
        let size = std::mem::size_of::<[u64; ITEM_WORDS]>();
        let overflowing_caps = [
            usize::MAX,
            usize::MAX / 2 + 1,
            (isize::MAX as usize / size) + 1,
            isize::MAX as usize / size,
        ];
        for cap in overflowing_caps {
            let mut list = ItemList::<ITEM_WORDS> {
                capacity: cap,
                items: std::ptr::dangling_mut(),
                len: 0,
            };
            assert!(!unsafe { grow(&host, &mut list) }, "cap {cap} should fail grow");
            assert_eq!(list.capacity, cap);
            assert_eq!(list.items, std::ptr::dangling_mut());
        }
    }

    #[test]
    fn raw_items_and_clicked_pointers_reject_null_misaligned_and_out_of_range() {
        let _guard = TEST_LOCK.lock();
        *OWNER.lock() = Some(owner());
        static SENT: Mutex<Vec<UiEvent>> = Mutex::new(Vec::new());
        register_owned_ui_event_sink(|event| {
            if event.plugin_id == PLUGIN {
                SENT.lock().push(event.event);
            }
        });

        let host = SimulatedPhoenixHostOps::new(64);
        let mut valid_list =
            MessageItems { capacity: 0, items: std::ptr::dangling_mut(), len: 0 };
        let valid_addr = &raw mut valid_list as usize;
        let last_aligned = MAX_VALID_USER_PTR & !7;
        for bad in [
            0usize,
            MIN_VALID_USER_PTR - 8,
            valid_addr + 1,
            last_aligned,
            MAX_VALID_USER_PTR + 1,
        ] {
            let mut built = false;
            unsafe {
                push_raw(&host, bad as *mut MessageItems, || {
                    built = true;
                    Some([ACTION; ITEM_WORDS])
                });
            }
            assert!(!built, "bad items ptr {bad:#x} must not build");
        }
        unsafe { push_raw(&host, &raw mut valid_list, || Some([ACTION; ITEM_WORDS])) };
        assert_eq!(valid_list.len, 1);

        let clicked = Clicked {
            kind: ExpressionKind::Emoji,
            id: 77,
            is_animated: false,
            format: Format::Png,
        };
        let clicked_addr = &raw const clicked as usize;
        let nothing = std::ptr::null_mut();
        for bad in [
            0usize,
            MIN_VALID_USER_PTR - 8,
            clicked_addr + 1,
            last_aligned,
            MAX_VALID_USER_PTR + 1,
        ] {
            unsafe { sunrise_clone_clicked(bad as *mut c_void, nothing, nothing, nothing) };
        }
        assert!(SENT.lock().is_empty());

        unsafe { sunrise_clone_clicked(clicked_addr as *mut c_void, nothing, nothing, nothing) };
        assert_eq!(SENT.lock().len(), 1);
        SENT.lock().clear();
        *OWNER.lock() = None;
    }

    #[test]
    fn overflowing_offset_additions_return_none_without_wrapping() {
        assert_eq!(unsafe { read_picked_kind(usize::MAX - PICKER_ID + 1) }, None);
        assert_eq!(unsafe { read_picked_kind(MAX_VALID_USER_PTR - PICKER_ID + 1) }, None);
        assert_eq!(unsafe { read_picked_kind(0) }, None);

        assert_eq!(unsafe { read_chosen(ExpressionKind::Emoji, usize::MAX) }, None);
        assert_eq!(
            unsafe { read_chosen(ExpressionKind::Sticker, MAX_VALID_USER_PTR - 8) },
            None
        );

        let id = [0u8; 24];
        unsafe {
            assert_eq!(
                sunrise_picker_emoji_chosen_detour(
                    (usize::MAX - CHOSEN_EMOJI_ID + 1) as *const c_void,
                    id.as_ptr(),
                    0,
                    0,
                ),
                0
            );
            assert_eq!(
                sunrise_picker_sticker_chosen_detour(
                    (usize::MAX - CHOSEN_STICKER_ID + 1) as *const c_void,
                    id.as_ptr(),
                    0,
                    0,
                ),
                0
            );
        }
    }
}
