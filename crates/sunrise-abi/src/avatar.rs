#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AvatarLayout {
    pub picture: usize,
    pub name: usize,
    pub size: usize,
    pub status: usize,
    pub is_on_phone: usize,
    pub is_in_vr: usize,
    pub is_typing: usize,
    pub has_dot_color: usize,
    pub dot_color: usize,
}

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
pub const GPUI_AVATAR_OTHER_NAME: usize = 0x98;
pub const GPUI_AVATAR_PLAYER: usize = 0x108;
pub const PLAYER_CONTENT: usize = 0x10;
pub const PLAYER_HAS_ADDRESS: usize = 5;

pub const PICTURE_TO_LOAD: usize = 4;
pub const PERSON_PICTURE_SIZE: usize = 0x140;
pub const PERSON_PICTURE_USER: usize = 0xF0;

pub const AVATAR_COLORS_SIZE: usize = 0x28;
pub const AVATAR_COLORS_HAS_DOT: usize = 0x10;
pub const AVATAR_COLORS_DOT: usize = 0x14;
