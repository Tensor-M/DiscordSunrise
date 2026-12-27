use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use parking_lot::RwLock;
use sunrise_abi::{
    BridgeError, DispatchPhase, GatewayEvent, GatewayEventRef, GatewayInterceptOutcome,
    SyntheticGatewayInjector, SyntheticReplayRequest,
};

use crate::allocator::global_allocator;
use crate::detour::{InlineDetour, StaticResetGuard, make_cfg_call_thunk};
use crate::error::HooksError;
use crate::gateway_login::read_login_event;
use sunrise_abi::is_login_event;

pub const GW_THUNK_CAPACITY: usize = 512;
pub const SKIPPED_DISPATCH_SRET: [u64; 4] = [(-2i64) as u64, 0, 8, 0];
const SYNTHETIC_QUEUE_CAP: usize = 256;
const MAX_SYNTHETIC_PER_CYCLE: usize = 16;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GwLookup {
    pub name_ptr: *const u8,
    pub name_len: usize,
    pub fn_ptr: usize,
    pub domain_id: u8,
    pub _pad: [u8; 7],
}

impl Default for GwLookup {
    fn default() -> Self {
        Self {
            name_ptr: std::ptr::null(),
            name_len: 0,
            fn_ptr: 0,
            domain_id: 60,
            _pad: [0; 7],
        }
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct GwPayloadEnvelope {
    pub header: [u8; 16],
    pub json_ptr: *const u8,
    pub json_len: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HashbrownRawTable40 {
    pub bucket_mask: usize,
    pub ctrl: *mut u8,
    pub growth_left: usize,
    pub items: usize,
    pub hasher_state: usize,
}

pub type GwLookupFn =
    unsafe extern "C" fn(out_sret: *mut GwLookup, name_ptr: *const u8, name_len: usize) -> *mut GwLookup;

pub type GwDispatchSingleFn = unsafe extern "C" fn(
    out_sret: *mut u8,
    state: *mut u8,
    lookup: *const GwLookup,
    json_ptr: *const u8,
    json_len: usize,
) -> *mut u8;

pub type GwHandler = unsafe extern "C" fn(
    out_ret: *mut u8,
    state: *mut u8,
    payload: *const u8,
    events_vec: *mut u8,
) -> *mut u8;

pub type GwRegistryBuilderFn = unsafe extern "C" fn(slot_ptr_ptr: *mut *mut *mut HashbrownRawTable40);

pub trait GatewayInterceptor: Send + Sync {
    fn intercept(&self, event: &GatewayEvent) -> GatewayInterceptOutcome;

    fn intercept_ref(&self, event: GatewayEventRef<'_>) -> GatewayInterceptOutcome {
        self.intercept(&event.to_owned())
    }

    fn read_login(&self, _name: &str, _json: &str) {}
}

static GW_INTERCEPTOR: RwLock<Option<Arc<dyn GatewayInterceptor>>> = RwLock::new(None);
static ORIG_DISPATCH_SINGLE: AtomicUsize = AtomicUsize::new(0);
static RESOLVED_GW_LOOKUP: AtomicUsize = AtomicUsize::new(0);
static ORIG_REGISTRY_BUILDER: AtomicUsize = AtomicUsize::new(0);
static GW_ACTIVE_SLOTS: AtomicUsize = AtomicUsize::new(0);

static GW_ORIG: [AtomicUsize; GW_THUNK_CAPACITY] =
    [const { AtomicUsize::new(0) }; GW_THUNK_CAPACITY];
static GW_DOMAIN_IDS: [AtomicU8; GW_THUNK_CAPACITY] =
    [const { AtomicU8::new(0) }; GW_THUNK_CAPACITY];
static GW_SLOT_NAMES: RwLock<Vec<String>> = RwLock::new(Vec::new());

static SYNTHETIC_CHANNEL: RwLock<Option<(Sender<SyntheticReplayRequest>, Receiver<SyntheticReplayRequest>)>> =
    RwLock::new(None);

fn ensure_synthetic_channel() -> Sender<SyntheticReplayRequest> {
    let mut guard = SYNTHETIC_CHANNEL.write();
    if let Some((tx, _)) = guard.as_ref() {
        return tx.clone();
    }
    let (tx, rx) = bounded(SYNTHETIC_QUEUE_CAP);
    *guard = Some((tx.clone(), rx));
    tx
}

fn try_recv_synthetic() -> Option<SyntheticReplayRequest> {
    let guard = SYNTHETIC_CHANNEL.read();
    let (_, rx) = guard.as_ref()?;
    rx.try_recv().ok()
}

pub(crate) fn gateway_interceptor() -> Option<Arc<dyn GatewayInterceptor>> {
    GW_INTERCEPTOR.read().clone()
}

pub fn set_gateway_interceptor(interceptor: Option<Arc<dyn GatewayInterceptor>>) {
    *GW_INTERCEPTOR.write() = interceptor;
}

#[derive(Debug, Clone)]
pub struct SyntheticReplayQueue {
    tx: Sender<SyntheticReplayRequest>,
}

impl SyntheticReplayQueue {
    pub fn global() -> Self {
        Self {
            tx: ensure_synthetic_channel(),
        }
    }

    pub fn pending_count(&self) -> usize {
        self.tx.len()
    }
}

impl SyntheticGatewayInjector for SyntheticReplayQueue {
    fn enqueue_synthetic_dispatch(&self, request: SyntheticReplayRequest) -> Result<(), BridgeError> {
        if request.event_name.is_empty() || request.payload_json.is_empty() {
            return Err(BridgeError::InvalidArgument(
                "synthetic dispatch requires non-empty event_name and payload_json".to_owned(),
            ));
        }
        self.tx.try_send(request).map_err(|e| match e {
            TrySendError::Full(_) => BridgeError::QuotaExceeded("synthetic replay queue full".to_owned()),
            TrySendError::Disconnected(_) => BridgeError::Unavailable("synthetic replay queue closed".to_owned()),
        })
    }
}

pub struct GatewaySingleHook {
    detour: InlineDetour,
}

impl GatewaySingleHook {
    pub unsafe fn install(
        module_base: usize,
        dispatch_single_rva: u64,
        lookup_rva: u64,
    ) -> Result<Self, HooksError> {
        let mut orig_guard = StaticResetGuard::disarmed(&ORIG_DISPATCH_SINGLE);
        let mut lookup_guard = StaticResetGuard::disarmed(&RESOLVED_GW_LOOKUP);

        let dispatch_va = module_base.wrapping_add(dispatch_single_rva as usize);
        let lookup_va = make_cfg_call_thunk(module_base.wrapping_add(lookup_rva as usize))?;
        let detour = unsafe {
            InlineDetour::new(dispatch_va, gateway_dispatch_single_detour as *const () as usize)?
        };
        orig_guard.store(detour.trampoline_va());
        lookup_guard.store(lookup_va);
        let _ = ensure_synthetic_channel();
        detour.install()?;

        lookup_guard.disarm();
        orig_guard.disarm();
        Ok(Self { detour })
    }

    pub fn target_va(&self) -> usize {
        self.detour.target_va()
    }

    pub fn stolen_len(&self) -> usize {
        self.detour.stolen_len()
    }
}

impl Drop for GatewaySingleHook {
    fn drop(&mut self) {
        let _ = self.detour.remove();
        ORIG_DISPATCH_SINGLE.store(0, Ordering::Release);
    }
}

#[inline(never)]
fn set_phase(phase: &mut DispatchPhase, next: DispatchPhase) {
    unsafe {
        std::ptr::write_volatile(phase as *mut DispatchPhase, next);
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

#[inline(never)]
fn read_phase(phase: &DispatchPhase) -> DispatchPhase {
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
    unsafe { std::ptr::read_volatile(phase as *const DispatchPhase) }
}

unsafe extern "C" fn gateway_dispatch_single_detour(
    out_sret: *mut u8,
    state: *mut u8,
    lookup: *const GwLookup,
    json_ptr: *const u8,
    json_len: usize,
) -> *mut u8 {
    let mut phase = DispatchPhase::BeforeOrig;
    sunrise_abi::ffi_guard!(
        "gateway_dispatch_single_detour",
        unsafe {
            dispatch_single_inner(out_sret, state, lookup, json_ptr, json_len, &mut phase);
        },
        fallback => ()
    );

    if read_phase(&phase) == DispatchPhase::BeforeOrig {
        let orig_addr = ORIG_DISPATCH_SINGLE.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: GwDispatchSingleFn = unsafe { std::mem::transmute(orig_addr) };
            return unsafe { orig(out_sret, state, lookup, json_ptr, json_len) };
        }
    }
    out_sret
}

pub unsafe fn dispatch_single_with_fns(
    orig: GwDispatchSingleFn,
    lookup_fn: Option<GwLookupFn>,
    out_sret: *mut u8,
    state: *mut u8,
    lookup: *const GwLookup,
    json_ptr: *const u8,
    json_len: usize,
    phase: &mut DispatchPhase,
) {
    if !lookup.is_null() && !json_ptr.is_null() && json_len <= 32 * 1024 * 1024 {
        let lk = unsafe { *lookup };
        if lk.fn_ptr != 0 && !lk.name_ptr.is_null() && lk.name_len > 0 && lk.name_len <= 128 {
            let name_bytes = unsafe { std::slice::from_raw_parts(lk.name_ptr, lk.name_len) };
            let json_bytes = unsafe { std::slice::from_raw_parts(json_ptr, json_len) };
            if let (Ok(name), Ok(json)) = (
                std::str::from_utf8(name_bytes),
                std::str::from_utf8(json_bytes),
            ) {
                let interceptor = GW_INTERCEPTOR.read().clone();
                if is_login_event(name) {
                    read_login_event(name, json);
                } else if let Some(cb) = interceptor {
                    let event = GatewayEventRef {
                        name,
                        domain_id: lk.domain_id,
                        payload_json: json,
                        seq: None,
                        synthetic: false,
                    };
                    match cb.intercept_ref(event) {
                        GatewayInterceptOutcome::Pass => {}
                        GatewayInterceptOutcome::Drop => {
                            set_phase(phase, DispatchPhase::InOrig);
                            if !out_sret.is_null() {
                                unsafe {
                                    std::ptr::write_unaligned(
                                        out_sret as *mut [u64; 4],
                                        SKIPPED_DISPATCH_SRET,
                                    );
                                }
                            }
                            set_phase(phase, DispatchPhase::AfterOrig);
                            unsafe {
                                drain_synthetic_replays_with_fns(orig, lookup_fn, state);
                            }
                            return;
                        }
                        GatewayInterceptOutcome::MutateJson(mutated) => {
                            if let Some(alloc) = global_allocator() {
                                if let Ok(buf) = alloc.alloc_bytes(mutated.as_bytes()) {
                                    set_phase(phase, DispatchPhase::InOrig);
                                    unsafe {
                                        orig(out_sret, state, lookup, buf.as_ptr(), buf.len());
                                    }
                                    set_phase(phase, DispatchPhase::AfterOrig);
                                    drop(buf);
                                    unsafe {
                                        drain_synthetic_replays_with_fns(orig, lookup_fn, state);
                                    }
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    set_phase(phase, DispatchPhase::InOrig);
    unsafe {
        orig(out_sret, state, lookup, json_ptr, json_len);
    }
    set_phase(phase, DispatchPhase::AfterOrig);
    unsafe {
        drain_synthetic_replays_with_fns(orig, lookup_fn, state);
    }
}

unsafe fn dispatch_single_inner(
    out_sret: *mut u8,
    state: *mut u8,
    lookup: *const GwLookup,
    json_ptr: *const u8,
    json_len: usize,
    phase: &mut DispatchPhase,
) {
    let orig_addr = ORIG_DISPATCH_SINGLE.load(Ordering::Acquire);
    if orig_addr == 0 {
        return;
    }
    let orig: GwDispatchSingleFn = unsafe { std::mem::transmute(orig_addr) };
    let lookup_addr = RESOLVED_GW_LOOKUP.load(Ordering::Acquire);
    let lookup_fn = if lookup_addr != 0 {
        Some(unsafe { std::mem::transmute::<usize, GwLookupFn>(lookup_addr) })
    } else {
        None
    };
    unsafe {
        dispatch_single_with_fns(
            orig,
            lookup_fn,
            out_sret,
            state,
            lookup,
            json_ptr,
            json_len,
            phase,
        );
    }
}

unsafe fn drain_synthetic_replays_with_fns(
    dispatch_fn: GwDispatchSingleFn,
    lookup_fn: Option<GwLookupFn>,
    state: *mut u8,
) {
    if state.is_null() {
        return;
    }
    let Some(lookup_fn) = lookup_fn else {
        return;
    };

    for _ in 0..MAX_SYNTHETIC_PER_CYCLE {
        let Some(req) = try_recv_synthetic() else {
            break;
        };
        let mut lk = GwLookup::default();
        unsafe {
            lookup_fn(&mut lk, req.event_name.as_ptr(), req.event_name.len());
        }
        if lk.fn_ptr == 0 {
            continue;
        }
        let mut scratch_sret = [0u8; 128];
        if let Some(alloc) = global_allocator() {
            if let Ok(buf) = alloc.alloc_bytes(req.payload_json.as_bytes()) {
                unsafe {
                    dispatch_fn(
                        scratch_sret.as_mut_ptr(),
                        state,
                        &lk,
                        buf.as_ptr(),
                        buf.len(),
                    );
                }
                drop(buf);
            }
        } else {
            unsafe {
                dispatch_fn(
                    scratch_sret.as_mut_ptr(),
                    state,
                    &lk,
                    req.payload_json.as_ptr(),
                    req.payload_json.len(),
                );
            }
        }
    }
}

pub fn register_gw_thunk_slot(event_name: &str, domain_id: u8, orig_handler: GwHandler) -> Result<usize, HooksError> {
    let slot = GW_ACTIVE_SLOTS.fetch_add(1, Ordering::AcqRel);
    if slot >= GW_THUNK_CAPACITY {
        GW_ACTIVE_SLOTS.store(GW_THUNK_CAPACITY, Ordering::Release);
        return Err(HooksError::Gateway(
            "gateway thunk table capacity (512) exceeded".to_owned(),
        ));
    }
    GW_ORIG[slot].store(orig_handler as usize, Ordering::Release);
    GW_DOMAIN_IDS[slot].store(domain_id, Ordering::Release);
    let mut names = GW_SLOT_NAMES.write();
    if names.len() <= slot {
        names.resize(slot + 1, String::new());
    }
    names[slot] = event_name.to_owned();
    Ok(slot)
}

pub fn reset_gw_thunk_slots() {
    GW_ACTIVE_SLOTS.store(0, Ordering::Release);
    for slot in &GW_ORIG {
        slot.store(0, Ordering::Release);
    }
    for dom in &GW_DOMAIN_IDS {
        dom.store(0, Ordering::Release);
    }
    GW_SLOT_NAMES.write().clear();
}

pub fn validate_hashbrown_header(table: &HashbrownRawTable40, min_items: usize) -> bool {
    if table.ctrl.is_null() {
        return false;
    }
    let capacity = table.bucket_mask.wrapping_add(1);
    if !capacity.is_power_of_two() || capacity < 16 || capacity > 65_536 {
        return false;
    }
    if table.items < min_items || table.items > capacity {
        return false;
    }
    let mut occupied = 0usize;
    for i in 0..capacity {
        let ctrl_byte = unsafe { *table.ctrl.add(i) };
        if (ctrl_byte & 0x80) == 0 {
            occupied += 1;
        }
    }
    occupied == table.items
}

#[repr(C)]
struct HashbrownGwBucket32 {
    name_ptr: *const u8,
    name_len: usize,
    handler: usize,
    domain_id: u8,
    _pad: [u8; 7],
}

pub unsafe fn patch_gateway_hashbrown_table(table: &HashbrownRawTable40) -> Result<usize, HooksError> {
    if !validate_hashbrown_header(table, 1) {
        return Err(HooksError::Gateway(
            "hashbrown gateway table failed structural validation".to_owned(),
        ));
    }
    let capacity = table.bucket_mask + 1;
    let mut patched = 0usize;
    for i in 0..capacity {
        let ctrl_byte = unsafe { *table.ctrl.add(i) };
        if (ctrl_byte & 0x80) != 0 {
            continue;
        }
        let bucket_ptr = unsafe { (table.ctrl as *mut HashbrownGwBucket32).sub(i + 1) };
        let bucket = unsafe { &mut *bucket_ptr };
        if bucket.handler == 0 || bucket.name_ptr.is_null() || bucket.name_len == 0 || bucket.name_len > 128 {
            continue;
        }
        let name_slice = unsafe { std::slice::from_raw_parts(bucket.name_ptr, bucket.name_len) };
        let Ok(name) = std::str::from_utf8(name_slice) else {
            continue;
        };
        let orig_fn: GwHandler = unsafe { std::mem::transmute(bucket.handler) };
        let slot = register_gw_thunk_slot(name, bucket.domain_id, orig_fn)?;
        bucket.handler = GW_THUNKS[slot] as usize;
        patched += 1;
    }
    Ok(patched)
}

pub struct GatewayFallbackRegistryHook {
    detour: InlineDetour,
}

impl GatewayFallbackRegistryHook {
    pub unsafe fn install(module_base: usize, builder_rva: u64) -> Result<Self, HooksError> {
        let mut orig_guard = StaticResetGuard::disarmed(&ORIG_REGISTRY_BUILDER);

        let va = module_base.wrapping_add(builder_rva as usize);
        let detour = unsafe {
            InlineDetour::new(va, gateway_registry_builder_detour as *const () as usize)?
        };
        orig_guard.store(detour.trampoline_va());
        detour.install()?;

        orig_guard.disarm();
        Ok(Self { detour })
    }
}

impl Drop for GatewayFallbackRegistryHook {
    fn drop(&mut self) {
        let _ = self.detour.remove();
        ORIG_REGISTRY_BUILDER.store(0, Ordering::Release);
    }
}

unsafe extern "C" fn gateway_registry_builder_detour(
    slot_ptr_ptr: *mut *mut *mut HashbrownRawTable40,
) {
    sunrise_abi::ffi_guard!(
        "gateway_registry_builder_detour",
        {
            let orig_addr = ORIG_REGISTRY_BUILDER.load(Ordering::Acquire);
            if orig_addr == 0 {
                return;
            }
            let table_ptr = if !slot_ptr_ptr.is_null() {
                let inner = unsafe { *slot_ptr_ptr };
                if !inner.is_null() {
                    unsafe { *inner }
                } else {
                    std::ptr::null_mut()
                }
            } else {
                std::ptr::null_mut()
            };

            let orig: GwRegistryBuilderFn = unsafe { std::mem::transmute(orig_addr) };
            unsafe { orig(slot_ptr_ptr) };

            if !table_ptr.is_null() {
                unsafe {
                    let _ = patch_gateway_hashbrown_table(&*table_ptr);
                }
            }
        },
        fallback => ()
    )
}

pub unsafe fn dispatch_thunk_slot(
    slot: usize,
    out_ret: *mut u8,
    state: *mut u8,
    payload: *const u8,
    events_vec: *mut u8,
    phase: &mut DispatchPhase,
) {
    let orig_addr = GW_ORIG[slot].load(Ordering::Acquire);
    if orig_addr == 0 {
        return;
    }
    let orig: GwHandler = unsafe { std::mem::transmute(orig_addr) };

    if !payload.is_null() {
        let env = unsafe { &*(payload as *const GwPayloadEnvelope) };
        if !env.json_ptr.is_null() && env.json_len <= 32 * 1024 * 1024 {
            let json_bytes = unsafe { std::slice::from_raw_parts(env.json_ptr, env.json_len) };
            if let Ok(json) = std::str::from_utf8(json_bytes) {
                let interceptor = GW_INTERCEPTOR.read().clone();
                if let Some(cb) = interceptor {
                    let event_name = GW_SLOT_NAMES
                        .read()
                        .get(slot)
                        .cloned()
                        .unwrap_or_default();
                    if is_login_event(&event_name) {
                        read_login_event(&event_name, json);
                        set_phase(phase, DispatchPhase::InOrig);
                        unsafe { orig(out_ret, state, payload, events_vec) };
                        set_phase(phase, DispatchPhase::AfterOrig);
                        return;
                    }
                    let event = GatewayEventRef {
                        name: &event_name,
                        domain_id: GW_DOMAIN_IDS[slot].load(Ordering::Acquire),
                        payload_json: json,
                        seq: None,
                        synthetic: false,
                    };
                    match cb.intercept_ref(event) {
                        GatewayInterceptOutcome::Pass => {}
                        GatewayInterceptOutcome::Drop => {
                            set_phase(phase, DispatchPhase::InOrig);
                            if !out_ret.is_null() {
                                unsafe {
                                    std::ptr::write_bytes(out_ret, 0, 96);
                                }
                            }
                            set_phase(phase, DispatchPhase::AfterOrig);
                            return;
                        }
                        GatewayInterceptOutcome::MutateJson(mutated) => {
                            if let Some(alloc) = global_allocator() {
                                if let Ok(buf) = alloc.alloc_bytes(mutated.as_bytes()) {
                                    let patched = GwPayloadEnvelope {
                                        header: env.header,
                                        json_ptr: buf.as_ptr(),
                                        json_len: buf.len(),
                                    };
                                    set_phase(phase, DispatchPhase::InOrig);
                                    unsafe {
                                        orig(
                                            out_ret,
                                            state,
                                            (&patched as *const GwPayloadEnvelope) as *const u8,
                                            events_vec,
                                        );
                                    }
                                    set_phase(phase, DispatchPhase::AfterOrig);
                                    drop(buf);
                                    return;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    set_phase(phase, DispatchPhase::InOrig);
    unsafe {
        orig(out_ret, state, payload, events_vec);
    }
    set_phase(phase, DispatchPhase::AfterOrig);
}

unsafe extern "C" fn gw_thunk<const SLOT: usize>(
    out_ret: *mut u8,
    state: *mut u8,
    payload: *const u8,
    events_vec: *mut u8,
) -> *mut u8 {
    let mut phase = DispatchPhase::BeforeOrig;
    sunrise_abi::ffi_guard!(
        "gw_thunk",
        unsafe {
            dispatch_thunk_slot(SLOT, out_ret, state, payload, events_vec, &mut phase);
        },
        fallback => ()
    );
    if read_phase(&phase) == DispatchPhase::BeforeOrig {
        let orig_addr = GW_ORIG[SLOT].load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: GwHandler = unsafe { std::mem::transmute(orig_addr) };
            return unsafe { orig(out_ret, state, payload, events_vec) };
        }
    }
    out_ret
}

macro_rules! define_gw_thunks {
    ($($idx:literal),* $(,)?) => {
        #[used]
        pub static GW_THUNKS: [GwHandler; GW_THUNK_CAPACITY] = [
            $(gw_thunk::<$idx>),*
        ];
    };
}

macro_rules! emit_gw_thunks_512 {
    () => {
        define_gw_thunks!(
            0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
            16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
            32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
            48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63,
            64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79,
            80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95,
            96, 97, 98, 99, 100, 101, 102, 103, 104, 105, 106, 107, 108, 109, 110, 111,
            112, 113, 114, 115, 116, 117, 118, 119, 120, 121, 122, 123, 124, 125, 126, 127,
            128, 129, 130, 131, 132, 133, 134, 135, 136, 137, 138, 139, 140, 141, 142, 143,
            144, 145, 146, 147, 148, 149, 150, 151, 152, 153, 154, 155, 156, 157, 158, 159,
            160, 161, 162, 163, 164, 165, 166, 167, 168, 169, 170, 171, 172, 173, 174, 175,
            176, 177, 178, 179, 180, 181, 182, 183, 184, 185, 186, 187, 188, 189, 190, 191,
            192, 193, 194, 195, 196, 197, 198, 199, 200, 201, 202, 203, 204, 205, 206, 207,
            208, 209, 210, 211, 212, 213, 214, 215, 216, 217, 218, 219, 220, 221, 222, 223,
            224, 225, 226, 227, 228, 229, 230, 231, 232, 233, 234, 235, 236, 237, 238, 239,
            240, 241, 242, 243, 244, 245, 246, 247, 248, 249, 250, 251, 252, 253, 254, 255,
            256, 257, 258, 259, 260, 261, 262, 263, 264, 265, 266, 267, 268, 269, 270, 271,
            272, 273, 274, 275, 276, 277, 278, 279, 280, 281, 282, 283, 284, 285, 286, 287,
            288, 289, 290, 291, 292, 293, 294, 295, 296, 297, 298, 299, 300, 301, 302, 303,
            304, 305, 306, 307, 308, 309, 310, 311, 312, 313, 314, 315, 316, 317, 318, 319,
            320, 321, 322, 323, 324, 325, 326, 327, 328, 329, 330, 331, 332, 333, 334, 335,
            336, 337, 338, 339, 340, 341, 342, 343, 344, 345, 346, 347, 348, 349, 350, 351,
            352, 353, 354, 355, 356, 357, 358, 359, 360, 361, 362, 363, 364, 365, 366, 367,
            368, 369, 370, 371, 372, 373, 374, 375, 376, 377, 378, 379, 380, 381, 382, 383,
            384, 385, 386, 387, 388, 389, 390, 391, 392, 393, 394, 395, 396, 397, 398, 399,
            400, 401, 402, 403, 404, 405, 406, 407, 408, 409, 410, 411, 412, 413, 414, 415,
            416, 417, 418, 419, 420, 421, 422, 423, 424, 425, 426, 427, 428, 429, 430, 431,
            432, 433, 434, 435, 436, 437, 438, 439, 440, 441, 442, 443, 444, 445, 446, 447,
            448, 449, 450, 451, 452, 453, 454, 455, 456, 457, 458, 459, 460, 461, 462, 463,
            464, 465, 466, 467, 468, 469, 470, 471, 472, 473, 474, 475, 476, 477, 478, 479,
            480, 481, 482, 483, 484, 485, 486, 487, 488, 489, 490, 491, 492, 493, 494, 495,
            496, 497, 498, 499, 500, 501, 502, 503, 504, 505, 506, 507, 508, 509, 510, 511,
        );
    };
}

emit_gw_thunks_512!();

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gateway_single_hook_install_resets_statics_on_failure() {
        let _detour_lock = crate::detour::DETOUR_INSTALL_TEST_LOCK.lock();
        let page = crate::detour::TestTargetPage::new_nops();
        let _fail = crate::detour::DetourInstallFailureGuard::fail_after(0);

        let res = unsafe {
            GatewaySingleHook::install(0, page.va(0) as u64, page.va(128) as u64)
        };
        assert!(res.is_err());
        assert_eq!(ORIG_DISPATCH_SINGLE.load(Ordering::Acquire), 0);
        assert_eq!(RESOLVED_GW_LOOKUP.load(Ordering::Acquire), 0);
    }

    #[test]
    fn gateway_fallback_registry_hook_install_resets_static_on_failure() {
        let _detour_lock = crate::detour::DETOUR_INSTALL_TEST_LOCK.lock();
        let page = crate::detour::TestTargetPage::new_nops();
        let _fail = crate::detour::DetourInstallFailureGuard::fail_after(0);

        let res = unsafe { GatewayFallbackRegistryHook::install(0, page.va(0) as u64) };
        assert!(res.is_err());
        assert_eq!(ORIG_REGISTRY_BUILDER.load(Ordering::Acquire), 0);
    }
}
