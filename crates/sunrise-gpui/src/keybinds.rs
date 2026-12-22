//! Plugins' keyboard shortcuts. They are looked for before Discord gets the key.

use parking_lot::RwLock;
use sunrise_abi::{HandlerId, Shortcut, UiEvent};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_RMENU};

use crate::interaction::emit_owned_ui_event;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keybind {
    pub plugin_id: String,
    pub handler_id: HandlerId,
    pub shortcut: Shortcut,
}

static KEYBINDS: RwLock<Vec<Keybind>> = RwLock::new(Vec::new());

/// The first one wins if several have the same shortcut.
pub fn set_keybinds(keybinds: Vec<Keybind>) {
    *KEYBINDS.write() = keybinds;
}

/// Returns whether the key belongs to a plugin, so Discord must not get it.
pub(crate) fn press(pressed: Shortcut, is_repeat: bool) -> bool {
    let keybind = KEYBINDS
        .read()
        .iter()
        .find(|keybind| keybind.shortcut == pressed)
        .cloned();
    let Some(keybind) = keybind.filter(|_| !(pressed.ctrl && pressed.alt && is_alt_gr_down()))
    else {
        return false;
    };
    if !is_repeat {
        emit_owned_ui_event(
            Some(&keybind.plugin_id),
            keybind.handler_id,
            None,
            None,
            UiEvent::Click,
        );
    }
    true
}

/// Windows reports AltGr as Ctrl and Alt, but it types characters.
fn is_alt_gr_down() -> bool {
    unsafe { GetKeyState(VK_RMENU.0.into()) < 0 }
}
