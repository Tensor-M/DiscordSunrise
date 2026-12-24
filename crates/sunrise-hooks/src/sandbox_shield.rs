use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use sunrise_abi::{SandboxGuardEvent, is_blocked_registry_subkey, is_sandbox_isolated};
use windows::Win32::Foundation::{
    BOOL, ERROR_ACCESS_DENIED, ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_PARAMETER,
    ERROR_NOT_FOUND, FALSE, HANDLE, S_OK, SetLastError, TRUE,
};
use windows::Win32::System::Com::CoTaskMemAlloc;
use windows::Win32::System::Registry::{HKEY, HKEY_CURRENT_USER};
use windows::core::{GUID, HRESULT, PCWSTR, PWSTR};

use crate::error::HooksError;
use crate::iat::{IatHook, IatHookTable, find_iat_slots_any_dll};

const HKEY_CURRENT_USER_RAW: usize = 0x8000_0001usize;
const MAX_GUARD_EVENTS: usize = 256;
pub const SANDBOX_PROFILE_GUID: &str = "5e6c858f-0e22-4760-9afe-ea3317b67173";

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

type RegSetValueExWFn = unsafe extern "system" fn(
    hkey: HKEY,
    value_name: PCWSTR,
    reserved: u32,
    value_type: u32,
    data: *const u8,
    cb_data: u32,
) -> u32;

type ShGetKnownFolderPathFn = unsafe extern "system" fn(
    rfid: *const GUID,
    flags: u32,
    token: HANDLE,
    out_path: *mut PWSTR,
) -> HRESULT;

static SHIELD_ACTIVE: AtomicBool = AtomicBool::new(false);
static ORIG_REG_CREATE_KEY_EX_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_CREATE_KEY_TRANSACTED_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_REG_SET_VALUE_EX_W: AtomicUsize = AtomicUsize::new(0);
static ORIG_SH_GET_KNOWN_FOLDER_PATH: AtomicUsize = AtomicUsize::new(0);
static KNOWN_FOLDERS_ROOT: Mutex<Option<PathBuf>> = Mutex::new(None);
static BLOCKED_REG_HANDLES: Mutex<Option<FxHashSet<usize>>> = Mutex::new(None);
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

pub fn should_block_hkcu_registry(hkey_raw: usize, subkey: &str) -> bool {
    let is_hkcu = hkey_raw == HKEY_CURRENT_USER_RAW || hkey_raw == (HKEY_CURRENT_USER.0 as usize);
    let is_tracked_blocked = BLOCKED_REG_HANDLES
        .lock()
        .as_ref()
        .map(|set| set.contains(&hkey_raw))
        .unwrap_or(false);
    if is_tracked_blocked {
        return true;
    }
    is_hkcu && is_blocked_registry_subkey(subkey)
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
            if should_block_hkcu_registry(hkey.0 as usize, &subkey_str) {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegCreateKeyExW", "blocked", subkey_str);
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_CREATE_KEY_EX_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegCreateKeyExWFn = unsafe { std::mem::transmute(orig) };
            unsafe {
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
            }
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
            if should_block_hkcu_registry(hkey.0 as usize, &subkey_str) {
                if !result.is_null() {
                    unsafe { *result = HKEY::default() };
                }
                record_event("RegCreateKeyTransactedW", "blocked", subkey_str);
                return ERROR_ACCESS_DENIED.0;
            }
            let orig = ORIG_REG_CREATE_KEY_TRANSACTED_W.load(Ordering::Acquire);
            if orig == 0 {
                return ERROR_ACCESS_DENIED.0;
            }
            let f: RegCreateKeyTransactedWFn = unsafe { std::mem::transmute(orig) };
            unsafe {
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
            }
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
            let val_str = unsafe { read_wide_str(value_name) };
            if should_block_hkcu_registry(hkey.0 as usize, &val_str) {
                record_event("RegSetValueExW", "blocked", val_str);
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
        *BLOCKED_REG_HANDLES.lock() = Some(FxHashSet::default());

        let mut hooks = IatHookTable::new();

        let cred_dlls = [
            "advapi32.dll",
            "api-ms-win-security-credentials-l1-1-0.dll",
        ];
        let reg_dlls = [
            "advapi32.dll",
            "api-ms-win-core-registry-l1-1-0.dll",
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
        for slot in unsafe { find_iat_slots_any_dll(module_base, &reg_dlls, "RegCreateKeyExW") } {
            let h = unsafe {
                IatHook::install_slot_with_publisher(
                    slot,
                    hook_reg_create_key_ex_w as *const () as usize,
                    |orig| ORIG_REG_CREATE_KEY_EX_W.store(orig, Ordering::Release),
                )?
            };
            unsafe { hooks.push_hook(h) };
        }
        for slot in
            unsafe { find_iat_slots_any_dll(module_base, &reg_dlls, "RegCreateKeyTransactedW") }
        {
            let h = unsafe {
                IatHook::install_slot_with_publisher(
                    slot,
                    hook_reg_create_key_transacted_w as *const () as usize,
                    |orig| ORIG_REG_CREATE_KEY_TRANSACTED_W.store(orig, Ordering::Release),
                )?
            };
            unsafe { hooks.push_hook(h) };
        }
        for slot in unsafe { find_iat_slots_any_dll(module_base, &reg_dlls, "RegSetValueExW") } {
            let h = unsafe {
                IatHook::install_slot_with_publisher(
                    slot,
                    hook_reg_set_value_ex_w as *const () as usize,
                    |orig| ORIG_REG_SET_VALUE_EX_W.store(orig, Ordering::Release),
                )?
            };
            unsafe { hooks.push_hook(h) };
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
    }
}

unsafe fn read_wide_str(ptr: PCWSTR) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while len < 512 {
        if unsafe { *ptr.0.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(ptr.0, len) };
    String::from_utf16_lossy(slice)
}
