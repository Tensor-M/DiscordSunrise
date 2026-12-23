//! What plugins draw where an avatar has the dot that shows whether someone is online.
//!
//! Discord still draws the avatar and the ring that is cut out around the dot. Only the dot itself
//! becomes transparent, and what the plugin draws goes on top of it. Whatever else Discord shows
//! there stays: who is offline, who is typing, and its own signs for phones and VR headsets.
//!
//! Avatars come from three functions. Two return a finished element, so the avatar gets a box
//! around it that holds both. The third returns a node of Discord's own UI layer. It only runs if
//! Discord cannot draw such an avatar directly.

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
use crate::node_tree::{HostId, add_to_node, shared_text, user_of_profile};
use crate::seams::{ManaThemeTokens, StyleRefinementPatcher, global_seam_coordinator};
use crate::theme_tokens::MIN_VALID_USER_PTR;
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps, global_materializer,
    patch_div_style_with, push_child_into_phoenix_div,
};

/// The name of the dot on an avatar, followed by the ID of the person, or of the direct message if
/// Discord only knows that.
pub(crate) const DOT_PREFIX: &str = "avatar-status-";

const MIN_ID_DIGITS: usize = 15;
/// Avatars that always show the user.
const OWN_AVATARS: [&[u8]; 2] = [b"user-panel-avatar", b"account-popout-avatar"];
/// The avatar in the profile that opens with a click on someone.
const PROFILE_AVATAR: &[u8] = b"profile-card-avatar-face";
/// Other numbers in the name of an avatar are not IDs.
const DIRECT_MESSAGE_AVATAR: &[u8] = b"dm-avatar";

/// Kinds of element IDs in GPUI.
const NAMED: u8 = 2;
const NAMED_AND_NUMBERED: u8 = 5;
/// What counts the owners is in front of a picture.
const RC_HEADER: usize = 0x10;

const ONLINE: u8 = 0;
const IDLE: u8 = 1;
const DO_NOT_DISTURB: u8 = 2;
const STREAMING: u8 = 4;

/// For each of Discord's avatar sizes: how wide the dot is, how wide the ring around it is, and
/// how far both are away from the corner.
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

    /// A bit larger than the dot, so that shapes can be told apart. At least half of the ring
    /// stays.
    pub fn width(self) -> f32 {
        let (dot, ring, _) = DOTS[usize::from(self.0)];
        dot + 2.0 * (ring - (ring / 2.0).ceil())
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

/// Addresses look like `…/avatars/<user>/<picture>` or `…/users/<user>/avatars/<picture>`.
/// Everyone without a picture has one of a few that say nothing about them.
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

/// People without a picture get one of a few, at `…/embed/avatars/<number>.png`.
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

/// Whom a picture shows that GPUI still has to load, or has loaded that way.
unsafe fn person_to_load(at: usize) -> Option<Snowflake> {
    let [kind, picture, table]: [usize; 3] = unsafe { read_at(at, 0) };
    if kind != PICTURE_TO_LOAD || !is_plausible(picture) || !is_plausible(table) {
        return None;
    }
    // What a table of functions starts with: the one that drops it, and how large it is.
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

/// The description of an avatar that Discord is about to draw.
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

    /// The dot, if it is one that a plugin may replace.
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

    /// Whom the picture shows.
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

    /// What Discord calls this avatar, without the number that some have.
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

    /// Discord built this profile just before. Its avatar does not say whose it is, but the
    /// picture that Discord picks for people without one depends on the ID.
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

    /// Gives the dot a color that cannot be seen. Returns what was there.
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

/// How far avatars get in one of the functions.
#[derive(Default)]
struct Count {
    avatars: AtomicU64,
    /// Those with a dot that a plugin may replace.
    dots: AtomicU64,
    /// Those of them where Sunrise knows whom they show.
    people: AtomicU64,
    /// Those of them where a plugin draws something.
    drawn: AtomicU64,
}

static COUNTS: [(&str, Count); 3] = [
    ("avatar_gpui", Count::new()),
    ("avatar_native", Count::new()),
    ("avatar_as_node", Count::new()),
];
/// What Discord calls the avatars where nobody knows whom they show, and how often they came.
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

/// For the status of Sunrise. Only counts while a plugin replaces dots.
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

/// The names of avatars with a dot whose person is unknown. IDs in them are left out.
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

/// What a plugin draws on a dot.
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

/// Puts both into one box. If that fails, the avatar stays alone.
fn put_on(avatar: PhoenixAnyElement, cover: PhoenixAnyElement) -> PhoenixAnyElement {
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
            host.release_any_element(cover);
            return avatar;
        }
        if push_child_into_phoenix_div(host, &mut around, cover).is_err() {
            host.release_any_element(cover);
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
/// Everything after the person is only handed on.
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
/// Discord's function that drops the picture of a person.
static DROP_PERSON_PICTURE: AtomicUsize = AtomicUsize::new(0);
/// The players in the profiles next to a direct message, and whom they show. Only for the same
/// frame, because later something else can be at the same place.
static IN_PANEL: Mutex<SmallVec<[(usize, Snowflake); 2]>> = Mutex::new(SmallVec::new_const());
static ORIG_IN_PROFILE: [AtomicPtr<c_void>; 2] =
    [const { AtomicPtr::new(std::ptr::null_mut()) }; 2];
/// Whose profiles Discord built last, newest first.
static PROFILES: Mutex<[Snowflake; 4]> = Mutex::new([0; 4]);
/// The function for nodes does not get the window. The native one that Discord tries first does.
/// Only for the same frame, because the window can be gone after that.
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

/// Discord has this function twice, for two kinds of profile.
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

/// Whether plugins can draw on dots in this Discord.
pub fn can_replace_dots() -> bool {
    !ORIG_GPUI.load(Ordering::Acquire).is_null() && !ORIG_NATIVE.load(Ordering::Acquire).is_null()
}

/// Draws an avatar of GPUI. Discord hands over the description, so nobody reads it afterwards.
pub unsafe extern "C" fn sunrise_gpui_avatar_detour(
    out: *mut PhoenixAnyElement,
    avatar: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut c_void {
    let orig = ORIG_GPUI.load(Ordering::Acquire);
    if orig.is_null() {
        return out as *mut c_void;
    }
    let orig: FnAvatar = unsafe { std::mem::transmute(orig) };
    let described = Avatar::new(avatar, Kind::Gpui);
    let cover = unsafe { Cover::find(described, 0, window) }.and_then(|it| it.draw(window, app));
    let (Some(described), Some(cover)) = (described, cover) else {
        return unsafe { orig(out, avatar, window, app) };
    };
    unsafe {
        described.hide_dot();
        let result = orig(out, avatar, window, app);
        out.write(put_on(out.read(), cover));
        result
    }
}

/// Turns an avatar of Discord's own UI layer into an element, if Discord can.
pub unsafe extern "C" fn sunrise_native_avatar_detour(
    out: *mut PhoenixAnyElement,
    component: *mut u8,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut c_void {
    let orig = ORIG_NATIVE.load(Ordering::Acquire);
    if orig.is_null() {
        // Nothing in here is how Discord says that it cannot.
        unsafe { (out as *mut usize).write(0) };
        return out as *mut c_void;
    }
    let orig: FnAvatar = unsafe { std::mem::transmute(orig) };
    WINDOW.store(window, Ordering::Relaxed);
    let described = Avatar::new(component.wrapping_add(AVATAR_COLORS_SIZE), Kind::Node);
    let cover = unsafe { Cover::find(described, 1, window) }.and_then(|it| it.draw(window, app));
    let (Some(described), Some(cover)) = (described, cover) else {
        return unsafe { orig(out, component, window, app) };
    };
    unsafe {
        let before = described.hide_dot();
        let result = orig(out, component, window, app);
        // Discord keeps the description if it could not use it.
        described.restore_dot(before);
        if (out as *const usize).read() == 0 {
            with_styles(|host, _| host.release_any_element(cover));
        } else {
            out.write(put_on(out.read(), cover));
        }
        result
    }
}

/// Builds the nodes of an avatar of Discord's own UI layer.
pub unsafe extern "C" fn sunrise_node_avatar_detour(
    avatar: *mut u8,
    colors: *mut u8,
    rest: usize,
) -> *mut c_void {
    let orig = ORIG_NODE.load(Ordering::Acquire);
    if orig.is_null() {
        return std::ptr::null_mut();
    }
    let orig: FnNodeAvatar = unsafe { std::mem::transmute(orig) };
    let described = Avatar::new(avatar, Kind::Node);
    let colors_at = colors as usize;
    let cover = unsafe { Cover::find(described, 2, WINDOW.load(Ordering::Relaxed)) }.filter(|_| {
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
        write_at(colors_at, AVATAR_COLORS_DOT, before);
        add_to_node(node, cover.id);
        node
    }
}

/// Makes the avatar for the profile next to a direct message. It has a player with an address, and
/// that says nothing about people without a picture of their own.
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
    let orig = ORIG_IN_PANEL.load(Ordering::Acquire);
    if orig.is_null() {
        return out as *mut c_void;
    }
    let orig: FnPanelAvatar = unsafe { std::mem::transmute(orig) };
    let result = unsafe { orig(out, person, a3, a4, a5, a6, a7, a8, a9, a10, a11, a12, a13) };
    if global_decorations().wants_dots() && is_plausible(out as usize) {
        let player: usize = unsafe { read_at(out as usize, GPUI_AVATAR_PLAYER) };
        if player != 0 {
            IN_PANEL.lock().push((player, person));
        }
    }
    result
}

/// Makes the node with the avatar in a profile that opens with a click on someone.
pub unsafe extern "C" fn sunrise_profile_avatar_detour<const WHICH: usize>(
    profile: *const u8,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
    a7: usize,
) -> *mut c_void {
    let orig = ORIG_IN_PROFILE[WHICH].load(Ordering::Acquire);
    if orig.is_null() {
        return std::ptr::null_mut();
    }
    let person = unsafe { user_of_profile(profile) };
    if person != 0 {
        let mut profiles = PROFILES.lock();
        let known = profiles.iter().position(|&id| id == person).unwrap_or(profiles.len() - 1);
        profiles[..=known].rotate_right(1);
        profiles[0] = person;
    }
    let orig: FnProfileAvatar = unsafe { std::mem::transmute(orig) };
    unsafe { orig(profile, a2, a3, a4, a5, a6, a7) }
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
        assert_eq!(DotSize::new(13), None);
    }
}
