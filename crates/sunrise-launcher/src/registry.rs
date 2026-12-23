use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Registry::{
    HKEY_CURRENT_USER, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_SZ, RegDeleteKeyValueW,
    RegDeleteTreeW, RegGetValueW, RegSetKeyValueW,
};
use windows::core::HSTRING;

use crate::error::LauncherError;

pub fn read_text(key: &str, name: &str) -> Option<String> {
    let key = HSTRING::from(key);
    let name = HSTRING::from(name);
    let mut size = 0u32;
    let found = unsafe {
        RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_SZ, None, None, Some(&mut size))
    };
    if found != ERROR_SUCCESS || size == 0 {
        return None;
    }
    let mut text = vec![0u16; (size as usize).div_ceil(2)];
    let read = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if read != ERROR_SUCCESS {
        return None;
    }
    let end = text.iter().position(|&c| c == 0).unwrap_or(text.len());
    Some(String::from_utf16_lossy(&text[..end]))
}

fn write(key: &str, name: &str, value_type: REG_VALUE_TYPE, bytes: &[u8]) -> Result<(), LauncherError> {
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            value_type.0,
            Some(bytes.as_ptr().cast()),
            bytes.len() as u32,
        )
    };
    if status != ERROR_SUCCESS {
        return Err(LauncherError::Win32 {
            api: "RegSetKeyValueW",
            code: status.0,
        });
    }
    Ok(())
}

pub fn write_text(key: &str, name: &str, value: &str) -> Result<(), LauncherError> {
    let bytes: Vec<u8> = value
        .encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(u16::to_le_bytes)
        .collect();
    write(key, name, REG_SZ, &bytes)
}

pub fn write_number(key: &str, name: &str, value: u32) -> Result<(), LauncherError> {
    write(key, name, REG_DWORD, &value.to_le_bytes())
}

pub fn delete_value(key: &str, name: &str) {
    let _ = unsafe {
        RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name))
    };
}

pub fn delete_key(key: &str) {
    let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key)) };
}
