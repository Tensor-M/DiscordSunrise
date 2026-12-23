//! The hooks on READY and READY_SUPPLEMENTAL only read. Discord gets exactly what it would get
//! without them.

use parking_lot::Mutex;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use sunrise_abi::{DispatchPhase, GatewayEvent, GatewayInterceptOutcome};
use sunrise_hooks::gateway_login::{
    install_ready_orig_ptr, install_ready_supplemental_orig_ptr, sunrise_ready_detour,
    sunrise_ready_supplemental_detour,
};
use sunrise_hooks::{
    GatewayInterceptor, GwLookup, dispatch_single_with_fns, set_gateway_interceptor,
};

static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
static PASSES_ON: AtomicBool = AtomicBool::new(false);

struct Recorder {
    panics: bool,
}

impl GatewayInterceptor for Recorder {
    fn intercept(&self, event: &GatewayEvent) -> GatewayInterceptOutcome {
        SEEN.lock().push(format!("event {}", event.name));
        GatewayInterceptOutcome::Drop
    }

    fn read_login(&self, name: &str, json: &str) {
        SEEN.lock().push(format!("read {name} {json}"));
        assert!(!self.panics, "a mistake in Sunrise");
    }
}

unsafe extern "C" fn discords_dispatch(
    out: *mut u8,
    _state: *mut u8,
    _lookup: *const GwLookup,
    json: *const u8,
    len: usize,
) -> *mut u8 {
    let json = unsafe { std::slice::from_raw_parts(json, len) };
    SEEN.lock().push(format!("dispatch {}", String::from_utf8_lossy(json)));
    out
}

fn dispatch(name: &str, json: *const u8, len: usize) {
    let lookup = GwLookup {
        name_ptr: name.as_ptr(),
        name_len: name.len(),
        fn_ptr: 0x1000,
        domain_id: 0,
        _pad: [0; 7],
    };
    let mut out = [0u8; 64];
    let mut phase = DispatchPhase::BeforeOrig;
    let none = std::ptr::null_mut();
    unsafe {
        let out = out.as_mut_ptr();
        dispatch_single_with_fns(discords_dispatch, None, out, none, &lookup, json, len, &mut phase);
    }
    assert_eq!(phase, DispatchPhase::AfterOrig);
}

/// Discord's function for READY. It gives the text to the other function in some cases.
unsafe extern "C" fn discords_ready(
    out: *mut c_void,
    state: *mut c_void,
    json: *const u8,
    len: usize,
    parsed: *mut c_void,
) -> *mut c_void {
    let args = [out as usize, state as usize, len, parsed as usize];
    SEEN.lock().push(format!("ready {args:?}"));
    if PASSES_ON.load(Ordering::Relaxed) {
        dispatch("READY", json, len);
    }
    0x99 as *mut c_void
}

fn seen() -> Vec<String> {
    std::mem::take(&mut SEEN.lock())
}

#[test]
fn login_events_are_read_once_and_discord_always_gets_them() {
    let json = r#"{"user":{}}"#;
    let (ptr, len) = (json.as_ptr(), json.len());
    let place = |at: usize| at as *mut c_void;
    install_ready_orig_ptr(discords_ready as *const () as usize);
    install_ready_supplemental_orig_ptr(discords_ready as *const () as usize);
    set_gateway_interceptor(Some(Arc::new(Recorder { panics: false })));
    let ready = || unsafe { sunrise_ready_detour(place(1), place(2), ptr, len, place(3)) as usize };

    let called = "ready [1, 2, 11, 3]";
    assert_eq!(ready(), 0x99);
    assert_eq!(seen(), [r#"read READY {"user":{}}"#, called]);
    let result =
        unsafe { sunrise_ready_supplemental_detour(place(1), place(2), ptr, len, place(3)) };
    assert_eq!(result as usize, 0x99);
    assert_eq!(seen(), [r#"read READY_SUPPLEMENTAL {"user":{}}"#, called]);

    PASSES_ON.store(true, Ordering::Relaxed);
    ready();
    assert_eq!(seen(), [r#"read READY {"user":{}}"#, called, r#"dispatch {"user":{}}"#]);
    PASSES_ON.store(false, Ordering::Relaxed);

    // Without the hook above, READY may come this way. It is still no event for plugins.
    dispatch("READY", ptr, len);
    assert_eq!(seen(), [r#"read READY {"user":{}}"#, r#"dispatch {"user":{}}"#]);

    let not_text = [0xffu8, 0xfe];
    unsafe { sunrise_ready_detour(place(1), place(2), not_text.as_ptr(), 2, place(3)) };
    unsafe { sunrise_ready_detour(place(1), place(2), std::ptr::null(), 0, place(3)) };
    assert_eq!(seen(), ["ready [1, 2, 2, 3]", "ready [1, 2, 0, 3]"]);

    set_gateway_interceptor(Some(Arc::new(Recorder { panics: true })));
    assert_eq!(ready(), 0x99);
    assert_eq!(seen(), [r#"read READY {"user":{}}"#, called]);
    set_gateway_interceptor(None);
    assert_eq!(ready(), 0x99);
    assert_eq!(seen(), [called]);
}
