use std::cell::Cell;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use parking_lot::Mutex;
use smallvec::SmallVec;
use sunrise_abi::{
    AVATAR_COLORS_DOT, AVATAR_COLORS_HAS_DOT, AVATAR_COLORS_SIZE, AvatarLayout, DisplayValue,
    GPUI_AVATAR, GPUI_AVATAR_OTHER_NAME, GPUI_AVATAR_PLAYER, LengthValue, NODE_AVATAR, PERSON_PICTURE_SIZE,
    PERSON_PICTURE_USER, PICTURE_TO_LOAD, PLAYER_CONTENT, PLAYER_HAS_ADDRESS, PositionValue,
    Snowflake, TaffyPatch, VisualStylePatch,
};

use crate::decorate::{HostTree, fill_host_div, global_decorations};
use crate::dom_mutations::mutation_engine;
use crate::ffi_guard;
use crate::node_tree::{HostId, add_to_node, shared_text, user_of_profile};
use crate::seams::{ManaThemeTokens, StyleRefinementPatcher, global_seam_coordinator};
use crate::theme_tokens::MIN_VALID_USER_PTR;
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, global_materializer,
    patch_div_style_with, push_child_into_phoenix_div,
};

pub(crate) const DOT_PREFIX: &str = "avatar-status-";

const MIN_ID_DIGITS: usize = 15;
const OWN_AVATARS: [&[u8]; 2] = [b"user-panel-avatar", b"account-popout-avatar"];
const PROFILE_AVATAR: &[u8] = b"profile-card-avatar-face";
const DIRECT_MESSAGE_AVATAR: &[u8] = b"dm-avatar";

const NAMED: u8 = 2;
const NAMED_AND_NUMBERED: u8 = 5;
const RC_HEADER: usize = 0x10;

const ONLINE: u8 = 0;
const IDLE: u8 = 1;
const DO_NOT_DISTURB: u8 = 2;
const STREAMING: u8 = 4;

const DOTS: [(f32, f32, f32); 13] = [
    (6.0, 2.0, 0.0),
    (6.0, 2.0, 0.0),
    (8.0, 3.0, 0.0),
    (10.0, 3.0, 0.0),
    (12.0, 4.0, 0.0),
    (12.0, 4.0, 0.0),
    (12.0, 4.0, 0.0),
    (14.0, 4.0, 2.0),
    (16.0, 6.0, 4.0),
    (16.0, 6.0, 4.0),
    (20.0, 8.0, 6.0),
    (24.0, 8.0, 8.0),
    (30.0, 10.0, 10.0),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct DotSize(u8);

impl DotSize {
    pub fn new(number: u8) -> Option<Self> {
        (usize::from(number) < DOTS.len()).then_some(Self(number))
    }

    pub fn number(self) -> u8 {
        self.0
    }

    pub fn width(self) -> f32 {
        let (dot, _, _) = DOTS[usize::from(self.0)];
        dot + 2.0
    }

    pub fn style(self) -> TaffyPatch {
        let (dot, _, from_corner) = DOTS[usize::from(self.0)];
        let width = LengthValue::Px(self.width());
        let corner = Some(LengthValue::Px(from_corner + (dot - self.width()) / 2.0));
        TaffyPatch {
            position: Some(PositionValue::Absolute),
            inset: Some([None, corner, corner, None]),
            width: Some(width),
            height: Some(width),
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Person {
    Id(Snowflake),
    Own,
}

fn person_in_address(address: &str) -> Option<Snowflake> {
    let parts: Vec<&str> = address.split('/').collect();
    parts.windows(2).enumerate().find_map(|(at, pair)| {
        let is_person = match pair[0] {
            "avatars" => true,
            "users" => parts.get(at + 2) == Some(&"avatars"),
            _ => false,
        };
        is_person.then(|| long_number(pair[1])).flatten()
    })
}

fn number_of_default_picture(address: &str) -> Option<u64> {
    let (_, file) = address.split_once("/embed/avatars/")?;
    file.split_once('.')?.0.parse().ok()
}

fn default_picture_of(person: Snowflake) -> u64 {
    const DEFAULT_PICTURES: u64 = 6;
    (person >> 22) % DEFAULT_PICTURES
}

fn person_in_name(name: &str) -> Option<Snowflake> {
    name.rsplit('-').find_map(long_number)
}

fn long_number(text: &str) -> Option<Snowflake> {
    let is_id = text.len() >= MIN_ID_DIGITS && text.bytes().all(|c| c.is_ascii_digit());
    is_id.then(|| text.parse().ok()).flatten()
}

fn is_plausible(address: usize) -> bool {
    address >= MIN_VALID_USER_PTR && address % 8 == 0
}

unsafe fn person_to_load(at: usize) -> Option<Snowflake> {
    let [kind, picture, table]: [usize; 3] = unsafe { read_at(at, 0) };
    if kind != PICTURE_TO_LOAD || !is_plausible(picture) || !is_plausible(table) {
        return None;
    }
    let [drop_picture, size]: [usize; 2] = unsafe { read_at(table, 0) };
    let is_person = drop_picture == DROP_PERSON_PICTURE.load(Ordering::Relaxed)
        && size == PERSON_PICTURE_SIZE - RC_HEADER;
    is_person.then(|| unsafe { read_at(picture, PERSON_PICTURE_USER) })
}

unsafe fn person_in_player(player: usize) -> Option<Snowflake> {
    if !is_plausible(player) {
        return None;
    }
    let content = player + PLAYER_CONTENT;
    let person = if unsafe { read_at::<usize>(content, 0) } == PLAYER_HAS_ADDRESS {
        let address = unsafe { shared_text(content + 8) };
        address.and_then(|text| person_in_address(std::str::from_utf8(text).ok()?))
    } else {
        unsafe { person_to_load(content) }
    };
    let in_panel = || {
        let shown = IN_PANEL.lock();
        shown.iter().find(|(known, _)| *known == player).map(|&(_, person)| person)
    };
    person.or_else(in_panel)
}

#[derive(Clone, Copy)]
enum Kind {
    Node,
    Gpui,
}

#[derive(Clone, Copy)]
struct Avatar {
    at: usize,
    kind: Kind,
}

unsafe fn read_at<T: Copy>(at: usize, offset: usize) -> T {
    unsafe { ((at + offset) as *const T).read_unaligned() }
}

unsafe fn write_at<T>(at: usize, offset: usize, value: T) {
    unsafe { ((at + offset) as *mut T).write_unaligned(value) };
}

impl Avatar {
    fn new(at: *const u8, kind: Kind) -> Option<Self> {
        let at = at as usize;
        (at >= MIN_VALID_USER_PTR && at % 8 == 0).then_some(Self { at, kind })
    }

    fn layout(self) -> &'static AvatarLayout {
        match self.kind {
            Kind::Node => &NODE_AVATAR,
            Kind::Gpui => &GPUI_AVATAR,
        }
    }

    unsafe fn dot(self) -> Option<DotSize> {
        let layout = self.layout();
        let byte = |offset: usize| unsafe { read_at::<u8>(self.at, offset) };
        let status = byte(layout.status);
        let has_dot = matches!(status, ONLINE | IDLE | DO_NOT_DISTURB | STREAMING);
        let has_other_shape = byte(layout.is_typing) != 0
            || (status == ONLINE && (byte(layout.is_on_phone) != 0 || byte(layout.is_in_vr) != 0));
        if !has_dot || has_other_shape || byte(layout.has_dot_color) != 0 {
            return None;
        }
        DotSize::new(byte(layout.size))
    }

    unsafe fn person_in_picture(self) -> Option<Snowflake> {
        let at = self.at + self.layout().picture;
        match self.kind {
            Kind::Node => {
                let address = unsafe { shared_text(at) }?;
                person_in_address(std::str::from_utf8(address).ok()?)
            }
            Kind::Gpui => unsafe {
                let player: usize = read_at(self.at, GPUI_AVATAR_PLAYER);
                if player == 0 { person_to_load(at) } else { person_in_player(player) }
            },
        }
    }

    unsafe fn name(self) -> Option<&'static [u8]> {
        let at = self.at + self.layout().name;
        match self.kind {
            Kind::Node => unsafe { shared_text(at) },
            Kind::Gpui => match unsafe { read_at::<u8>(at, 0) } {
                NAMED => unsafe { shared_text(at + 8) },
                NAMED_AND_NUMBERED => unsafe { shared_text(at + 16) },
                _ => {
                    let other = self.at + GPUI_AVATAR_OTHER_NAME;
                    let is_named = unsafe { read_at::<u8>(other, 0) } == NAMED;
                    is_named.then(|| unsafe { shared_text(other + 8) }).flatten()
                }
            },
        }
    }

    unsafe fn person_in_profile(self) -> Option<Person> {
        if !matches!(self.kind, Kind::Node) {
            return None;
        }
        let address = unsafe { shared_text(self.at + self.layout().picture) }?;
        let number = number_of_default_picture(std::str::from_utf8(address).ok()?)?;
        let profiles = PROFILES.lock();
        let person = profiles.iter().copied().find(|&id| id != 0 && default_picture_of(id) == number);
        person.map(Person::Id)
    }

    unsafe fn person(self) -> Option<Person> {
        if let Some(id) = unsafe { self.person_in_picture() } {
            return Some(Person::Id(id));
        }
        let name = unsafe { self.name() }?;
        if name == DIRECT_MESSAGE_AVATAR {
            let at = self.at + self.layout().name;
            let is_numbered = matches!(self.kind, Kind::Gpui)
                && unsafe { read_at::<u8>(at, 0) } == NAMED_AND_NUMBERED;
            return is_numbered.then(|| Person::Id(unsafe { read_at(at, 8) }));
        }
        if OWN_AVATARS.contains(&name) {
            return Some(Person::Own);
        }
        if name == PROFILE_AVATAR {
            return unsafe { self.person_in_profile() };
        }
        person_in_name(std::str::from_utf8(name).ok()?).map(Person::Id)
    }

    unsafe fn hide_dot(self) -> (u8, u32) {
        let layout = self.layout();
        unsafe {
            let before = (
                read_at(self.at, layout.has_dot_color),
                read_at(self.at, layout.dot_color),
            );
            write_at(self.at, layout.has_dot_color, 1_u8);
            write_at(self.at, layout.dot_color, 0_u32);
            before
        }
    }

    unsafe fn restore_dot(self, (has_color, color): (u8, u32)) {
        let layout = self.layout();
        unsafe {
            write_at(self.at, layout.has_dot_color, has_color);
            write_at(self.at, layout.dot_color, color);
        }
    }
}

#[derive(Default)]
struct Count {
    avatars: AtomicU64,
    dots: AtomicU64,
    people: AtomicU64,
    drawn: AtomicU64,
}

static COUNTS: [(&str, Count); 3] = [
    ("avatar_gpui", Count::new()),
    ("avatar_native", Count::new()),
    ("avatar_as_node", Count::new()),
];
static STRANGERS: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
const MAX_STRANGERS: usize = 32;

impl Count {
    const fn new() -> Self {
        Self {
            avatars: AtomicU64::new(0),
            dots: AtomicU64::new(0),
            people: AtomicU64::new(0),
            drawn: AtomicU64::new(0),
        }
    }
}

pub struct AvatarCounts {
    pub function: &'static str,
    pub avatars: u64,
    pub dots: u64,
    pub people: u64,
    pub drawn: u64,
}

pub fn avatar_counts() -> Vec<AvatarCounts> {
    let read = |count: &AtomicU64| count.load(Ordering::Relaxed);
    let counts = COUNTS.iter().map(|(function, count)| AvatarCounts {
        function,
        avatars: read(&count.avatars),
        dots: read(&count.dots),
        people: read(&count.people),
        drawn: read(&count.drawn),
    });
    counts.collect()
}

pub fn avatars_of_strangers() -> BTreeMap<String, u64> {
    STRANGERS.lock().clone()
}

fn count_stranger(name: Option<&[u8]>) {
    let name = name.map_or("(no name)".into(), String::from_utf8_lossy);
    let mut without_ids = String::new();
    for c in name.chars() {
        if !c.is_ascii_digit() {
            without_ids.push(c);
        } else if !without_ids.ends_with('#') {
            without_ids.push('#');
        }
    }
    let mut strangers = STRANGERS.lock();
    if strangers.len() < MAX_STRANGERS || strangers.contains_key(&without_ids) {
        *strangers.entry(without_ids).or_default() += 1;
    }
}

struct Cover {
    id: HostId,
    tree: Arc<HostTree>,
}

impl Cover {
    unsafe fn find(avatar: Option<Avatar>, via: usize, window: *mut c_void) -> Option<Self> {
        let decorations = global_decorations();
        if !decorations.wants_dots() {
            return None;
        }
        let (_, count) = &COUNTS[via];
        let add = |count: &AtomicU64| count.fetch_add(1, Ordering::Relaxed);
        let avatar = avatar?;
        add(&count.avatars);
        let size = unsafe { avatar.dot() }?;
        add(&count.dots);
        let Some(person) = (unsafe { avatar.person() }) else {
            count_stranger(unsafe { avatar.name() });
            return None;
        };
        add(&count.people);
        let (host, tree) = decorations.plan_dot(person, window)?;
        add(&count.drawn);
        Some(Self {
            id: HostId::Dot { host, size },
            tree,
        })
    }

    fn draw(&self, window: *mut c_void, app: *mut c_void) -> Option<PhoenixAnyElement> {
        with_styles(|host, (patcher, tokens)| {
            let mut div = [0; PHOENIX_DIV_SIZE];
            host.gpui_div_new(&mut div);
            host.gpui_div_set_id_str(&mut div, self.id.name().as_str());
            let is_filled =
                fill_host_div(host, &mut div, patcher, tokens, self.id, &self.tree, window, app);
            let element = host.gpui_div_into_any(&mut div);
            if !is_filled {
                host.release_any_element(element);
            }
            is_filled.then_some(element)
        })?
    }
}

type Styles<'a> = (&'a StyleRefinementPatcher, &'a ManaThemeTokens);

fn with_styles<T>(run: impl FnOnce(&dyn PhoenixHostOps, Styles<'_>) -> T) -> Option<T> {
    let materializer = global_materializer()?;
    let seams = global_seam_coordinator()?;
    mutation_engine()?.sync_colors();
    let patcher = seams.style_patcher.try_read()?;
    let tokens = seams.theme_tokens.try_read()?;
    Some(run(materializer.host().as_ref(), (&patcher, &tokens)))
}

struct CoverGuard(Option<PhoenixAnyElement>);

impl CoverGuard {
    fn new(element: PhoenixAnyElement) -> Self {
        Self(Some(element))
    }

    fn element(&self) -> Option<PhoenixAnyElement> {
        self.0
    }

    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for CoverGuard {
    fn drop(&mut self) {
        if let Some(element) = self.0.take() {
            with_styles(|host, _| host.release_any_element(element));
        }
    }
}

fn is_valid_out_ptr<T>(out: *const T) -> bool {
    if !ffi_guard::is_valid_user_ptr(out) {
        return false;
    }
    let addr = out as usize;
    if !addr.is_multiple_of(std::mem::align_of::<T>()) {
        return false;
    }
    let size = std::mem::size_of::<T>();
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

fn put_on(avatar: PhoenixAnyElement, mut cover: CoverGuard) -> PhoenixAnyElement {
    let Some(cover_elem) = cover.element() else {
        return avatar;
    };
    let both = with_styles(|host, (patcher, tokens)| {
        let mut around = [0; PHOENIX_DIV_SIZE];
        host.gpui_div_new(&mut around);
        let taffy = TaffyPatch {
            display: Some(DisplayValue::Flex),
            position: Some(PositionValue::Relative),
            flex_shrink: Some(0.0),
            ..Default::default()
        };
        let visual = VisualStylePatch::default();
        patch_div_style_with(host, &mut around, patcher, tokens, &taffy, &visual, None);
        if push_child_into_phoenix_div(host, &mut around, avatar).is_err() {
            let empty = host.gpui_div_into_any(&mut around);
            host.release_any_element(empty);
            return avatar;
        }
        if push_child_into_phoenix_div(host, &mut around, cover_elem).is_ok() {
            cover.disarm();
        }
        host.gpui_div_into_any(&mut around)
    });
    both.unwrap_or(avatar)
}

pub type FnAvatar = unsafe extern "C" fn(
    out: *mut PhoenixAnyElement,
    avatar: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut c_void;
pub type FnPanelAvatar = unsafe extern "C" fn(
    out: *mut u8,
    person: Snowflake,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
) -> *mut c_void;
pub type FnProfileAvatar = unsafe extern "C" fn(
    profile: *const u8,
    usize,
    usize,
    usize,
    usize,
    usize,
    usize,
) -> *mut c_void;
pub type FnNodeAvatar =
    unsafe extern "C" fn(avatar: *mut u8, colors: *mut u8, rest: usize) -> *mut c_void;

static ORIG_GPUI: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_NATIVE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_NODE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_IN_PANEL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DROP_PERSON_PICTURE: AtomicUsize = AtomicUsize::new(0);
static IN_PANEL: Mutex<SmallVec<[(usize, Snowflake); 2]>> = Mutex::new(SmallVec::new_const());
static ORIG_IN_PROFILE: [AtomicPtr<c_void>; 2] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 2];
static PROFILES: Mutex<[Snowflake; 4]> = Mutex::new([0; 4]);
static WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn on_frame_end() {
    WINDOW.store(std::ptr::null_mut(), Ordering::Relaxed);
    IN_PANEL.lock().clear();
}

pub fn gpui_avatar_hook_target() -> *const c_void {
    sunrise_gpui_avatar_detour as *const c_void
}

pub fn install_gpui_avatar_orig_ptr(orig: *mut c_void) {
    ORIG_GPUI.store(orig, Ordering::Release);
}

pub fn native_avatar_hook_target() -> *const c_void {
    sunrise_native_avatar_detour as *const c_void
}

pub fn install_native_avatar_orig_ptr(orig: *mut c_void) {
    ORIG_NATIVE.store(orig, Ordering::Release);
}

pub fn node_avatar_hook_target() -> *const c_void {
    sunrise_node_avatar_detour as *const c_void
}

pub fn install_node_avatar_orig_ptr(orig: *mut c_void) {
    ORIG_NODE.store(orig, Ordering::Release);
}

pub fn panel_avatar_hook_target() -> *const c_void {
    sunrise_panel_avatar_detour as *const c_void
}

pub fn install_panel_avatar_orig_ptr(orig: *mut c_void) {
    ORIG_IN_PANEL.store(orig, Ordering::Release);
}

pub fn profile_avatar_hook_targets() -> [*const c_void; 2] {
    [
        sunrise_profile_avatar_detour::<0> as *const c_void,
        sunrise_profile_avatar_detour::<1> as *const c_void,
    ]
}

pub fn install_profile_avatar_orig_ptr(which: usize, orig: *mut c_void) {
    ORIG_IN_PROFILE[which].store(orig, Ordering::Release);
}

pub fn install_person_picture(drop_picture: usize) {
    DROP_PERSON_PICTURE.store(drop_picture, Ordering::Release);
}

pub fn can_replace_dots() -> bool {
    !ORIG_GPUI.load(Ordering::Acquire).is_null() && !ORIG_NATIVE.load(Ordering::Acquire).is_null()
}

pub unsafe extern "C" fn sunrise_gpui_avatar_detour(
    out: *mut PhoenixAnyElement,
    avatar: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut c_void {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_gpui_avatar_detour",
        {
            let orig = ORIG_GPUI.load(Ordering::Acquire);
            if orig.is_null() || !is_valid_out_ptr(out) {
                return out as *mut c_void;
            }
            let orig: FnAvatar = unsafe { std::mem::transmute(orig) };
            let described = Avatar::new(avatar, Kind::Gpui);
            let cover =
                unsafe { Cover::find(described, 0, window) }.and_then(|it| it.draw(window, app));
            let (Some(described), Some(cover)) = (described, cover) else {
                return unsafe { orig(out, avatar, window, app) };
            };
            let cover = CoverGuard::new(cover);
            unsafe {
                described.hide_dot();
                let result = orig(out, avatar, window, app);
                done.set(Some(result));
                if is_valid_out_ptr(out) {
                    let wrapped = put_on(out.read(), cover);
                    out.write(wrapped);
                }
                result
            }
        },
        fallback => done.get().unwrap_or_else(|| {
            let orig = ORIG_GPUI.load(Ordering::Acquire);
            if orig.is_null() || !is_valid_out_ptr(out) {
                out as *mut c_void
            } else {
                let orig: FnAvatar = unsafe { std::mem::transmute(orig) };
                unsafe { orig(out, avatar, window, app) }
            }
        })
    )
}

pub unsafe extern "C" fn sunrise_native_avatar_detour(
    out: *mut PhoenixAnyElement,
    component: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut c_void {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_native_avatar_detour",
        {
            let orig = ORIG_NATIVE.load(Ordering::Acquire);
            if orig.is_null() {
                if is_valid_out_ptr(out as *const usize) {
                    unsafe { (out as *mut usize).write(0) };
                }
                return out as *mut c_void;
            }
            if !is_valid_out_ptr(out) {
                return out as *mut c_void;
            }
            let orig: FnAvatar = unsafe { std::mem::transmute(orig) };
            WINDOW.store(window, Ordering::Relaxed);
            let described = Avatar::new(component.wrapping_add(AVATAR_COLORS_SIZE), Kind::Node);
            let cover =
                unsafe { Cover::find(described, 1, window) }.and_then(|it| it.draw(window, app));
            let (Some(described), Some(cover)) = (described, cover) else {
                return unsafe { orig(out, component, window, app) };
            };
            let cover = CoverGuard::new(cover);
            unsafe {
                let before = described.hide_dot();
                let result = orig(out, component, window, app);
                done.set(Some(result));
                described.restore_dot(before);
                if is_valid_out_ptr(out) && (out as *const usize).read() != 0 {
                    let wrapped = put_on(out.read(), cover);
                    out.write(wrapped);
                }
                result
            }
        },
        fallback => done.get().unwrap_or_else(|| {
            let orig = ORIG_NATIVE.load(Ordering::Acquire);
            if orig.is_null() {
                if is_valid_out_ptr(out as *const usize) {
                    unsafe { (out as *mut usize).write(0) };
                }
                out as *mut c_void
            } else if !is_valid_out_ptr(out) {
                out as *mut c_void
            } else {
                let orig: FnAvatar = unsafe { std::mem::transmute(orig) };
                unsafe { orig(out, component, window, app) }
            }
        })
    )
}

pub unsafe extern "C" fn sunrise_node_avatar_detour(
    avatar: *mut u8,
    colors: *mut u8,
    rest: usize,
) -> *mut c_void {
    let done = Cell::new(None);
    sunrise_abi::ffi_guard!(
        "sunrise_node_avatar_detour",
        {
            let orig = ORIG_NODE.load(Ordering::Acquire);
            if orig.is_null() {
                return std::ptr::null_mut();
            }
            let orig: FnNodeAvatar = unsafe { std::mem::transmute(orig) };
            let described = Avatar::new(avatar, Kind::Node);
            let colors_at = colors as usize;
            let cover =
                unsafe { Cover::find(described, 2, WINDOW.load(Ordering::Relaxed)) }.filter(|_| {
                    colors_at >= MIN_VALID_USER_PTR
                        && unsafe { read_at::<u8>(colors_at, AVATAR_COLORS_HAS_DOT) } != 0
                });
            let Some(cover) = cover else {
                return unsafe { orig(avatar, colors, rest) };
            };
            unsafe {
                let before: u32 = read_at(colors_at, AVATAR_COLORS_DOT);
                write_at(colors_at, AVATAR_COLORS_DOT, 0_u32);
                let node = orig(avatar, colors, rest);
                done.set(Some(node));
                write_at(colors_at, AVATAR_COLORS_DOT, before);
                add_to_node(node, cover.id);
                node
            }
        },
        fallback => done.get().unwrap_or_else(|| {
            let orig = ORIG_NODE.load(Ordering::Acquire);
            if orig.is_null() {
                std::ptr::null_mut()
            } else {
                let orig: FnNodeAvatar = unsafe { std::mem::transmute(orig) };
                unsafe { orig(avatar, colors, rest) }
            }
        })
    )
}

#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn sunrise_panel_avatar_detour(
    out: *mut u8,
    person: Snowflake,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
    a8: usize,
    a9: usize,
    a10: usize,
    a11: usize,
    a12: usize,
    a13: usize,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_panel_avatar_detour",
        {
            let orig = ORIG_IN_PANEL.load(Ordering::Acquire);
            if orig.is_null() {
                return out as *mut c_void;
            }
            let orig: FnPanelAvatar = unsafe { std::mem::transmute(orig) };
            let result =
                unsafe { orig(out, person, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13) };
            if global_decorations().wants_dots() && is_plausible(out as usize) {
                let player: usize = unsafe { read_at(out as usize, GPUI_AVATAR_PLAYER) };
                if player != 0 {
                    IN_PANEL.lock().push((player, person));
                }
            }
            result
        },
        fallback => out as *mut c_void
    )
}

pub unsafe extern "C" fn sunrise_profile_avatar_detour<const WHICH: usize>(
    profile: *const u8,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_profile_avatar_detour",
        {
            let orig = ORIG_IN_PROFILE[WHICH].load(Ordering::Acquire);
            if orig.is_null() {
                return std::ptr::null_mut();
            }
            let person = unsafe { user_of_profile(profile) };
            if person != 0 {
                let mut profiles = PROFILES.lock();
                let known = profiles
                    .iter()
                    .position(|&id| id == person)
                    .unwrap_or(profiles.len() - 1);
                profiles[..=known].rotate_right(1);
                profiles[0] = person;
            }
            let orig: FnProfileAvatar = unsafe { std::mem::transmute(orig) };
            unsafe { orig(profile, a2, a3, a4, a5, a6, a7) }
        },
        fallback => {
            let orig = ORIG_IN_PROFILE[WHICH].load(Ordering::Acquire);
            if orig.is_null() {
                std::ptr::null_mut()
            } else {
                let orig: FnProfileAvatar = unsafe { std::mem::transmute(orig) };
                unsafe { orig(profile, a2, a3, a4, a5, a6, a7) }
            }
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn people_are_known_by_their_picture() {
        const USER: Snowflake = 200_000_000_000_000_002;
        for (address, person) in [
            ("https://cdn.example/avatars/200000000000000002/abc.webp?size=80", Some(USER)),
            (
                "https://cdn.example/guilds/300000000000000003/users/200000000000000002/avatars/a.webp",
                Some(USER),
            ),
            ("https://cdn.example/embed/avatars/3.png", None),
            ("https://cdn.example/icons/300000000000000003/abc.webp", None),
            ("https://cdn.example/users/200000000000000002/banner.png", None),
            ("avatars/", None),
            ("", None),
        ] {
            assert_eq!(person_in_address(address), person, "{address}");
        }
    }

    #[test]
    fn pictures_for_people_without_one_have_a_number() {
        for (address, number) in [
            ("https://cdn.example/embed/avatars/3.png", Some(3)),
            ("https://cdn.example/embed/avatars/3.png?size=80", Some(3)),
            ("https://cdn.example/avatars/200000000000000002/3.webp", None),
            ("https://cdn.example/embed/avatars/", None),
        ] {
            assert_eq!(number_of_default_picture(address), number, "{address}");
        }
        assert_eq!(default_picture_of(0), 0);
        assert_eq!(default_picture_of(7 << 22), 1);
    }

    #[test]
    fn people_are_known_by_the_name_of_the_avatar() {
        const USER: Snowflake = 200_000_000_000_000_002;
        assert_eq!(person_in_name("member-avatar-200000000000000002"), Some(USER));
        assert_eq!(person_in_name("member-avatar-200000000000000002-3"), Some(USER));
        for name in ["profile-avatar", "vis-avatar-12", "", "-", "avatar-20000000000000000x"] {
            assert_eq!(person_in_name(name), None, "{name}");
        }
    }

    #[test]
    fn icons_fit_into_the_ring() {
        for number in 0..DOTS.len() as u8 {
            let size = DotSize::new(number).unwrap();
            let (dot, ring, from_corner) = DOTS[usize::from(number)];
            let around = (dot + 2.0 * ring - size.width()) / 2.0;
            assert!(size.width() >= dot && around >= ring / 2.0, "{number}");
            let Some([_, Some(LengthValue::Px(right)), ..]) = size.style().inset else {
                panic!("{number}");
            };
            let center = right + size.width() / 2.0;
            assert_eq!(center, from_corner + dot / 2.0, "same center as the dot");
        }
        assert_eq!(DotSize::new(3).unwrap().width(), 12.0);
        assert_eq!(DotSize::new(8).unwrap().width(), 18.0);
        assert_eq!(DotSize::new(13), None);
    }

    #[test]
    fn is_valid_out_ptr_checks_range_alignment_and_end_bounds() {
        let elem = PhoenixAnyElement::empty();
        let elem_ptr = &raw const elem;
        assert!(is_valid_out_ptr(elem_ptr));
        assert!(is_valid_out_ptr(elem_ptr as *const usize));

        assert!(!is_valid_out_ptr(std::ptr::null::<PhoenixAnyElement>()));
        assert!(!is_valid_out_ptr(std::ptr::null::<usize>()));

        let misaligned = ((elem_ptr as usize) + 1) as *const PhoenixAnyElement;
        assert!(!is_valid_out_ptr(misaligned));

        let low = (ffi_guard::MIN_VALID_USER_PTR - 8) as *const PhoenixAnyElement;
        assert!(!is_valid_out_ptr(low));

        let end_overflow = ((ffi_guard::MAX_VALID_USER_PTR - std::mem::size_of::<PhoenixAnyElement>() + 8)
            & !(std::mem::align_of::<PhoenixAnyElement>() - 1))
            as *const PhoenixAnyElement;
        assert!(!is_valid_out_ptr(end_overflow));
    }

    #[test]
    fn avatar_detours_handle_null_out_pointers_safely() {
        unsafe extern "C" fn unreachable_orig(
            _out: *mut PhoenixAnyElement,
            _avatar: *mut u8,
            _window: *mut c_void,
            _app: *mut c_void,
        ) -> *mut c_void {
            panic!("orig must not be called with a null out pointer");
        }

        let prev_gpui = ORIG_GPUI.swap(std::ptr::null_mut(), Ordering::AcqRel);
        let prev_native = ORIG_NATIVE.swap(std::ptr::null_mut(), Ordering::AcqRel);
        let null_out = std::ptr::null_mut::<PhoenixAnyElement>();
        let null_u8 = std::ptr::null_mut::<u8>();
        let null_void = std::ptr::null_mut::<c_void>();

        // Both detours return null safely when orig is null and out is null.
        let res_gpui = unsafe { sunrise_gpui_avatar_detour(null_out, null_u8, null_void, null_void) };
        assert!(res_gpui.is_null());
        let res_native =
            unsafe { sunrise_native_avatar_detour(null_out, null_u8, null_void, null_void) };
        assert!(res_native.is_null());

        // Even with orig installed, null out returns null without calling orig or dereferencing out.
        ORIG_GPUI.store(unreachable_orig as *mut c_void, Ordering::Release);
        ORIG_NATIVE.store(unreachable_orig as *mut c_void, Ordering::Release);
        let res_gpui = unsafe { sunrise_gpui_avatar_detour(null_out, null_u8, null_void, null_void) };
        assert!(res_gpui.is_null());
        let res_native =
            unsafe { sunrise_native_avatar_detour(null_out, null_u8, null_void, null_void) };
        assert!(res_native.is_null());

        ORIG_GPUI.store(prev_gpui, Ordering::Release);
        ORIG_NATIVE.store(prev_native, Ordering::Release);
    }

    #[test]
    fn cover_guard_releases_element_on_panic_unwind_and_skips_when_disarmed() {
        use std::panic::{AssertUnwindSafe, catch_unwind};
        use sunrise_abi::LocatorTable;

        use crate::dom_mutations::{GuiMutationEngine, register_global_mutation_engine};
        use crate::seams::{SeamCoordinator, register_global_seam_coordinator};
        use crate::splicer::{
            PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET, SimulatedPhoenixHostOps, VNodeMaterializer,
            register_global_materializer,
        };

        let host = Arc::new(SimulatedPhoenixHostOps::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET));
        register_global_materializer(Arc::new(VNodeMaterializer::new(
            host.clone(),
            StyleRefinementPatcher::canonical(),
        )));
        register_global_seam_coordinator(Arc::new(SeamCoordinator::from_locators(
            &LocatorTable::default(),
        )));
        register_global_mutation_engine(Arc::new(GuiMutationEngine::new()));

        let materializer = global_materializer().expect("materializer registered");
        let active_host = materializer.host();
        let before_live = active_host.read_live_bytes();

        let mut div = [0u8; PHOENIX_DIV_SIZE];
        active_host.gpui_div_new(&mut div);
        let cover = active_host.gpui_div_into_any(&mut div);
        assert!(active_host.read_live_bytes() > before_live);

        let caught = catch_unwind(AssertUnwindSafe(|| {
            let _guard = CoverGuard::new(cover);
            panic!("simulated panic before cover ownership transfer");
        }));
        assert!(caught.is_err());
        assert_eq!(active_host.read_live_bytes(), before_live);

        // Disarming prevents Drop from releasing the transferred element.
        let mut div2 = [0u8; PHOENIX_DIV_SIZE];
        active_host.gpui_div_new(&mut div2);
        let cover2 = active_host.gpui_div_into_any(&mut div2);
        assert!(active_host.read_live_bytes() > before_live);
        {
            let mut guard = CoverGuard::new(cover2);
            guard.disarm();
        }
        assert!(active_host.read_live_bytes() > before_live);
        active_host.release_any_element(cover2);
        assert_eq!(active_host.read_live_bytes(), before_live);
    }
}
