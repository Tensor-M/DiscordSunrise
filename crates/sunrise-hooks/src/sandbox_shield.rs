use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use sunrise_abi::{SandboxGuardEvent, is_blocked_registry_subkey, is_sandbox_isolated};
use windows::Win32::Foundation::{
    BOOL, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER,
    ERROR_NOT_FOUND, ERROR_SUCCESS, FALSE, HANDLE, S_OK, SetLastError, TRUE,
};
use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER};
use windows::core::{GUID, HRESULT, PCSTR, PCWSTR, PWSTR};

use crate::error::HooksError;
use crate::iat::{IatHook, IatHookTable, find_iat_slots_any_dll};

const HKEY_CURRENT_USER_RAW: usize = 0x8000_0001usize;
const MAX_GUARD_EVENTS: usize = 256;
const MAX_REG_STR_LEN: usize = 4096;
pub const SANDBOX_PROFILE_GUID: &str = "5e6c858f-0e22-4760-9afe-ea3317b67173";

const REG_SAM_KEY_SET_VALUE: u32 = 0x0002;
const REG_SAM_KEY_CREATE_SUB_KEY: u32 = 0x0004;
const REG_SAM_KEY_CREATE_LINK: u32 = 0x0020;
const REG_SAM_DELETE: u32 = 0x0001_0000;
const REG_SAM_WRITE_DAC: u32 = 0x0004_0000;
const REG_SAM_WRITE_OWNER: u32 = 0x0008_0000;
const REG_SAM_MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const REG_SAM_GENERIC_ALL: u32 = 0x1000_0000;
const REG_SAM_GENERIC_WRITE: u32 = 0x4000_0000;

/// Write-capable registry access mask bits (deliberately excluding READ_CONTROL 0x20000
/// so read-only KEY_READ opens are not misclassified as write-capable).
const REG_WRITE_ACCESS_MASK: u32 = REG_SAM_KEY_SET_VALUE
    | REG_SAM_KEY_CREATE_SUB_KEY
    | REG_SAM_KEY_CREATE_LINK
    | REG_SAM_DELETE
    | REG_SAM_WRITE_DAC
    | REG_SAM_WRITE_OWNER
    | REG_SAM_MAXIMUM_ALLOWED
    | REG_SAM_GENERIC_ALL
    | REG_SAM_GENERIC_WRITE;

const READONLY_SYSTEM_KNOWN_FOLDERS: &[&str] = &[
    "905e63b6-c1bf-494e-b29c-65b732d3d21a",
    "6d809377-6af0-444b-8957-a3773f02200e",
    "7c5a40ef-a0fb-4bfc-874a-c0f2e0b9fa8e",
    "f7f1ed05-9f6d-47a2-aaae-29d317c6f066",
    "6365d5a7-0f0d-45e5-87f6-0da56b6a4f7d",
    "de974d24-d9c6-4d3e-bf91-f4455120b917",
    "1ac14e77-02e7-4e5d-b744-2eb1ae5198b7",
    "d65231b0-b2f1-4857-a4ce-a8e7c6ea7d27",
    "f38bf404-1d43-42f2-9305-67de0b28fc23",
    "fd228cb7-ae11-4ae3-864c-16f3910ab8fe",
    "dfdf76a2-c82a-4d63-906a-5644ac457385",
];

type RegCreateKeyExWFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCWSTR,
    reserved: u32,
    class: PCWSTR,
    options: u32,
    sam_desired: u32,
    security_attrs: *const c_void,
    result: *mut HKEY,
    disposition: *mut u32,
) -> u32;

type RegCreateKeyExAFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCSTR,
    reserved: u32,
    class: PCSTR,
    options: u32,
    sam_desired: u32,
    security_attrs: *const c_void,
    result: *mut HKEY,
    disposition: *mut u32,
) -> u32;

type RegCreateKeyWFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCWSTR,
    result: *mut HKEY,
) -> u32;

type RegCreateKeyTransactedWFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCWSTR,
    reserved: u32,
    class: PCWSTR,
    options: u32,
    sam_desired: u32,
    security_attrs: *const c_void,
    result: *mut HKEY,
    disposition: *mut u32,
    transaction: HANDLE,
    extended_parameter: *const c_void,
) -> u32;

type RegOpenKeyExWFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCWSTR,
    options: u32,
    sam_desired: u32,
    result: *mut HKEY,
) -> u32;

type RegOpenKeyExAFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCSTR,
    options: u32,
    sam_desired: u32,
    result: *mut HKEY,
) -> u32;

type RegOpenKeyWFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCWSTR,
    result: *mut HKEY,
) -> u32;

type RegOpenKeyTransactedWFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCWSTR,
    options: u32,
    sam_desired: u32,
    result: *mut HKEY,
    transaction: HANDLE,
    extended_parameter: *const c_void,
) -> u32;

type RegSetValueExWFn = unsafe extern "system" fn(
    hkey: HKEY,
    value_name: PCWSTR,
    reserved: u32,
    value_type: u32,
    data: *const u8,
    cb_data: u32,
) -> u32;

type RegSetValueExAFn = unsafe extern "system" fn(
    hkey: HKEY,
    value_name: PCSTR,
    reserved: u32,
    value_type: u32,
    data: *const u8,
    cb_data: u32,
) -> u32;

type RegSetKeyValueWFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCWSTR,
    value_name: PCWSTR,
    value_type: u32,
    data: *const c_void,
    cb_data: u32,
) -> u32;

type RegSetKeyValueAFn = unsafe extern "system" fn(
    hkey: HKEY,
    subkey: PCSTR,
    value_name: PCSTR,
    value_type: u32,
    data: *const c_void,
    cb_data: u32,
) -> u32;

type RegDeleteTreeWFn = unsafe extern "system" fn(hkey: HKEY, subkey: PCWSTR) -> u32;

type RegCloseKeyFn = unsafe extern "system" fn(hkey: HKEY) -> u32;

type ShGetKnownFolderPathFn = unsafe extern "system" fn(
    rfid: *const GUID,
    flags: u32,
    token: HANDLE,
    out_path: *mut PWSTR,
) -> HRESULT;

static SHIELD_ACTIVE: AtomicBool = AtomicBool::new(false);
static ORIG_REG_CREATE_KEY_EX_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_CREATE_KEY_EX_A: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_CREATE_KEY_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_CREATE_KEY_TRANSACTED_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_OPEN_KEY_EX_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_OPEN_KEY_EX_A: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_OPEN_KEY_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_OPEN_KEY_TRANSACTED_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_SET_VALUE_EX_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_SET_VALUE_EX_A: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_SET_KEY_VALUE_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_SET_KEY_VALUE_A: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_DELETE_TREE_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_CLOSE_KEY: AtomicUsize = AtomicUsize::new(0);
static ORIG_SH_GET_KNOWN_FOLDER_PATH: AtomicUsize = AtomicUsize::new(0);
static KNOWN_FOLDERS_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
static HKCU_REG_HANDLES: Mutex<Option<FxHashMap<usize, String>>> = Mutex::new(None);
static GUARD_EVENTS: Mutex<Vec<SandboxGuardEvent>> = Mutex::new(Vec::new());

fn record_event(api_name: &str, action: &str, target: impl Into<String>) {
    let mut log = GUARD_EVENTS.lock();
    if log.len() >= MAX_GUARD_EVENTS {
        log.remove(0);
    }
    log.push(SandboxGuardEvent {
        api_name: api_name.to_owned(),
        action: action.to_owned(),
        target: target.into(),
    });
}

pub fn sandbox_guard_events() -> Vec<SandboxGuardEvent> {
    GUARD_EVENTS.lock().clone()
}

pub fn clear_sandbox_guard_events() {
    GUARD_EVENTS.lock().clear();
}

fn is_hkcu_root(hkey_raw: usize) -> bool {
    hkey_raw == HKEY_CURRENT_USER_RAW || hkey_raw == (HKEY_CURRENT_USER.0 as usize)
}

fn normalize_reg_subkey(subkey: &str) -> String {
    let mut normalized = String::with_capacity(subkey.len());
    let mut prev_sep = false;
    for ch in subkey.chars() {
        if ch == '\\' || ch == '/' {
            if !normalized.is_empty() && !prev_sep {
                normalized.push('\\');
                prev_sep = true;
            }
        } else {
            normalized.push(ch.to_ascii_lowercase());
            prev_sep = false;
        }
    }
    while normalized.ends_with('\\') {
        normalized.pop();
    }
    normalized
}

pub fn is_write_capable_reg_sam(sam_desired: u32) -> bool {
    (sam_desired & REG_WRITE_ACCESS_MASK) != 0
}

pub fn resolve_hkcu_subkey_path(hkey_raw: usize, subkey: &str) -> Option<String> {
    let base = if is_hkcu_root(hkey_raw) {
        String::new()
    } else {
        HKCU_REG_HANDLES
            .lock()
            .as_ref()
            .and_then(|map| map.get(&hkey_raw).cloned())?
    };
    let child = normalize_reg_subkey(subkey);
    if base.is_empty() {
        Some(child)
    } else if child.is_empty() {
        Some(base)
    } else {
        Some(format!("{base}\\{child}"))
    }
}

pub fn record_hkcu_handle_open(
    parent_hkey_raw: usize,
    subkey: &str,
    opened_hkey_raw: usize,
) -> Option<String> {
    if opened_hkey_raw == 0 || is_hkcu_root(opened_hkey_raw) {
        return None;
    }
    let resolved = resolve_hkcu_subkey_path(parent_hkey_raw, subkey);
    let mut guard = HKCU_REG_HANDLES.lock();
    match resolved {
        Some(path) => {
            guard
                .get_or_insert_with(FxHashMap::default)
                .insert(opened_hkey_raw, path.clone());
            Some(path)
        }
        None => {
            if let Some(map) = guard.as_mut() {
                map.remove(&opened_hkey_raw);
            }
            None
        }
    }
}

pub fn untrack_hkcu_handle(hkey_raw: usize) {
    if let Some(map) = HKCU_REG_HANDLES.lock().as_mut() {
        map.remove(&hkey_raw);
    }
}

pub fn clear_tracked_hkcu_handles() {
    if let Some(map) = HKCU_REG_HANDLES.lock().as_mut() {
        map.clear();
    }
}

pub fn tracked_hkcu_handle_path(hkey_raw: usize) -> Option<String> {
    HKCU_REG_HANDLES
        .lock()
        .as_ref()
        .and_then(|map| map.get(&hkey_raw).cloned())
}

pub fn should_block_hkcu_registry(hkey_raw: usize, subkey: &str) -> bool {
    resolve_hkcu_subkey_path(hkey_raw, subkey)
        .is_some_and(|full_path| is_blocked_registry_subkey(&full_path))
}

pub fn should_block_hkcu_open(hkey_raw: usize, subkey: &str, sam_desired: u32) -> bool {
    is_write_capable_reg_sam(sam_desired) && should_block_hkcu_registry(hkey_raw, subkey)
}

pub fn should_block_hkcu_value_write(hkey_raw: usize) -> bool {
    if is_hkcu_root(hkey_raw) {
        return true;
    }
    HKCU_REG_HANDLES
        .lock()
        .as_ref()
        .and_then(|map| map.get(&hkey_raw))
        .is_some_and(|path| path.is_empty() || is_blocked_registry_subkey(path))
}

pub fn should_block_hkcu_set_key_value(hkey_raw: usize, subkey: &str) -> bool {
    let child = normalize_reg_subkey(subkey);
    if child.is_empty() {
        should_block_hkcu_value_write(hkey_raw)
    } else {
        should_block_hkcu_registry(hkey_raw, &child)
    }
}

pub fn format_guid_folder_name(guid: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        guid.data1,
        guid.data2,
        guid.data3,
        guid.data4[0],
        guid.data4[1],
        guid.data4[2],
        guid.data4[3],
        guid.data4[4],
        guid.data4[5],
        guid.data4[6],
        guid.data4[7],
    )
}

pub fn is_readonly_system_known_folder(guid: &GUID) -> bool {
    let formatted = format_guid_folder_name(guid);
    READONLY_SYSTEM_KNOWN_FOLDERS.contains(&formatted.as_str())
}

pub fn resolve_sandbox_known_folder(known_folders_root: &Path, guid: &GUID) -> PathBuf {
    known_folders_root.join(format_guid_folder_name(guid))
}

pub fn sandbox_profile_dir(known_folders_root: &Path) -> PathBuf {
    known_folders_root.join(SANDBOX_PROFILE_GUID)
}

pub fn fill_wide_profile_buffer(
    path: &Path,
    out_buf: Option<&mut [u16]>,
    in_out_size: &mut u32,
) -> Result<(), u32> {
    let mut wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    wide.push(0);
    let needed = wide.len() as u32;
    let cap = *in_out_size;
    match out_buf {
        Some(buf) if cap >= needed && buf.len() >= wide.len() => {
            buf[..wide.len()].copy_from_slice(&wide);
            *in_out_size = needed;
            Ok(())
        }
        _ => {
            *in_out_size = needed;
            Err(ERROR_INSUFFICIENT_BUFFER.0)
        }
    }
}

unsafe extern "system" fn hook_cred_read_w(
    target_name: PCWSTR,
    _cred_type: u32,
    _flags: u32,
    out_cred: *mut *mut c_void,
) -> BOOL {
    sunrise_abi::ffi_guard!(
        "hook_cred_read_w",
        {
            if !out_cred.is_null() {
                unsafe { *out_cred = std::ptr::null_mut() };
            }
            let target = unsafe { read_wide_str(target_name) };
            record_event("CredReadW", "blocked", target);
            unsafe { SetLastError(ERROR_NOT_FOUND) };
            FALSE
        },
        fallback => {
            if !out_cred.is_null() {
                unsafe { *out_cred = std::ptr::null_mut() };
            }
            unsafe { SetLastError(ERROR_NOT_FOUND) };
            FALSE
        }
    )
}

unsafe extern "system" fn hook_cred_write_w(_cred: *const c_void, _flags: u32) -> BOOL {
    sunrise_abi::ffi_guard!(
        "hook_cred_write_w",
        {
            record_event("CredWriteW", "blocked", "credential");
            unsafe { SetLastError(ERROR_NOT_FOUND) };
            FALSE
        },
        fallback => {
            unsafe { SetLastError(ERROR_NOT_FOUND) };
            FALSE
        }
    )
}

unsafe extern "system" fn hook_cred_delete_w(
    target_name: PCWSTR,
    _cred_type: u32,
    _flags: u32,
) -> BOOL {
    sunrise_abi::ffi_guard!(
        "hook_cred_delete_w",
        {
            let target = unsafe { read_wide_str(target_name) };
            record_event("CredDeleteW", "blocked", target);
            unsafe { SetLastError(ERROR_NOT_FOUND) };
            FALSE
        },
        fallback => {
            unsafe { SetLastError(ERROR_NOT_FOUND) };
            FALSE
        }
    )
}

unsafe extern "system" fn hook_cred_enumerate_w(
    filter: PCWSTR,
    _flags: u32,
    count: *mut u32,
    credentials: *mut *mut c_void,
) -> BOOL {
    sunrise_abi::ffi_guard!(
        "hook_cred_enumerate_w",
        {
            if !count.is_null() {
                unsafe { *count = 0 };
            }
            if !credentials.is_null() {
                unsafe { *credentials = std::ptr::null_mut() };
            }
            let target = unsafe { read_wide_str(filter) };
            record_event("CredEnumerateW", "blocked", target);
            unsafe { SetLastError(ERROR_NOT_FOUND) };
            FALSE
        },
        fallback => {
            if !count.is_null() {
                unsafe { *count = 0 };
            }
            if !credentials.is_null() {
                unsafe { *credentials = std::ptr::null_mut() };
            }
            unsafe { SetLastError(ERROR_NOT_FOUND) };
            FALSE
        }
    )
}

unsafe extern "system" fn hook_shell_notify_icon_w(message: u32, _data: *const c_void) -> BOOL {
    sunrise_abi::ffi_guard!(
        "hook_shell_notify_icon_w",
        {
            record_event("Shell_NotifyIconW", "blocked", format!("msg={message}"));
            TRUE
        },
        fallback => TRUE
    )
}

unsafe extern "system" fn hook_wer_register_runtime_exception_module(
    out_of_process_callback_dll: PCWSTR,
    _context: *const c_void,
) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "hook_wer_register_runtime_exception_module",
        {
            let target = unsafe { read_wide_str(out_of_process_callback_dll) };
            record_event("WerRegisterRuntimeExceptionModule", "blocked", target);
            S_OK
        },
        fallback => S_OK
    )
}

unsafe extern "system" fn hook_reg_create_key_ex_w(
    hkey: HKEY,
    subkey: PCWSTR,
    reserved: u32,
    class: PCWSTR,
    options: u32,
    sam_desired: u32,
    security_attrs: *const c_void,
    result: *mut HKEY,
    disposition: *mut u32,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_create_key_ex_w",
        {
            let subkey_str = unsafe { read_wide_str(subkey) };
            let resolved = resolve_hkcu_subkey_path(hkey.0 as usize, &subkey_str);
            if let Some(ref full_path) = resolved
                && is_blocked_registry_subkey(full_path)
            {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegCreateKeyExW", "blocked", full_path.clone());
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_CREATE_KEY_EX_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegCreateKeyExWFn = unsafe { std::mem::transmute(orig) };
            let status = unsafe {
                f(
                    hkey,
                    subkey,
                    reserved,
                    class,
                    options,
                    sam_desired,
                    security_attrs,
                    result,
                    disposition,
                )
            };
            if status == ERROR_SUCCESS.0 && !result.is_null() {
                let opened = unsafe { (*result).0 as usize };
                record_hkcu_handle_open(hkey.0 as usize, &subkey_str, opened);
            }
            status
        },
        fallback => {
            if !result.is_null() {
                unsafe { *result = HKEY::default() };
            }
            ERROR_ACCESS_DENIED.0
        }
    )
}

unsafe extern "system" fn hook_reg_create_key_ex_a(
    hkey: HKEY,
    subkey: PCSTR,
    reserved: u32,
    class: PCSTR,
    options: u32,
    sam_desired: u32,
    security_attrs: *const c_void,
    result: *mut HKEY,
    disposition: *mut u32,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_create_key_ex_a",
        {
            let subkey_str = unsafe { read_ansi_str(subkey) };
            let resolved = resolve_hkcu_subkey_path(hkey.0 as usize, &subkey_str);
            if let Some(ref full_path) = resolved
                && is_blocked_registry_subkey(full_path)
            {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegCreateKeyExA", "blocked", full_path.clone());
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_CREATE_KEY_EX_A.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegCreateKeyExAFn = unsafe { std::mem::transmute(orig) };
            let status = unsafe {
                f(
                    hkey,
                    subkey,
                    reserved,
                    class,
                    options,
                    sam_desired,
                    security_attrs,
                    result,
                    disposition,
                )
            };
            if status == ERROR_SUCCESS.0 && !result.is_null() {
                let opened = unsafe { (*result).0 as usize };
                record_hkcu_handle_open(hkey.0 as usize, &subkey_str, opened);
            }
            status
        },
        fallback => {
            if !result.is_null() {
                unsafe { *result = HKEY::default() };
            }
            ERROR_ACCESS_DENIED.0
        }
    )
}

unsafe extern "system" fn hook_reg_create_key_w(
    hkey: HKEY,
    subkey: PCWSTR,
    result: *mut HKEY,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_create_key_w",
        {
            let subkey_str = unsafe { read_wide_str(subkey) };
            let resolved = resolve_hkcu_subkey_path(hkey.0 as usize, &subkey_str);
            if let Some(ref full_path) = resolved
                && is_blocked_registry_subkey(full_path)
            {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegCreateKeyW", "blocked", full_path.clone());
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_CREATE_KEY_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegCreateKeyWFn = unsafe { std::mem::transmute(orig) };
            let status = unsafe { f(hkey, subkey, result) };
            if status == ERROR_SUCCESS.0 && !result.is_null() {
                let opened = unsafe { (*result).0 as usize };
                record_hkcu_handle_open(hkey.0 as usize, &subkey_str, opened);
            }
            status
        },
        fallback => {
            if !result.is_null() {
                unsafe { *result = HKEY::default() };
            }
            ERROR_ACCESS_DENIED.0
        }
    )
}

unsafe extern "system" fn hook_reg_create_key_transacted_w(
    hkey: HKEY,
    subkey: PCWSTR,
    reserved: u32,
    class: PCWSTR,
    options: u32,
    sam_desired: u32,
    security_attrs: *const c_void,
    result: *mut HKEY,
    disposition: *mut u32,
    transaction: HANDLE,
    extended_parameter: *const c_void,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_create_key_transacted_w",
        {
            let subkey_str = unsafe { read_wide_str(subkey) };
            let resolved = resolve_hkcu_subkey_path(hkey.0 as usize, &subkey_str);
            if let Some(ref full_path) = resolved
                && is_blocked_registry_subkey(full_path)
            {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegCreateKeyTransactedW", "blocked", full_path.clone());
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_CREATE_KEY_TRANSACTED_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegCreateKeyTransactedWFn = unsafe { std::mem::transmute(orig) };
            let status = unsafe {
                f(
                    hkey,
                    subkey,
                    reserved,
                    class,
                    options,
                    sam_desired,
                    security_attrs,
                    result,
                    disposition,
                    transaction,
                    extended_parameter,
                )
            };
            if status == ERROR_SUCCESS.0 && !result.is_null() {
                let opened = unsafe { (*result).0 as usize };
                record_hkcu_handle_open(hkey.0 as usize, &subkey_str, opened);
            }
            status
        },
        fallback => {
            if !result.is_null() {
                unsafe { *result = HKEY::default() };
            }
            ERROR_ACCESS_DENIED.0
        }
    )
}

unsafe extern "system" fn hook_reg_open_key_ex_w(
    hkey: HKEY,
    subkey: PCWSTR,
    options: u32,
    sam_desired: u32,
    result: *mut HKEY,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_open_key_ex_w",
        {
            let subkey_str = unsafe { read_wide_str(subkey) };
            let resolved = resolve_hkcu_subkey_path(hkey.0 as usize, &subkey_str);
            if let Some(ref full_path) = resolved
                && is_blocked_registry_subkey(full_path)
                && is_write_capable_reg_sam(sam_desired)
            {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegOpenKeyExW", "blocked", full_path.clone());
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_OPEN_KEY_EX_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegOpenKeyExWFn = unsafe { std::mem::transmute(orig) };
            let status = unsafe { f(hkey, subkey, options, sam_desired, result) };
            if status == ERROR_SUCCESS.0 && !result.is_null() {
                let opened = unsafe { (*result).0 as usize };
                record_hkcu_handle_open(hkey.0 as usize, &subkey_str, opened);
            }
            status
        },
        fallback => {
            if !result.is_null() {
                unsafe { *result = HKEY::default() };
            }
            ERROR_ACCESS_DENIED.0
        }
    )
}

unsafe extern "system" fn hook_reg_open_key_ex_a(
    hkey: HKEY,
    subkey: PCSTR,
    options: u32,
    sam_desired: u32,
    result: *mut HKEY,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_open_key_ex_a",
        {
            let subkey_str = unsafe { read_ansi_str(subkey) };
            let resolved = resolve_hkcu_subkey_path(hkey.0 as usize, &subkey_str);
            if let Some(ref full_path) = resolved
                && is_blocked_registry_subkey(full_path)
                && is_write_capable_reg_sam(sam_desired)
            {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegOpenKeyExA", "blocked", full_path.clone());
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_OPEN_KEY_EX_A.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegOpenKeyExAFn = unsafe { std::mem::transmute(orig) };
            let status = unsafe { f(hkey, subkey, options, sam_desired, result) };
            if status == ERROR_SUCCESS.0 && !result.is_null() {
                let opened = unsafe { (*result).0 as usize };
                record_hkcu_handle_open(hkey.0 as usize, &subkey_str, opened);
            }
            status
        },
        fallback => {
            if !result.is_null() {
                unsafe { *result = HKEY::default() };
            }
            ERROR_ACCESS_DENIED.0
        }
    )
}

unsafe extern "system" fn hook_reg_open_key_w(
    hkey: HKEY,
    subkey: PCWSTR,
    result: *mut HKEY,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_open_key_w",
        {
            let subkey_str = unsafe { read_wide_str(subkey) };
            let resolved = resolve_hkcu_subkey_path(hkey.0 as usize, &subkey_str);
            if let Some(ref full_path) = resolved
                && is_blocked_registry_subkey(full_path)
            {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegOpenKeyW", "blocked", full_path.clone());
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_OPEN_KEY_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegOpenKeyWFn = unsafe { std::mem::transmute(orig) };
            let status = unsafe { f(hkey, subkey, result) };
            if status == ERROR_SUCCESS.0 && !result.is_null() {
                let opened = unsafe { (*result).0 as usize };
                record_hkcu_handle_open(hkey.0 as usize, &subkey_str, opened);
            }
            status
        },
        fallback => {
            if !result.is_null() {
                unsafe { *result = HKEY::default() };
            }
            ERROR_ACCESS_DENIED.0
        }
    )
}

unsafe extern "system" fn hook_reg_open_key_transacted_w(
    hkey: HKEY,
    subkey: PCWSTR,
    options: u32,
    sam_desired: u32,
    result: *mut HKEY,
    transaction: HANDLE,
    extended_parameter: *const c_void,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_open_key_transacted_w",
        {
            let subkey_str = unsafe { read_wide_str(subkey) };
            let resolved = resolve_hkcu_subkey_path(hkey.0 as usize, &subkey_str);
            if let Some(ref full_path) = resolved
                && is_blocked_registry_subkey(full_path)
                && is_write_capable_reg_sam(sam_desired)
            {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegOpenKeyTransactedW", "blocked", full_path.clone());
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_OPEN_KEY_TRANSACTED_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegOpenKeyTransactedWFn = unsafe { std::mem::transmute(orig) };
            let status = unsafe {
                f(
                    hkey,
                    subkey,
                    options,
                    sam_desired,
                    result,
                    transaction,
                    extended_parameter,
                )
            };
            if status == ERROR_SUCCESS.0 && !result.is_null() {
                let opened = unsafe { (*result).0 as usize };
                record_hkcu_handle_open(hkey.0 as usize, &subkey_str, opened);
            }
            status
        },
        fallback => {
            if !result.is_null() {
                unsafe { *result = HKEY::default() };
            }
            ERROR_ACCESS_DENIED.0
        }
    )
}

unsafe extern "system" fn hook_reg_set_value_ex_w(
    hkey: HKEY,
    value_name: PCWSTR,
    reserved: u32,
    value_type: u32,
    data: *const u8,
    cb_data: u32,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_set_value_ex_w",
        {
            let hkey_raw = hkey.0 as usize;
            if should_block_hkcu_value_write(hkey_raw) {
                let val_str = unsafe { read_wide_str(value_name) };
                let key_path = tracked_hkcu_handle_path(hkey_raw)
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| "HKEY_CURRENT_USER".to_owned());
                let target = if val_str.is_empty() {
                    key_path
                } else {
                    format!("{key_path}\\{val_str}")
                };
                record_event("RegSetValueExW", "blocked", target);
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_SET_VALUE_EX_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegSetValueExWFn = unsafe { std::mem::transmute(orig) };
            unsafe { f(hkey, value_name, reserved, value_type, data, cb_data) }
        },
        fallback => ERROR_ACCESS_DENIED.0
    )
}

unsafe extern "system" fn hook_reg_set_value_ex_a(
    hkey: HKEY,
    value_name: PCSTR,
    reserved: u32,
    value_type: u32,
    data: *const u8,
    cb_data: u32,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_set_value_ex_a",
        {
            let hkey_raw = hkey.0 as usize;
            if should_block_hkcu_value_write(hkey_raw) {
                let val_str = unsafe { read_ansi_str(value_name) };
                let key_path = tracked_hkcu_handle_path(hkey_raw)
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| "HKEY_CURRENT_USER".to_owned());
                let target = if val_str.is_empty() {
                    key_path
                } else {
                    format!("{key_path}\\{val_str}")
                };
                record_event("RegSetValueExA", "blocked", target);
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_SET_VALUE_EX_A.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegSetValueExAFn = unsafe { std::mem::transmute(orig) };
            unsafe { f(hkey, value_name, reserved, value_type, data, cb_data) }
        },
        fallback => ERROR_ACCESS_DENIED.0
    )
}

unsafe extern "system" fn hook_reg_set_key_value_w(
    hkey: HKEY,
    subkey: PCWSTR,
    value_name: PCWSTR,
    value_type: u32,
    data: *const c_void,
    cb_data: u32,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_set_key_value_w",
        {
            let hkey_raw = hkey.0 as usize;
            let subkey_str = unsafe { read_wide_str(subkey) };
            if should_block_hkcu_set_key_value(hkey_raw, &subkey_str) {
                let target = resolve_hkcu_subkey_path(hkey_raw, &subkey_str)
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| "HKEY_CURRENT_USER".to_owned());
                record_event("RegSetKeyValueW", "blocked", target);
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_SET_KEY_VALUE_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegSetKeyValueWFn = unsafe { std::mem::transmute(orig) };
            unsafe { f(hkey, subkey, value_name, value_type, data, cb_data) }
        },
        fallback => ERROR_ACCESS_DENIED.0
    )
}

unsafe extern "system" fn hook_reg_set_key_value_a(
    hkey: HKEY,
    subkey: PCSTR,
    value_name: PCSTR,
    value_type: u32,
    data: *const c_void,
    cb_data: u32,
) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_set_key_value_a",
        {
            let hkey_raw = hkey.0 as usize;
            let subkey_str = unsafe { read_ansi_str(subkey) };
            if should_block_hkcu_set_key_value(hkey_raw, &subkey_str) {
                let target = resolve_hkcu_subkey_path(hkey_raw, &subkey_str)
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| "HKEY_CURRENT_USER".to_owned());
                record_event("RegSetKeyValueA", "blocked", target);
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_SET_KEY_VALUE_A.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegSetKeyValueAFn = unsafe { std::mem::transmute(orig) };
            unsafe { f(hkey, subkey, value_name, value_type, data, cb_data) }
        },
        fallback => ERROR_ACCESS_DENIED.0
    )
}

unsafe extern "system" fn hook_reg_delete_tree_w(hkey: HKEY, subkey: PCWSTR) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_delete_tree_w",
        {
            let hkey_raw = hkey.0 as usize;
            let subkey_str = unsafe { read_wide_str(subkey) };
            if should_block_hkcu_registry(hkey_raw, &subkey_str) {
                let target = resolve_hkcu_subkey_path(hkey_raw, &subkey_str).unwrap_or(subkey_str);
                record_event("RegDeleteTreeW", "blocked", target);
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_DELETE_TREE_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegDeleteTreeWFn = unsafe { std::mem::transmute(orig) };
            unsafe { f(hkey, subkey) }
        },
        fallback => ERROR_ACCESS_DENIED.0
    )
}

unsafe extern "system" fn hook_reg_close_key(hkey: HKEY) -> u32 {
    sunrise_abi::ffi_guard!(
        "hook_reg_close_key",
        {
            untrack_hkcu_handle(hkey.0 as usize);
            let orig = ORIG_REG_CLOSE_KEY.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegCloseKeyFn = unsafe { std::mem::transmute(orig) };
            unsafe { f(hkey) }
        },
        fallback => ERROR_ACCESS_DENIED.0
    )
}

unsafe extern "system" fn hook_sh_get_known_folder_path(
    rfid: *const GUID,
    flags: u32,
    token: HANDLE,
    out_path: *mut PWSTR,
) -> HRESULT {
    sunrise_abi::ffi_guard!(
        "hook_sh_get_known_folder_path",
        {
            let root = KNOWN_FOLDERS_ROOT.lock().clone();
            if let (Some(root_dir), false, false) = (root, rfid.is_null(), out_path.is_null()) {
                let guid = unsafe { *rfid };
                if is_readonly_system_known_folder(&guid) {
                    record_event(
                        "SHGetKnownFolderPath",
                        "passthrough_system",
                        format_guid_folder_name(&guid),
                    );
                    let orig = ORIG_SH_GET_KNOWN_FOLDER_PATH.load(Ordering::Acquire);
                    if orig != 0 {
                        let f: ShGetKnownFolderPathFn = unsafe { std::mem::transmute(orig) };
                        return unsafe { f(rfid, flags, token, out_path) };
                    }
                }
                let redirected = resolve_sandbox_known_folder(&root_dir, &guid);
                let _ = std::fs::create_dir_all(&redirected);
                let mut wide: Vec<u16> = redirected
                    .as_os_str()
                    .to_string_lossy()
                    .encode_utf16()
                    .collect();
                wide.push(0);
                let byte_len = wide.len() * std::mem::size_of::<u16>();
                let buf = unsafe { CoTaskMemAlloc(byte_len) as *mut u16 };
                if !buf.is_null() {
                    unsafe {
                        std::ptr::copy_nonoverlapping(wide.as_ptr(), buf, wide.len());
                        *out_path = PWSTR(buf);
                    }
                    record_event(
                        "SHGetKnownFolderPath",
                        "redirected",
                        redirected.to_string_lossy().into_owned(),
                    );
                    return S_OK;
                }
            }
            let orig = ORIG_SH_GET_KNOWN_FOLDER_PATH.load(Ordering::Acquire);
            if orig == 0 {
                return HRESULT(-2147467259);
            }
            let f: ShGetKnownFolderPathFn = unsafe { std::mem::transmute(orig) };
            unsafe { f(rfid, flags, token, out_path) }
        },
        fallback => HRESULT(-2147467259)
    )
}

unsafe extern "system" fn hook_get_user_profile_directory_w(
    _token: HANDLE,
    profile_dir: PWSTR,
    size: *mut u32,
) -> BOOL {
    sunrise_abi::ffi_guard!(
        "hook_get_user_profile_directory_w",
        {
            if size.is_null() {
                unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
                return FALSE;
            }
            let root = KNOWN_FOLDERS_ROOT
                .lock()
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("sunrise-sandbox-known-folders"));
            let target_dir = sandbox_profile_dir(&root);
            let _ = std::fs::create_dir_all(&target_dir);

            let mut cur_size = unsafe { *size };
            let buf_opt = if profile_dir.is_null() || cur_size == 0 {
                None
            } else {
                Some(unsafe { std::slice::from_raw_parts_mut(profile_dir.0, cur_size as usize) })
            };
            match fill_wide_profile_buffer(&target_dir, buf_opt, &mut cur_size) {
                Ok(()) => {
                    unsafe { *size = cur_size };
                    record_event(
                        "GetUserProfileDirectoryW",
                        "redirected",
                        target_dir.to_string_lossy().into_owned(),
                    );
                    TRUE
                }
                Err(err_code) => {
                    unsafe {
                        *size = cur_size;
                        SetLastError(windows::Win32::Foundation::WIN32_ERROR(err_code));
                    }
                    FALSE
                }
            }
        },
        fallback => {
            unsafe { SetLastError(ERROR_INVALID_PARAMETER) };
            FALSE
        }
    )
}

pub struct SandboxShield {
    hooks: IatHookTable,
    known_folders_dir: PathBuf,
}

impl SandboxShield {
    pub unsafe fn install_if_isolated(
        module_base: usize,
        known_folders_dir: Option<PathBuf>,
    ) -> Result<Option<Self>, HooksError> {
        if !is_sandbox_isolated() {
            return Ok(None);
        }
        let dir = known_folders_dir
            .or_else(|| std::env::var_os("SUNRISE_SANDBOX_KNOWN_FOLDERS").map(PathBuf::from))
            .unwrap_or_else(|| std::env::temp_dir().join("sunrise-sandbox-known-folders"));
        let shield = unsafe { Self::install(module_base, dir)? };
        Ok(Some(shield))
    }

    pub unsafe fn install(
        module_base: usize,
        known_folders_dir: PathBuf,
    ) -> Result<Self, HooksError> {
        let _ = std::fs::create_dir_all(&known_folders_dir);
        *KNOWN_FOLDERS_ROOT.lock() = Some(known_folders_dir.clone());
        *HKCU_REG_HANDLES.lock() = Some(FxHashMap::default());

        let mut hooks = IatHookTable::new();

        let cred_dlls = [
            "advapi32.dll",
            "api-ms-win-security-credentials-l1-1-0.dll",
        ];
        let reg_dlls = [
            "advapi32.dll",
            "api-ms-win-core-registry-l1-1-0.dll",
            "api-ms-win-core-registry-l2-1-0.dll",
            "kernelbase.dll",
        ];
        let wer_dlls = ["kernel32.dll", "kernelbase.dll", "wer.dll"];

        for slot in unsafe { find_iat_slots_any_dll(module_base, &cred_dlls, "CredReadW") } {
            unsafe {
                hooks.push_hook(IatHook::install_slot(slot, hook_cred_read_w as *const () as usize)?);
            }
        }
        for slot in unsafe { find_iat_slots_any_dll(module_base, &cred_dlls, "CredWriteW") } {
            unsafe {
                hooks.push_hook(IatHook::install_slot(slot, hook_cred_write_w as *const () as usize)?);
            }
        }
        for slot in unsafe { find_iat_slots_any_dll(module_base, &cred_dlls, "CredDeleteW") } {
            unsafe {
                hooks.push_hook(IatHook::install_slot(slot, hook_cred_delete_w as *const () as usize)?);
            }
        }
        for slot in unsafe { find_iat_slots_any_dll(module_base, &cred_dlls, "CredEnumerateW") } {
            unsafe {
                hooks.push_hook(IatHook::install_slot(
                    slot,
                    hook_cred_enumerate_w as *const () as usize,
                )?);
            }
        }
        for slot in unsafe { find_iat_slots_any_dll(module_base, &["shell32.dll"], "Shell_NotifyIconW") } {
            unsafe {
                hooks.push_hook(IatHook::install_slot(
                    slot,
                    hook_shell_notify_icon_w as *const () as usize,
                )?);
            }
        }
        for slot in unsafe {
            find_iat_slots_any_dll(module_base, &wer_dlls, "WerRegisterRuntimeExceptionModule")
        } {
            unsafe {
                hooks.push_hook(IatHook::install_slot(
                    slot,
                    hook_wer_register_runtime_exception_module as *const () as usize,
                )?);
            }
        }
        let reg_hooks: [(&str, usize, &AtomicUsize); 14] = [
            (
                "RegCreateKeyExW",
                hook_reg_create_key_ex_w as *const () as usize,
                &ORIG_REG_CREATE_KEY_EX_W,
            ),
            (
                "RegCreateKeyExA",
                hook_reg_create_key_ex_a as *const () as usize,
                &ORIG_REG_CREATE_KEY_EX_A,
            ),
            (
                "RegCreateKeyW",
                hook_reg_create_key_w as *const () as usize,
                &ORIG_REG_CREATE_KEY_W,
            ),
            (
                "RegCreateKeyTransactedW",
                hook_reg_create_key_transacted_w as *const () as usize,
                &ORIG_REG_CREATE_KEY_TRANSACTED_W,
            ),
            (
                "RegOpenKeyExW",
                hook_reg_open_key_ex_w as *const () as usize,
                &ORIG_REG_OPEN_KEY_EX_W,
            ),
            (
                "RegOpenKeyExA",
                hook_reg_open_key_ex_a as *const () as usize,
                &ORIG_REG_OPEN_KEY_EX_A,
            ),
            (
                "RegOpenKeyW",
                hook_reg_open_key_w as *const () as usize,
                &ORIG_REG_OPEN_KEY_W,
            ),
            (
                "RegOpenKeyTransactedW",
                hook_reg_open_key_transacted_w as *const () as usize,
                &ORIG_REG_OPEN_KEY_TRANSACTED_W,
            ),
            (
                "RegSetValueExW",
                hook_reg_set_value_ex_w as *const () as usize,
                &ORIG_REG_SET_VALUE_EX_W,
            ),
            (
                "RegSetValueExA",
                hook_reg_set_value_ex_a as *const () as usize,
                &ORIG_REG_SET_VALUE_EX_A,
            ),
            (
                "RegSetKeyValueW",
                hook_reg_set_key_value_w as *const () as usize,
                &ORIG_REG_SET_KEY_VALUE_W,
            ),
            (
                "RegSetKeyValueA",
                hook_reg_set_key_value_a as *const () as usize,
                &ORIG_REG_SET_KEY_VALUE_A,
            ),
            (
                "RegDeleteTreeW",
                hook_reg_delete_tree_w as *const () as usize,
                &ORIG_REG_DELETE_TREE_W,
            ),
            (
                "RegCloseKey",
                hook_reg_close_key as *const () as usize,
                &ORIG_REG_CLOSE_KEY,
            ),
        ];
        for (fn_name, replacement, orig_slot) in reg_hooks {
            for slot in unsafe { find_iat_slots_any_dll(module_base, &reg_dlls, fn_name) } {
                let h = unsafe {
                    IatHook::install_slot_with_publisher(slot, replacement, |orig| {
                        orig_slot.store(orig, Ordering::Release);
                    })?
                };
                unsafe { hooks.push_hook(h) };
            }
        }
        for slot in unsafe {
            find_iat_slots_any_dll(module_base, &["shell32.dll"], "SHGetKnownFolderPath")
        } {
            let h = unsafe {
                IatHook::install_slot_with_publisher(
                    slot,
                    hook_sh_get_known_folder_path as *const () as usize,
                    |orig| ORIG_SH_GET_KNOWN_FOLDER_PATH.store(orig, Ordering::Release),
                )?
            };
            unsafe { hooks.push_hook(h) };
        }
        for slot in unsafe {
            find_iat_slots_any_dll(module_base, &["userenv.dll"], "GetUserProfileDirectoryW")
        } {
            let h = unsafe {
                IatHook::install_slot(slot, hook_get_user_profile_directory_w as *const () as usize)?
            };
            unsafe { hooks.push_hook(h) };
        }

        SHIELD_ACTIVE.store(true, Ordering::Release);
        Ok(Self {
            hooks,
            known_folders_dir,
        })
    }

    pub fn installed_hook_count(&self) -> usize {
        self.hooks.len()
    }

    pub fn known_folders_dir(&self) -> &Path {
        &self.known_folders_dir
    }

    pub fn is_active() -> bool {
        SHIELD_ACTIVE.load(Ordering::Acquire)
    }
}

impl Drop for SandboxShield {
    fn drop(&mut self) {
        self.hooks.rollback();
        SHIELD_ACTIVE.store(false, Ordering::Release);
        clear_tracked_hkcu_handles();
    }
}

unsafe fn read_wide_str(ptr: PCWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < MAX_REG_STR_LEN {
        if unsafe { *ptr.0.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr.0, len) };
    String::from_utf16_lossy(slice)
}

unsafe fn read_ansi_str(ptr: PCSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < MAX_REG_STR_LEN {
        if unsafe { *ptr.0.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr.0, len) };
    String::from_utf8_lossy(slice).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CString;
    use std::sync::atomic::AtomicUsize;
    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS, KEY_READ, KEY_SET_VALUE, KEY_WRITE,
    };

    static HOOK_TEST_LOCK: Mutex<()> = Mutex::new(());
    static NEXT_MOCK_HANDLE: AtomicUsize = AtomicUsize::new(0x4000_1000);
    static MOCK_ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe extern "system" fn mock_reg_open_key_ex_w(
        _hkey: HKEY,
        _subkey: PCWSTR,
        _options: u32,
        _sam_desired: u32,
        result: *mut HKEY,
    ) -> u32 {
        MOCK_ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        if !result.is_null() {
            let h = NEXT_MOCK_HANDLE.fetch_add(4, Ordering::AcqRel);
            unsafe { *result = HKEY(h as *mut c_void) };
        }
        ERROR_SUCCESS.0
    }

    unsafe extern "system" fn mock_reg_open_key_ex_a(
        _hkey: HKEY,
        _subkey: PCSTR,
        _options: u32,
        _sam_desired: u32,
        result: *mut HKEY,
    ) -> u32 {
        MOCK_ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        if !result.is_null() {
            let h = NEXT_MOCK_HANDLE.fetch_add(4, Ordering::AcqRel);
            unsafe { *result = HKEY(h as *mut c_void) };
        }
        ERROR_SUCCESS.0
    }

    unsafe extern "system" fn mock_reg_create_key_ex_w(
        _hkey: HKEY,
        _subkey: PCWSTR,
        _reserved: u32,
        _class: PCWSTR,
        _options: u32,
        _sam_desired: u32,
        _security_attrs: *const c_void,
        result: *mut HKEY,
        _disposition: *mut u32,
    ) -> u32 {
        MOCK_ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        if !result.is_null() {
            let h = NEXT_MOCK_HANDLE.fetch_add(4, Ordering::AcqRel);
            unsafe { *result = HKEY(h as *mut c_void) };
        }
        ERROR_SUCCESS.0
    }

    unsafe extern "system" fn mock_reg_set_value_ex_w(
        _hkey: HKEY,
        _value_name: PCWSTR,
        _reserved: u32,
        _value_type: u32,
        _data: *const u8,
        _cb_data: u32,
    ) -> u32 {
        MOCK_ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        ERROR_SUCCESS.0
    }

    unsafe extern "system" fn mock_reg_set_key_value_w(
        _hkey: HKEY,
        _subkey: PCWSTR,
        _value_name: PCWSTR,
        _value_type: u32,
        _data: *const c_void,
        _cb_data: u32,
    ) -> u32 {
        MOCK_ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        ERROR_SUCCESS.0
    }

    unsafe extern "system" fn mock_reg_delete_tree_w(_hkey: HKEY, _subkey: PCWSTR) -> u32 {
        MOCK_ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        ERROR_SUCCESS.0
    }

    unsafe extern "system" fn mock_reg_close_key(_hkey: HKEY) -> u32 {
        MOCK_ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
        ERROR_SUCCESS.0
    }

    #[test]
    fn hook_reg_open_relative_write_block_and_close_cleanup() {
        let _guard = HOOK_TEST_LOCK.lock();
        clear_tracked_hkcu_handles();
        clear_sandbox_guard_events();
        MOCK_ORIG_CALLS.store(0, Ordering::Release);

        ORIG_REG_OPEN_KEY_EX_W.store(
            mock_reg_open_key_ex_w as *const () as usize,
            Ordering::Release,
        );
        ORIG_REG_OPEN_KEY_EX_A.store(
            mock_reg_open_key_ex_a as *const () as usize,
            Ordering::Release,
        );
        ORIG_REG_CREATE_KEY_EX_W.store(
            mock_reg_create_key_ex_w as *const () as usize,
            Ordering::Release,
        );
        ORIG_REG_SET_VALUE_EX_W.store(
            mock_reg_set_value_ex_w as *const () as usize,
            Ordering::Release,
        );
        ORIG_REG_SET_KEY_VALUE_W.store(
            mock_reg_set_key_value_w as *const () as usize,
            Ordering::Release,
        );
        ORIG_REG_CLOSE_KEY.store(mock_reg_close_key as *const () as usize, Ordering::Release);

        // 1. Open HKCU\Software with KEY_READ -> allowed and tracked.
        let software_w = to_wide("Software");
        let mut h_software = HKEY::default();
        let st = unsafe {
            hook_reg_open_key_ex_w(
                HKEY_CURRENT_USER,
                PCWSTR(software_w.as_ptr()),
                0,
                KEY_READ.0,
                &mut h_software,
            )
        };
        assert_eq!(st, ERROR_SUCCESS.0);
        assert_eq!(
            tracked_hkcu_handle_path(h_software.0 as usize).as_deref(),
            Some("software")
        );

        // 2. Relative write-capable open under HKCU\Software -> Classes\discord is blocked.
        let classes_discord_w = to_wide(r"Classes\discord");
        let mut h_blocked = HKEY(0xDEAD as *mut c_void);
        let st = unsafe {
            hook_reg_open_key_ex_w(
                h_software,
                PCWSTR(classes_discord_w.as_ptr()),
                0,
                KEY_WRITE.0,
                &mut h_blocked,
            )
        };
        assert_eq!(st, ERROR_ACCESS_DENIED.0);
        assert_eq!(h_blocked, HKEY::default());

        // 3. Relative read-only open under HKCU\Software -> Classes is allowed AND tracked.
        let classes_w = to_wide("Classes");
        let mut h_classes_ro = HKEY::default();
        let st = unsafe {
            hook_reg_open_key_ex_w(
                h_software,
                PCWSTR(classes_w.as_ptr()),
                0,
                KEY_READ.0,
                &mut h_classes_ro,
            )
        };
        assert_eq!(st, ERROR_SUCCESS.0);
        assert_eq!(
            tracked_hkcu_handle_path(h_classes_ro.0 as usize).as_deref(),
            Some(r"software\classes")
        );

        // 4. RegSetValueExW on tracked blocked handle is denied even with innocent value name.
        let val_w = to_wide("URL Protocol");
        let st = unsafe {
            hook_reg_set_value_ex_w(h_classes_ro, PCWSTR(val_w.as_ptr()), 0, 1, std::ptr::null(), 0)
        };
        assert_eq!(st, ERROR_ACCESS_DENIED.0);

        // 5. RegCreateKeyExW under tracked blocked handle is denied.
        let discord_w = to_wide("discord");
        let mut h_child = HKEY::default();
        let st = unsafe {
            hook_reg_create_key_ex_w(
                h_classes_ro,
                PCWSTR(discord_w.as_ptr()),
                0,
                PCWSTR::null(),
                0,
                KEY_ALL_ACCESS.0,
                std::ptr::null(),
                &mut h_child,
                std::ptr::null_mut(),
            )
        };
        assert_eq!(st, ERROR_ACCESS_DENIED.0);

        // 6. RegSetKeyValueW via relative subkey under HKCU\Software is denied.
        let st = unsafe {
            hook_reg_set_key_value_w(
                h_software,
                PCWSTR(classes_discord_w.as_ptr()),
                PCWSTR(val_w.as_ptr()),
                1,
                std::ptr::null(),
                0,
            )
        };
        assert_eq!(st, ERROR_ACCESS_DENIED.0);

        // 7. ANSI RegOpenKeyExA relative write open under HKCU\Software -> Classes\discord is denied.
        let classes_a = CString::new(r"Classes\discord").unwrap();
        let mut h_ansi = HKEY::default();
        let st = unsafe {
            hook_reg_open_key_ex_a(
                h_software,
                PCSTR(classes_a.as_ptr() as *const u8),
                0,
                KEY_SET_VALUE.0,
                &mut h_ansi,
            )
        };
        assert_eq!(st, ERROR_ACCESS_DENIED.0);

        // 8. Allowed HKCU path (Software\DiscordSunrise\Settings) and HKLM pass through.
        let allowed_w = to_wide(r"DiscordSunrise\Settings");
        let mut h_allowed = HKEY::default();
        let st = unsafe {
            hook_reg_open_key_ex_w(
                h_software,
                PCWSTR(allowed_w.as_ptr()),
                0,
                KEY_WRITE.0,
                &mut h_allowed,
            )
        };
        assert_eq!(st, ERROR_SUCCESS.0);
        let st = unsafe {
            hook_reg_set_value_ex_w(
                h_allowed,
                PCWSTR(classes_discord_w.as_ptr()),
                0,
                1,
                std::ptr::null(),
                0,
            )
        };
        assert_eq!(st, ERROR_SUCCESS.0);

        let mut h_hklm = HKEY::default();
        let st = unsafe {
            hook_reg_open_key_ex_w(
                HKEY_LOCAL_MACHINE,
                PCWSTR(to_wide(r"SOFTWARE\Classes\discord").as_ptr()),
                0,
                KEY_WRITE.0,
                &mut h_hklm,
            )
        };
        assert_eq!(st, ERROR_SUCCESS.0);
        assert_eq!(tracked_hkcu_handle_path(h_hklm.0 as usize), None);

        // 9. RegCloseKey evicts tracked handle so subsequent reuse does not false-block.
        assert_eq!(unsafe { hook_reg_close_key(h_classes_ro) }, ERROR_SUCCESS.0);
        assert_eq!(tracked_hkcu_handle_path(h_classes_ro.0 as usize), None);
        assert!(!should_block_hkcu_value_write(h_classes_ro.0 as usize));

        assert_eq!(unsafe { hook_reg_close_key(h_software) }, ERROR_SUCCESS.0);
        assert_eq!(unsafe { hook_reg_close_key(h_allowed) }, ERROR_SUCCESS.0);
        clear_tracked_hkcu_handles();
    }

    #[test]
    fn hook_reg_delete_tree_blocks_only_shielded_keys() {
        let _guard = HOOK_TEST_LOCK.lock();
        ORIG_REG_DELETE_TREE_W.store(
            mock_reg_delete_tree_w as *const () as usize,
            Ordering::Release,
        );
        let software = 0x5000_1000usize;
        record_hkcu_handle_open(HKEY_CURRENT_USER.0 as usize, "Software", software);
        let delete = |key: HKEY, subkey: &str| unsafe {
            hook_reg_delete_tree_w(key, PCWSTR(to_wide(subkey).as_ptr()))
        };
        let calls = MOCK_ORIG_CALLS.load(Ordering::Acquire);

        let relative = HKEY(software as *mut c_void);
        assert_eq!(delete(relative, r"Classes\Discord"), ERROR_ACCESS_DENIED.0);
        assert_eq!(
            delete(HKEY_CURRENT_USER, r"Software\Classes\Discord"),
            ERROR_ACCESS_DENIED.0
        );
        assert_eq!(MOCK_ORIG_CALLS.load(Ordering::Acquire), calls);

        assert_eq!(delete(relative, "DiscordSunrise"), ERROR_SUCCESS.0);
        assert_eq!(
            delete(HKEY_LOCAL_MACHINE, r"Software\Classes\Discord"),
            ERROR_SUCCESS.0
        );
        assert_eq!(MOCK_ORIG_CALLS.load(Ordering::Acquire), calls + 2);
        untrack_hkcu_handle(software);
    }
}
