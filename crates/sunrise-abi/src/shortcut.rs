use std::fmt;
use std::str::FromStr;

/// A key with the modifiers that are held with it, written like "ctrl-shift-q".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shortcut {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// Windows' virtual key code. For letters and digits that is their ASCII code.
    pub key: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutError {
    UnknownKey,
    NoModifier,
    Taken(&'static str),
}

impl fmt::Display for ShortcutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownKey => f.write_str(
                "it has to be ctrl, shift or alt and then a letter, a digit, up, down or f1 to f24, like ctrl-shift-q",
            ),
            Self::NoModifier => f.write_str("without ctrl or alt, typing would trigger it"),
            Self::Taken(by) => write!(f, "it is taken by {by}"),
        }
    }
}

impl std::error::Error for ShortcutError {}

const KEY_UP: u32 = 0x26;
const KEY_DOWN: u32 = 0x28;
const KEY_F1: u32 = 0x70;
const KEY_F4: u32 = 0x73;

fn key_code(name: &str) -> Option<u32> {
    let number = name.strip_prefix('f').and_then(|number| number.parse::<u32>().ok());
    match (name.as_bytes(), number) {
        ([c], _) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase().into()),
        (b"up", _) => Some(KEY_UP),
        (b"down", _) => Some(KEY_DOWN),
        (_, Some(number)) if (1..=24).contains(&number) => Some(KEY_F1 + number - 1),
        _ => None,
    }
}

impl FromStr for Shortcut {
    type Err = ShortcutError;

    fn from_str(text: &str) -> Result<Self, ShortcutError> {
        let text = text.to_ascii_lowercase();
        let mut parts = text.split(['-', '+']).map(str::trim).rev();
        let key = parts.next().and_then(key_code).ok_or(ShortcutError::UnknownKey)?;
        let mut shortcut = Self {
            ctrl: false,
            shift: false,
            alt: false,
            key,
        };
        for modifier in parts {
            match modifier {
                "ctrl" | "control" => shortcut.ctrl = true,
                "shift" => shortcut.shift = true,
                "alt" => shortcut.alt = true,
                _ => return Err(ShortcutError::UnknownKey),
            }
        }
        let letter = u8::try_from(key).unwrap_or_default();
        match (shortcut.ctrl, shortcut.shift, shortcut.alt) {
            (false, _, false) => Err(ShortcutError::NoModifier),
            (true, true, false) if matches!(letter, b'S' | b'I') => {
                Err(ShortcutError::Taken("Sunrise"))
            }
            (true, false, false) if b"ACVXYZ".contains(&letter) => {
                Err(ShortcutError::Taken("text fields"))
            }
            (false, _, true) if key == KEY_F4 => Err(ShortcutError::Taken("Windows")),
            _ => Ok(shortcut),
        }
    }
}
