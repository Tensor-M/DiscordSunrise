//! What plugins draw where an avatar has the dot that shows whether someone is online.
//!
//! Discord still draws the avatar and the ring that is cut out around the dot. Only the dot itself
//! becomes transparent, and what the plugin draws goes on top of it. Whatever else Discord shows
//! there stays: who is offline, who is typing, and its own signs for phones and VR headsets.
//!
//! Avatars come from three functions. Two return a finished element, so the avatar gets a box
//! around it that holds both. The third returns a node of Discord's own UI layer. It only runs if
//! Discord cannot draw such an avatar directly.

use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering};
use std::sync::Arc;

use sunrise_abi::{
    AVATAR_COLORS_DOT, AVATAR_COLORS_HAS_DOT, AVATAR_COLORS_SIZE, AvatarLayout, DisplayValue,
    GPUI_AVATAR, LengthValue, NODE_AVATAR, PERSON_PICTURE_USER, PICTURE_TO_LOAD, PositionValue,
    Snowflake, TaffyPatch, VisualStylePatch,
};

use crate::decorate::{HostTree, fill_host_div, global_decorations};
use crate::dom_mutations::mutation_engine;
use crate::node_tree::{HostId, add_to_node, shared_text};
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
/// Other numbers in the name of an avatar are not IDs.
const DIRECT_MESSAGE_AVATAR: &[u8] = b"dm-avatar";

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

fn person_in_name(name: &str) -> Option<Snowflake> {
    name.rsplit('-').find_map(long_number)
}

fn long_number(text: &str) -> Option<Snowflake> {
    let is_id = text.len() >= MIN_ID_DIGITS && text.bytes().all(|c| c.is_ascii_digit());
    is_id.then(|| text.parse().ok()).flatten()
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
            Kind::Gpui => {
                let [kind, picture, table]: [usize; 3] = unsafe { read_at(at, 0) };
                let is_person = kind == PICTURE_TO_LOAD
                    && table != 0
                    && table == PERSON_PICTURE.load(Ordering::Relaxed)
                    && picture >= MIN_VALID_USER_PTR;
                is_person.then(|| unsafe { read_at(picture, PERSON_PICTURE_USER) })
            }
        }
    }

    unsafe fn person(self) -> Option<Person> {
        const NAMED: u8 = 2;
        const NAMED_AND_NUMBERED: u8 = 5;
        if let Some(id) = unsafe { self.person_in_picture() } {
            return Some(Person::Id(id));
        }
        let at = self.at + self.layout().name;
        let name = match self.kind {
            Kind::Node => unsafe { shared_text(at) },
            Kind::Gpui => match unsafe { read_at::<u8>(at, 0) } {
                NAMED => unsafe { shared_text(at + 8) },
                NAMED_AND_NUMBERED => {
                    let name = unsafe { shared_text(at + 16) };
                    return (name == Some(DIRECT_MESSAGE_AVATAR))
                        .then(|| Person::Id(unsafe { read_at(at, 8) }));
                }
                _ => None,
            },
        }?;
        if OWN_AVATARS.contains(&name) {
            return Some(Person::Own);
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

/// What a plugin draws on a dot.
struct Cover {
    id: HostId,
    tree: Arc<HostTree>,
}

impl Cover {
    unsafe fn find(avatar: Option<Avatar>, window: *mut c_void) -> Option<Self> {
        let decorations = global_decorations();
        if !decorations.wants_dots() {
            return None;
        }
        let avatar = avatar?;
        let (size, person) = unsafe { (avatar.dot()?, avatar.person()?) };
        let (host, tree) = decorations.plan_dot(person, window)?;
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
pub type FnNodeAvatar =
    unsafe extern "C" fn(avatar: *mut u8, colors: *mut u8, rest: usize) -> *mut c_void;

static ORIG_GPUI: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_NATIVE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_NODE: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
/// Where Discord has the functions for the picture of a person.
static PERSON_PICTURE: AtomicUsize = AtomicUsize::new(0);
/// The function for nodes does not get the window. The native one that Discord tries first does.
/// Only for the same frame, because the window can be gone after that.
static WINDOW: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub(crate) fn on_frame_end() {
    WINDOW.store(std::ptr::null_mut(), Ordering::Relaxed);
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

pub fn install_person_picture(table: usize) {
    PERSON_PICTURE.store(table, Ordering::Release);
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
    let cover = unsafe { Cover::find(described, window) }.and_then(|it| it.draw(window, app));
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
    let cover = unsafe { Cover::find(described, window) }.and_then(|it| it.draw(window, app));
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
    let cover = unsafe { Cover::find(described, WINDOW.load(Ordering::Relaxed)) }.filter(|_| {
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
