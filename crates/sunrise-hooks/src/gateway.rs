use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use crossbeam_channel::{Receiver, Sender, TrySendError, bounded};
use parking_lot::RwLock;
use sunrise_abi::{
    BridgeError, DispatchPhase, GatewayEvent, GatewayInterceptOutcome, SyntheticGatewayInjector,
    SyntheticReplayRequest,
};

use crate::allocator::global_allocator;
use crate::detour::{InlineDetour, make_cfg_call_thunk};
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

pub type GwDispatchSretDropFn = unsafe extern "C" fn(sret: *mut u8);

pub trait GatewayInterceptor: Send + Sync {
    fn intercept(&self, event: &GatewayEvent) -> GatewayInterceptOutcome;

    fn read_login(&self, _name: &str, _json: &str) {}
}

static GW_INTERCEPTOR: RwLock<Option<Arc<dyn GatewayInterceptor>>> = RwLock::new(None);
static ORIG_DISPATCH_SINGLE: AtomicUsize = AtomicUsize::new(0);
static RESOLVED_GW_LOOKUP: AtomicUsize = AtomicUsize::new(0);
static RESOLVED_GW_SRET_DROP: AtomicUsize = AtomicUsize::new(0);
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

fn pending_synthetic_count() -> usize {
    let guard = SYNTHETIC_CHANNEL.read();
    guard.as_ref().map_or(0, |(_, rx)| rx.len())
}

pub fn set_gateway_sret_drop_fn(drop_fn: Option<GwDispatchSretDropFn>) {
    let addr = drop_fn.map_or(0, |f| f as usize);
    RESOLVED_GW_SRET_DROP.store(addr, Ordering::Release);
}

fn resolved_gateway_sret_drop_fn() -> Option<GwDispatchSretDropFn> {
    let addr = RESOLVED_GW_SRET_DROP.load(Ordering::Acquire);
    if addr != 0 {
        Some(unsafe { std::mem::transmute::<usize, GwDispatchSretDropFn>(addr) })
    } else {
        None
    }
}

pub fn sret_needs_drop(sret: &[u8; 128]) -> bool {
    let header = unsafe { std::ptr::read_unaligned(sret.as_ptr() as *const [u64; 4]) };
    if header == SKIPPED_DISPATCH_SRET {
        return false;
    }
    if header[0] == SKIPPED_DISPATCH_SRET[0] && header[1] == 0 && header[3] == 0 {
        return false;
    }
    if sret.iter().all(|&b| b == 0) {
        return false;
    }
    if header == [0, 0, 8, 0] && sret[32..].iter().all(|&b| b == 0) {
        return false;
    }
    true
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
        let dispatch_va = module_base.wrapping_add(dispatch_single_rva as usize);
        let lookup_va = make_cfg_call_thunk(module_base.wrapping_add(lookup_rva as usize))?;
        let detour = unsafe {
            InlineDetour::new(dispatch_va, gateway_dispatch_single_detour as *const () as usize)?
        };
        ORIG_DISPATCH_SINGLE.store(detour.trampoline_va(), Ordering::Release);
        RESOLVED_GW_LOOKUP.store(lookup_va, Ordering::Release);
        let _ = ensure_synthetic_channel();
        detour.install()?;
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
                    let event = GatewayEvent {
                        name: name.to_owned(),
                        domain_id: lk.domain_id,
                        payload_json: json.to_owned(),
                        seq: None,
                        synthetic: false,
                    };
                    match cb.intercept(&event) {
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
                                drain_synthetic_replays_with_fns(
                                    orig,
                                    lookup_fn,
                                    resolved_gateway_sret_drop_fn(),
                                    state,
                                );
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
                                        drain_synthetic_replays_with_fns(
                                            orig,
                                            lookup_fn,
                                            resolved_gateway_sret_drop_fn(),
                                            state,
                                        );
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
        drain_synthetic_replays_with_fns(
            orig,
            lookup_fn,
            resolved_gateway_sret_drop_fn(),
            state,
        );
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

pub unsafe fn drain_synthetic_replays_with_fns(
    dispatch_fn: GwDispatchSingleFn,
    lookup_fn: Option<GwLookupFn>,
    sret_drop_fn: Option<GwDispatchSretDropFn>,
    state: *mut u8,
) {
    if state.is_null() {
        return;
    }
    let Some(lookup_fn) = lookup_fn else {
        return;
    };
    let Some(alloc) = global_allocator() else {
        let pending = pending_synthetic_count();
        if pending > 0 {
            tracing::warn!(
                pending,
                "deferring synthetic gateway replay: Discord tracking allocator is unavailable"
            );
        }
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
        let buf = match alloc.alloc_bytes(req.payload_json.as_bytes()) {
            Ok(buf) => buf,
            Err(err) => {
                tracing::warn!(
                    event = %req.event_name,
                    %err,
                    "skipping synthetic gateway replay: Discord tracking allocation failed"
                );
                continue;
            }
        };
        let mut scratch_sret = [0u8; 128];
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
        if sret_needs_drop(&scratch_sret) {
            if let Some(drop_fn) = sret_drop_fn {
                unsafe {
                    drop_fn(scratch_sret.as_mut_ptr());
                }
            } else {
                let header =
                    unsafe { std::ptr::read_unaligned(scratch_sret.as_ptr() as *const [u64; 4]) };
                tracing::warn!(
                    event = %req.event_name,
                    discriminant = header[0],
                    "synthetic gateway replay returned owning sret without a resolved drop helper"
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

pub fn active_gw_thunk_slots() -> usize {
    GW_ACTIVE_SLOTS.load(Ordering::Acquire).min(GW_THUNK_CAPACITY)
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

fn is_gw_thunk(addr: usize) -> bool {
    GW_THUNKS.iter().any(|&thunk| thunk as usize == addr)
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
    handler: AtomicUsize,
    domain_id: u8,
    _pad: [u8; 7],
}

const _: () = assert!(std::mem::size_of::<HashbrownGwBucket32>() == 32);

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
        let bucket_ptr = unsafe { (table.ctrl as *const HashbrownGwBucket32).sub(i + 1) };
        let bucket = unsafe { &*bucket_ptr };
        let current_handler = bucket.handler.load(Ordering::Acquire);
        if current_handler == 0
            || is_gw_thunk(current_handler)
            || bucket.name_ptr.is_null()
            || bucket.name_len == 0
            || bucket.name_len > 128
        {
            continue;
        }
        let name_slice = unsafe { std::slice::from_raw_parts(bucket.name_ptr, bucket.name_len) };
        let Ok(name) = std::str::from_utf8(name_slice) else {
            continue;
        };
        let orig_fn: GwHandler = unsafe { std::mem::transmute(current_handler) };
        let slot = register_gw_thunk_slot(name, bucket.domain_id, orig_fn)?;
        bucket
            .handler
            .store(GW_THUNKS[slot] as usize, Ordering::Release);
        patched += 1;
    }
    Ok(patched)
}

pub struct GatewayFallbackRegistryHook {
    detour: InlineDetour,
}

impl GatewayFallbackRegistryHook {
    pub unsafe fn install(module_base: usize, builder_rva: u64) -> Result<Self, HooksError> {
        let va = module_base.wrapping_add(builder_rva as usize);
        let detour = unsafe {
            InlineDetour::new(va, gateway_registry_builder_detour as *const () as usize)?
        };
        ORIG_REGISTRY_BUILDER.store(detour.trampoline_va(), Ordering::Release);
        detour.install()?;
        Ok(Self { detour })
    }
}

impl Drop for GatewayFallbackRegistryHook {
    fn drop(&mut self) {
        let _ = self.detour.remove();
        ORIG_REGISTRY_BUILDER.store(0, Ordering::Release);
    }
}

pub unsafe fn registry_builder_with_fn(
    orig: GwRegistryBuilderFn,
    slot_ptr_ptr: *mut *mut *mut HashbrownRawTable40,
) {
    unsafe { orig(slot_ptr_ptr) };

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

    if !table_ptr.is_null() {
        unsafe {
            let _ = patch_gateway_hashbrown_table(&*table_ptr);
        }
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
            let orig: GwRegistryBuilderFn = unsafe { std::mem::transmute(orig_addr) };
            unsafe { registry_builder_with_fn(orig, slot_ptr_ptr) };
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
                    let event = GatewayEvent {
                        name: event_name,
                        domain_id: GW_DOMAIN_IDS[slot].load(Ordering::Acquire),
                        payload_json: json.to_owned(),
                        seq: None,
                        synthetic: false,
                    };
                    match cb.intercept(&event) {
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
    use crate::allocator::{
        TrackingAllocatorBridge, clear_global_allocator, register_global_allocator,
    };
    use parking_lot::Mutex;
    use std::sync::atomic::AtomicU64;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    struct TestHashbrownTable {
        _buf: Vec<u8>,
        _name: Vec<u8>,
        table: HashbrownRawTable40,
        ctrl_ptr: *mut u8,
    }

    impl TestHashbrownTable {
        fn new(name: &[u8], handler: usize, domain_id: u8) -> Self {
            let mut buf = vec![0x80u8; 16 * 32 + 32];
            let name_vec = name.to_vec();
            let ctrl_ptr = unsafe { buf.as_mut_ptr().add(16 * 32) };
            unsafe {
                *ctrl_ptr.add(0) = 0x12;
                let bucket_ptr = (ctrl_ptr as *mut usize).sub(4);
                *bucket_ptr.add(0) = name_vec.as_ptr() as usize;
                *bucket_ptr.add(1) = name_vec.len();
                *bucket_ptr.add(2) = handler;
                *bucket_ptr.add(3) = domain_id as usize;
            }
            let table = HashbrownRawTable40 {
                bucket_mask: 15,
                ctrl: ctrl_ptr,
                growth_left: 10,
                items: 1,
                hasher_state: 0,
            };
            Self {
                _buf: buf,
                _name: name_vec,
                table,
                ctrl_ptr,
            }
        }

        fn handler(&self) -> usize {
            unsafe { *((self.ctrl_ptr as *const usize).sub(4).add(2)) }
        }
    }

    fn drain_all_synthetic() {
        while try_recv_synthetic().is_some() {}
    }

    #[test]
    fn gateway_registry_builder_detour_patches_newly_initialized_null_slot() {
        let _guard = TEST_LOCK.lock();
        reset_gw_thunk_slots();
        set_gateway_interceptor(None);

        static INIT_TABLE_PTR: AtomicUsize = AtomicUsize::new(0);
        static HANDLER_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn mock_handler(
            out_ret: *mut u8,
            _state: *mut u8,
            _payload: *const u8,
            _events_vec: *mut u8,
        ) -> *mut u8 {
            HANDLER_CALLS.fetch_add(1, Ordering::AcqRel);
            out_ret
        }

        unsafe extern "C" fn orig_init_null_slot(
            slot_ptr_ptr: *mut *mut *mut HashbrownRawTable40,
        ) {
            if !slot_ptr_ptr.is_null() {
                let inner = unsafe { *slot_ptr_ptr };
                if !inner.is_null() {
                    let table_ptr = INIT_TABLE_PTR.load(Ordering::Acquire) as *mut HashbrownRawTable40;
                    unsafe {
                        *inner = table_ptr;
                    }
                }
            }
        }

        let mut new_tbl =
            TestHashbrownTable::new(b"MESSAGE_CREATE", mock_handler as *const () as usize, 1);
        INIT_TABLE_PTR.store(&mut new_tbl.table as *mut HashbrownRawTable40 as usize, Ordering::Release);
        HANDLER_CALLS.store(0, Ordering::Release);

        let mut slot: *mut HashbrownRawTable40 = std::ptr::null_mut();
        let mut inner: *mut *mut HashbrownRawTable40 = &mut slot;

        ORIG_REGISTRY_BUILDER.store(orig_init_null_slot as *const () as usize, Ordering::Release);
        unsafe {
            gateway_registry_builder_detour(&mut inner);
        }
        ORIG_REGISTRY_BUILDER.store(0, Ordering::Release);

        assert_eq!(slot, &mut new_tbl.table as *mut HashbrownRawTable40);
        assert_eq!(active_gw_thunk_slots(), 1);
        assert_eq!(new_tbl.handler(), GW_THUNKS[0] as usize);

        let mut out = [0u8; 96];
        let patched_fn: GwHandler = unsafe { std::mem::transmute(new_tbl.handler()) };
        unsafe {
            patched_fn(
                out.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
            );
        }
        assert_eq!(HANDLER_CALLS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn gateway_registry_builder_detour_patches_replaced_table_without_touching_old() {
        let _guard = TEST_LOCK.lock();
        reset_gw_thunk_slots();
        set_gateway_interceptor(None);

        static REPLACEMENT_TABLE_PTR: AtomicUsize = AtomicUsize::new(0);
        static OLD_CALLS: AtomicUsize = AtomicUsize::new(0);
        static NEW_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn old_handler(
            out_ret: *mut u8,
            _state: *mut u8,
            _payload: *const u8,
            _events_vec: *mut u8,
        ) -> *mut u8 {
            OLD_CALLS.fetch_add(1, Ordering::AcqRel);
            out_ret
        }

        unsafe extern "C" fn new_handler(
            out_ret: *mut u8,
            _state: *mut u8,
            _payload: *const u8,
            _events_vec: *mut u8,
        ) -> *mut u8 {
            NEW_CALLS.fetch_add(1, Ordering::AcqRel);
            out_ret
        }

        unsafe extern "C" fn orig_replace_table(
            slot_ptr_ptr: *mut *mut *mut HashbrownRawTable40,
        ) {
            if !slot_ptr_ptr.is_null() {
                let inner = unsafe { *slot_ptr_ptr };
                if !inner.is_null() {
                    let replacement =
                        REPLACEMENT_TABLE_PTR.load(Ordering::Acquire) as *mut HashbrownRawTable40;
                    unsafe {
                        *inner = replacement;
                    }
                }
            }
        }

        let mut old_tbl =
            TestHashbrownTable::new(b"OLD_EVENT", old_handler as *const () as usize, 1);
        let mut new_tbl =
            TestHashbrownTable::new(b"NEW_EVENT", new_handler as *const () as usize, 2);
        REPLACEMENT_TABLE_PTR.store(
            &mut new_tbl.table as *mut HashbrownRawTable40 as usize,
            Ordering::Release,
        );
        OLD_CALLS.store(0, Ordering::Release);
        NEW_CALLS.store(0, Ordering::Release);

        let mut slot: *mut HashbrownRawTable40 = &mut old_tbl.table;
        let mut inner: *mut *mut HashbrownRawTable40 = &mut slot;

        ORIG_REGISTRY_BUILDER.store(orig_replace_table as *const () as usize, Ordering::Release);
        unsafe {
            gateway_registry_builder_detour(&mut inner);
            // Null safety at each indirection level.
            gateway_registry_builder_detour(std::ptr::null_mut());
            let mut null_inner: *mut *mut HashbrownRawTable40 = std::ptr::null_mut();
            gateway_registry_builder_detour(&mut null_inner);
        }
        ORIG_REGISTRY_BUILDER.store(0, Ordering::Release);

        // Old table was never touched or patched.
        assert_eq!(old_tbl.handler(), old_handler as *const () as usize);
        // New table was patched once.
        assert_eq!(active_gw_thunk_slots(), 1);
        assert_eq!(new_tbl.handler(), GW_THUNKS[0] as usize);

        let mut out = [0u8; 96];
        let patched_fn: GwHandler = unsafe { std::mem::transmute(new_tbl.handler()) };
        unsafe {
            patched_fn(
                out.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
            );
        }
        assert_eq!(OLD_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(NEW_CALLS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn patch_gateway_hashbrown_table_is_idempotent() {
        let _guard = TEST_LOCK.lock();
        reset_gw_thunk_slots();
        set_gateway_interceptor(None);

        static CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn mock_handler(
            out_ret: *mut u8,
            _state: *mut u8,
            _payload: *const u8,
            _events_vec: *mut u8,
        ) -> *mut u8 {
            CALLS.fetch_add(1, Ordering::AcqRel);
            out_ret
        }

        CALLS.store(0, Ordering::Release);
        let tbl =
            TestHashbrownTable::new(b"MESSAGE_UPDATE", mock_handler as *const () as usize, 4);

        let first = unsafe { patch_gateway_hashbrown_table(&tbl.table) }.expect("first patch");
        assert_eq!(first, 1);
        assert_eq!(active_gw_thunk_slots(), 1);
        let handler_after_first = tbl.handler();
        assert_eq!(handler_after_first, GW_THUNKS[0] as usize);

        let second = unsafe { patch_gateway_hashbrown_table(&tbl.table) }.expect("second patch");
        assert_eq!(second, 0);
        assert_eq!(active_gw_thunk_slots(), 1);
        assert_eq!(tbl.handler(), handler_after_first);

        let mut out = [0u8; 96];
        let patched_fn: GwHandler = unsafe { std::mem::transmute(tbl.handler()) };
        unsafe {
            patched_fn(
                out.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
            );
        }
        assert_eq!(CALLS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn drain_synthetic_replays_skips_when_global_allocator_is_none() {
        let _guard = TEST_LOCK.lock();
        clear_global_allocator();
        drain_all_synthetic();

        static DISPATCH_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn mock_lookup(
            out_sret: *mut GwLookup,
            name_ptr: *const u8,
            name_len: usize,
        ) -> *mut GwLookup {
            unsafe {
                (*out_sret).name_ptr = name_ptr;
                (*out_sret).name_len = name_len;
                (*out_sret).fn_ptr = 0x1000;
            }
            out_sret
        }

        unsafe extern "C" fn mock_dispatch(
            out_sret: *mut u8,
            _state: *mut u8,
            _lookup: *const GwLookup,
            _json_ptr: *const u8,
            _json_len: usize,
        ) -> *mut u8 {
            DISPATCH_CALLS.fetch_add(1, Ordering::AcqRel);
            out_sret
        }

        unsafe extern "C" fn mock_drop(_sret: *mut u8) {
            DROP_CALLS.fetch_add(1, Ordering::AcqRel);
        }

        DISPATCH_CALLS.store(0, Ordering::Release);
        DROP_CALLS.store(0, Ordering::Release);

        let queue = SyntheticReplayQueue::global();
        queue
            .enqueue_synthetic_dispatch(SyntheticReplayRequest {
                event_name: "MESSAGE_CREATE".to_owned(),
                payload_json: "{\"id\":\"42\"}".to_owned(),
                source_plugin: "test-plugin".to_owned(),
            })
            .expect("enqueue synthetic replay");

        let mut state = 0u8;
        unsafe {
            drain_synthetic_replays_with_fns(
                mock_dispatch,
                Some(mock_lookup),
                Some(mock_drop),
                &mut state,
            );
        }

        assert_eq!(DISPATCH_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(queue.pending_count(), 1);
        drain_all_synthetic();
    }

    #[test]
    fn drain_synthetic_replays_handles_sret_ownership_for_owning_skipped_and_empty() {
        let _guard = TEST_LOCK.lock();
        drain_all_synthetic();

        static MOCK_LIVE: AtomicU64 = AtomicU64::new(0);
        static DISPATCH_MODE: AtomicU8 = AtomicU8::new(0);
        static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);
        static LAST_DROPPED_TAG: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn mock_alloc(size: usize, align: usize) -> *mut u8 {
            let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
            let ptr = unsafe { std::alloc::alloc(layout) };
            if !ptr.is_null() {
                MOCK_LIVE.fetch_add(size as u64, Ordering::AcqRel);
            }
            ptr
        }

        unsafe extern "C" fn mock_dealloc(ptr: *mut u8, size: usize, align: usize) {
            if !ptr.is_null() {
                MOCK_LIVE.fetch_sub(size as u64, Ordering::AcqRel);
                let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
                unsafe { std::alloc::dealloc(ptr, layout) };
            }
        }

        unsafe extern "C" fn mock_lookup(
            out_sret: *mut GwLookup,
            name_ptr: *const u8,
            name_len: usize,
        ) -> *mut GwLookup {
            unsafe {
                (*out_sret).name_ptr = name_ptr;
                (*out_sret).name_len = name_len;
                (*out_sret).fn_ptr = 0x2000;
            }
            out_sret
        }

        unsafe extern "C" fn mock_dispatch(
            out_sret: *mut u8,
            _state: *mut u8,
            _lookup: *const GwLookup,
            _json_ptr: *const u8,
            _json_len: usize,
        ) -> *mut u8 {
            match DISPATCH_MODE.load(Ordering::Acquire) {
                // 0 => owning return value (e.g. Ok(Vec) with non-zero cap/len)
                0 => {
                    let owning: [u64; 4] = [0, 16, 0xDEAD_BEEF, 4];
                    unsafe {
                        std::ptr::write_unaligned(out_sret as *mut [u64; 4], owning);
                    }
                }
                // 1 => skipped return value
                1 => unsafe {
                    std::ptr::write_unaligned(out_sret as *mut [u64; 4], SKIPPED_DISPATCH_SRET);
                },
                // 2 => empty all-zero return
                2 => {}
                // 3 => empty Vec return ([0, 0, 8, 0])
                _ => {
                    let empty_vec: [u64; 4] = [0, 0, 8, 0];
                    unsafe {
                        std::ptr::write_unaligned(out_sret as *mut [u64; 4], empty_vec);
                    }
                }
            }
            out_sret
        }

        unsafe extern "C" fn mock_sret_drop(sret: *mut u8) {
            DROP_CALLS.fetch_add(1, Ordering::AcqRel);
            let words = unsafe { std::ptr::read_unaligned(sret as *const [u64; 4]) };
            LAST_DROPPED_TAG.store(words[2], Ordering::Release);
        }

        MOCK_LIVE.store(0, Ordering::Release);
        let bridge = unsafe {
            TrackingAllocatorBridge::from_raw_fns(mock_alloc, mock_dealloc, &MOCK_LIVE)
        }
        .expect("create bridge");
        register_global_allocator(bridge);

        let queue = SyntheticReplayQueue::global();
        let mut state = 0u8;

        // 1. Owning return => sret_drop_fn runs.
        DROP_CALLS.store(0, Ordering::Release);
        LAST_DROPPED_TAG.store(0, Ordering::Release);
        DISPATCH_MODE.store(0, Ordering::Release);
        queue
            .enqueue_synthetic_dispatch(SyntheticReplayRequest {
                event_name: "MESSAGE_CREATE".to_owned(),
                payload_json: "{\"id\":\"1\"}".to_owned(),
                source_plugin: "test-plugin".to_owned(),
            })
            .unwrap();
        unsafe {
            drain_synthetic_replays_with_fns(
                mock_dispatch,
                Some(mock_lookup),
                Some(mock_sret_drop),
                &mut state,
            );
        }
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(LAST_DROPPED_TAG.load(Ordering::Acquire), 0xDEAD_BEEF);
        assert_eq!(bridge.read_live_bytes(), 0);

        // 2. Skipped return => sret_drop_fn is skipped.
        DROP_CALLS.store(0, Ordering::Release);
        DISPATCH_MODE.store(1, Ordering::Release);
        queue
            .enqueue_synthetic_dispatch(SyntheticReplayRequest {
                event_name: "MESSAGE_CREATE".to_owned(),
                payload_json: "{\"id\":\"2\"}".to_owned(),
                source_plugin: "test-plugin".to_owned(),
            })
            .unwrap();
        unsafe {
            drain_synthetic_replays_with_fns(
                mock_dispatch,
                Some(mock_lookup),
                Some(mock_sret_drop),
                &mut state,
            );
        }
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(bridge.read_live_bytes(), 0);

        // 3. Empty all-zero return => sret_drop_fn is skipped.
        DROP_CALLS.store(0, Ordering::Release);
        DISPATCH_MODE.store(2, Ordering::Release);
        queue
            .enqueue_synthetic_dispatch(SyntheticReplayRequest {
                event_name: "MESSAGE_CREATE".to_owned(),
                payload_json: "{\"id\":\"3\"}".to_owned(),
                source_plugin: "test-plugin".to_owned(),
            })
            .unwrap();
        unsafe {
            drain_synthetic_replays_with_fns(
                mock_dispatch,
                Some(mock_lookup),
                Some(mock_sret_drop),
                &mut state,
            );
        }
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(bridge.read_live_bytes(), 0);

        // 4. Empty Vec return ([0, 0, 8, 0]) => sret_drop_fn is skipped.
        DROP_CALLS.store(0, Ordering::Release);
        DISPATCH_MODE.store(3, Ordering::Release);
        queue
            .enqueue_synthetic_dispatch(SyntheticReplayRequest {
                event_name: "MESSAGE_CREATE".to_owned(),
                payload_json: "{\"id\":\"4\"}".to_owned(),
                source_plugin: "test-plugin".to_owned(),
            })
            .unwrap();
        unsafe {
            drain_synthetic_replays_with_fns(
                mock_dispatch,
                Some(mock_lookup),
                Some(mock_sret_drop),
                &mut state,
            );
        }
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(bridge.read_live_bytes(), 0);

        clear_global_allocator();
        drain_all_synthetic();
    }
}
