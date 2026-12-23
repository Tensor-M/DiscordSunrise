//! How Discord describes an avatar before it draws it. There are two kinds of avatars, and the
//! solver only offers their functions if those read all of these places.

/// Where the description of an avatar has what.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvatarLayout {
    /// The address of the picture.
    pub picture: usize,
    /// What Discord calls this avatar, often with the ID of the person in it.
    pub name: usize,
    /// Which of Discord's sizes it has, as a number.
    pub size: usize,
    pub status: usize,
    pub is_on_phone: usize,
    pub is_in_vr: usize,
    pub is_typing: usize,
    /// Whether the dot has another color than its status says, and which one.
    pub has_dot_color: usize,
    pub dot_color: usize,
}

/// Avatars in Discord's own UI layer.
pub const NODE_AVATAR: AvatarLayout = AvatarLayout {
    picture: 0x20,
    name: 0x50,
    size: 0x90,
    status: 0x91,
    is_on_phone: 0x97,
    is_in_vr: 0x98,
    is_typing: 0x99,
    has_dot_color: 0xA0,
    dot_color: 0x80,
};

/// Avatars in GPUI. The picture is not an address here but a [`PICTURE_TO_LOAD`].
pub const GPUI_AVATAR: AvatarLayout = AvatarLayout {
    picture: 0x00,
    name: 0x70,
    size: 0x17B,
    status: 0x17A,
    is_on_phone: 0x16C,
    is_in_vr: 0x16D,
    is_typing: 0x16E,
    has_dot_color: 0x68,
    dot_color: 0x6C,
};

pub const GPUI_AVATAR_SIZE: usize = 0x180;
/// Some avatars have their name here instead.
pub const GPUI_AVATAR_OTHER_NAME: usize = 0x98;
/// Instead of a picture, an avatar in GPUI can have a player that also shows animated ones.
pub const GPUI_AVATAR_PLAYER: usize = 0x108;
/// What the player shows: either the address of a picture, or a picture like the ones above.
pub const PLAYER_CONTENT: usize = 0x10;
pub const PLAYER_HAS_ADDRESS: usize = 5;

/// The picture of a person that still has to be loaded: how GPUI marks it, how large it is, and
/// where the ID of the person is in it.
pub const PICTURE_TO_LOAD: usize = 4;
pub const PERSON_PICTURE_SIZE: usize = 0x140;
pub const PERSON_PICTURE_USER: usize = 0xF0;

/// An avatar in Discord's own UI layer that waits to be drawn has its colors in front.
pub const AVATAR_COLORS_SIZE: usize = 0x28;
/// Whether there is a dot in these colors, and which color it has.
pub const AVATAR_COLORS_HAS_DOT: usize = 0x10;
pub const AVATAR_COLORS_DOT: usize = 0x14;
