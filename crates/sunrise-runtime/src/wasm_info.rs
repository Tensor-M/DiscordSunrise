use serde::Deserialize;

use crate::error::RuntimeError;

pub const INFO_SECTION: &str = "sunrise-plugin";
const COMPONENT: [u8; 4] = [0x0d, 0x00, 0x01, 0x00];
const CUSTOM_SECTION: u8 = 0;
const NESTED_SECTIONS: [u8; 2] = [1, 4];
const MAX_DEPTH: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WasmPluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub events: Vec<String>,
}

impl WasmPluginInfo {
    pub fn read(wasm: &[u8]) -> Result<Self, RuntimeError> {
        let info = find_info(wasm, 0).ok_or_else(|| {
            RuntimeError::Wasm(format!("the file has no {INFO_SECTION} section"))
        })?;
        let info: Self = serde_json::from_slice(info)
            .map_err(|err| RuntimeError::Wasm(format!("bad {INFO_SECTION} section: {err}")))?;
        check_id(&info.id)?;
        Ok(info)
    }
}

fn find_info(wasm: &[u8], depth: usize) -> Option<&[u8]> {
    let is_component = wasm.get(4..8)? == COMPONENT;
    let mut rest = wasm.get(8..)?;
    while let Some((&section, after)) = rest.split_first() {
        let (body, after) = read_sized(after)?;
        if section == CUSTOM_SECTION {
            let (name, info) = read_sized(body)?;
            if name == INFO_SECTION.as_bytes() {
                return Some(info);
            }
        } else if is_component && depth < MAX_DEPTH && NESTED_SECTIONS.contains(&section) {
            if let Some(info) = find_info(body, depth + 1) {
                return Some(info);
            }
        }
        rest = after;
    }
    None
}

fn read_sized(bytes: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut len = 0u32;
    for (at, byte) in bytes.iter().take(5).enumerate() {
        len |= u32::from(byte & 0x7f).checked_shl(at as u32 * 7)?;
        if byte & 0x80 == 0 {
            return bytes.get(at + 1..)?.split_at_checked(len as usize);
        }
    }
    None
}

pub(crate) fn check_id(plugin_id: &str) -> Result<(), RuntimeError> {
    let wrong = |what: &str| Err(RuntimeError::Wasm(format!("{what}: {plugin_id}")));
    let is_allowed = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    match plugin_id.chars().next() {
        None => Err(RuntimeError::Wasm("the plugin has no id".to_owned())),
        Some(_) if plugin_id.len() > 64 => wrong("plugin id too long"),
        Some(first) if !first.is_ascii_alphanumeric() => {
            wrong("plugin id must start with alphanumeric")
        }
        Some(_) if !plugin_id.chars().all(is_allowed) => {
            wrong("plugin id contains invalid characters")
        }
        Some(_) => Ok(()),
    }
}
