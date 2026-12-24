use memchr::memmem;
use rustc_hash::FxHashSet;
use std::cell::Cell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicPtr, Ordering};
use sunrise_abi::{
    LocatorTable, RVA_GATEWAY_DISPATCH_SINGLE, RVA_GATEWAY_READY, RVA_GATEWAY_READY_SUPPLEMENTAL,
};

use crate::chat_commands::{call_target, decode, single};
use crate::gateway::gateway_interceptor;
use crate::pe::PeImage;
use crate::solver::{TextXrefIndex, rdata_lea_sites};

const READY: &str = "READY";
const READY_SUPPLEMENTAL: &str = "READY_SUPPLEMENTAL";
const READY_TEXT: &[u8] = b"READY's apply panicked in a guard";
const MAX_JSON_LEN: usize = 256 * 1024 * 1024;

pub(crate) fn add_login_locators(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    table: &mut LocatorTable,
) {
    let Some(dispatch) = table.rva(RVA_GATEWAY_DISPATCH_SINGLE) else {
        return;
    };
    for (key, text) in [
        (RVA_GATEWAY_READY, READY_TEXT),
        (RVA_GATEWAY_READY_SUPPLEMENTAL, READY_SUPPLEMENTAL.as_bytes()),
    ] {
        if let Some(rva) = function_with_text_that_calls(pe, xref_index, text, dispatch as u32) {
            table.rvas.insert(key.to_owned(), rva.into());
        }
    }
}

fn function_with_text_that_calls(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    text: &[u8],
    callee: u32,
) -> Option<u32> {
    let rdata_rva = pe.rdata.virtual_address;
    let users: FxHashSet<u32> = memmem::find_iter(pe.rdata_bytes(), text)
        .flat_map(|at| rdata_lea_sites(xref_index, rdata_rva + at as u32))
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect();
    single(users.into_iter().filter(|&rva| {
        pe.find_function(rva)
            .is_some_and(|f| decode(pe, f).iter().filter_map(call_target).any(|to| to == callee))
    }))
}

pub type FnLogin = unsafe extern "C" fn(
    out: *mut c_void,
    state: *mut c_void,
    json: *const u8,
    json_len: usize,
    parsed: *mut c_void,
) -> *mut c_void;

static ORIG_READY: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_READY_SUPPLEMENTAL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

thread_local! {
    static WAS_READ: Cell<bool> = const { Cell::new(false) };
}

pub fn ready_hook_target() -> usize {
    sunrise_ready_detour as *const () as usize
}

pub fn ready_supplemental_hook_target() -> usize {
    sunrise_ready_supplemental_detour as *const () as usize
}

pub fn install_ready_orig_ptr(orig: usize) {
    ORIG_READY.store(orig as *mut c_void, Ordering::Release);
}

pub fn install_ready_supplemental_orig_ptr(orig: usize) {
    ORIG_READY_SUPPLEMENTAL.store(orig as *mut c_void, Ordering::Release);
}

pub(crate) fn read_login_event(name: &str, json: &str) {
    if !WAS_READ.get() {
        if let Some(interceptor) = gateway_interceptor() {
            interceptor.read_login(name, json);
        }
    }
}

unsafe fn read_and_go_on(
    name: &str,
    orig: &AtomicPtr<c_void>,
    [out, state, json, parsed]: [*mut c_void; 4],
    json_len: usize,
) -> *mut c_void {
    let orig = orig.load(Ordering::Acquire);
    if orig.is_null() {
        return out;
    }
    if !json.is_null() && json_len <= MAX_JSON_LEN {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let bytes = unsafe { std::slice::from_raw_parts(json as *const u8, json_len) };
            if let Ok(text) = std::str::from_utf8(bytes) {
                read_login_event(name, text);
            }
        }));
    }
    let orig: FnLogin = unsafe { std::mem::transmute(orig) };
    let _was_read_guard = sunrise_abi::ThreadLocalFlagGuard::set(&WAS_READ, true);
    unsafe { orig(out, state, json as *const u8, json_len, parsed) }
}

pub unsafe extern "C" fn sunrise_ready_detour(
    out: *mut c_void,
    state: *mut c_void,
    json: *const u8,
    json_len: usize,
    parsed: *mut c_void,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_ready_detour",
        unsafe {
            read_and_go_on(
                READY,
                &ORIG_READY,
                [out, state, json as *mut c_void, parsed],
                json_len,
            )
        },
        fallback => {
            let orig = ORIG_READY.load(Ordering::Acquire);
            if orig.is_null() {
                out
            } else {
                let orig: FnLogin = unsafe { std::mem::transmute(orig) };
                unsafe { orig(out, state, json, json_len, parsed) }
            }
        }
    )
}

pub unsafe extern "C" fn sunrise_ready_supplemental_detour(
    out: *mut c_void,
    state: *mut c_void,
    json: *const u8,
    json_len: usize,
    parsed: *mut c_void,
) -> *mut c_void {
    sunrise_abi::ffi_guard!(
        "sunrise_ready_supplemental_detour",
        {
            let args = [out, state, json as *mut c_void, parsed];
            unsafe { read_and_go_on(READY_SUPPLEMENTAL, &ORIG_READY_SUPPLEMENTAL, args, json_len) }
        },
        fallback => {
            let orig = ORIG_READY_SUPPLEMENTAL.load(Ordering::Acquire);
            if orig.is_null() {
                out
            } else {
                let orig: FnLogin = unsafe { std::mem::transmute(orig) };
                unsafe { orig(out, state, json, json_len, parsed) }
            }
        }
    )
}
