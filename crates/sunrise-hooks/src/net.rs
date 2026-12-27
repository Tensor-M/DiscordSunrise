use std::collections::BTreeMap;
use std::ffi::c_void;
use std::fmt::Write as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use parking_lot::RwLock;
use sha2::{Digest, Sha256};
use sunrise_abi::{
    DispatchPhase, EndpointRuleAction, EndpointRuleSpec, HttpMethod, RestRequest, RestResponse,
    normalize_endpoint_path,
};
use windows::Win32::Foundation::{BOOL, FALSE, TRUE};
use windows::Win32::Security::Cryptography::{
    CERT_CHAIN_CONTEXT, CERT_CHAIN_POLICY_PARA, CERT_CHAIN_POLICY_STATUS,
};
use windows::core::{PCSTR, PCWSTR};

use crate::allocator::global_allocator;
use crate::detour::{InlineDetour, StaticResetGuard, make_cfg_call_thunk};
use crate::error::HooksError;
use crate::iat::{IatHook, IatHookTable, find_iat_slots_any_dll};
use crate::telemetry_guard::is_blocked_telemetry_url;

const CERT_CHAIN_POLICY_SSL_ID: usize = 4;
const CERT_E_UNTRUSTEDROOT: u32 = 0x800B_0109;
const CERT_E_CHAINING: u32 = 0x800B_010A;
const TRUST_E_CERT_SIGNATURE: u32 = 0x8009_6004;

const ALLOWED_LOOPBACK_HOSTS: &[&str] = &[
    "discord.com",
    "discordapp.com",
    "discord.gg",
    "discord.media",
    "discordapp.net",
];

#[repr(C)]
struct SslExtraCertChainPolicyPara {
    cb_size: u32,
    dw_auth_type: u32,
    fdw_checks: u32,
    pwsz_server_name: PCWSTR,
}

type CertVerifyPolicyFn = unsafe extern "system" fn(
    policy_oid: PCSTR,
    chain_context: *const CERT_CHAIN_CONTEXT,
    policy_para: *const CERT_CHAIN_POLICY_PARA,
    policy_status: *mut CERT_CHAIN_POLICY_STATUS,
) -> BOOL;

type HttpClientPollFn = unsafe extern "C" fn(future: *mut u8, cx: *mut u8) -> usize;
type HttpResponsePollFn = unsafe extern "C" fn(out: *mut u8, future: *mut u8, cx: *mut u8) -> *mut u8;
pub type HttpTypingPollFn = unsafe extern "C" fn(fut_ptr: *mut u8, waker_ctx: *mut u8) -> u8;

const TYPING_FUTURE_CHANNEL_ID_OFFSET: usize = 0x10;
const TYPING_FUTURE_STATE_OFFSET: usize = 0x20;
const TYPING_FUTURE_STATE_UNPOLLED: u8 = 0;
const TYPING_FUTURE_STATE_COMPLETED: u8 = 1;
const POLL_READY_U8: u8 = 0;

#[derive(Debug, Default, Clone)]
pub struct EndpointRuleRegistry {
    rules: BTreeMap<(String, String), EndpointRuleSpec>,
}

impl EndpointRuleRegistry {
    pub fn new() -> Self {
        Self {
            rules: BTreeMap::new(),
        }
    }

    pub fn upsert_rule(&mut self, rule: EndpointRuleSpec) {
        let key = (rule.plugin_id.clone(), rule.rule_id.clone());
        self.rules.insert(key, rule);
    }

    pub fn remove_rule(&mut self, plugin_id: &str, rule_id: &str) -> bool {
        if !plugin_id.is_empty() {
            return self
                .rules
                .remove(&(plugin_id.to_owned(), rule_id.to_owned()))
                .is_some();
        }
        let before = self.rules.len();
        self.rules.retain(|(_, rid), _| rid != rule_id);
        self.rules.len() != before
    }

    pub fn clear_plugin_rules(&mut self, plugin_id: &str) -> usize {
        let before = self.rules.len();
        self.rules.retain(|(pid, _), _| pid != plugin_id);
        before.saturating_sub(self.rules.len())
    }

    pub fn clear_all(&mut self) {
        self.rules.clear();
    }

    pub fn list_rules(&self) -> Vec<EndpointRuleSpec> {
        self.rules.values().cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    pub fn evaluate(&self, method: &str, path: &str) -> EndpointRuleAction {
        let mut best: Option<((usize, usize), EndpointRuleAction)> = None;
        for rule in self.rules.values() {
            if !rule.matches(method, path) {
                continue;
            }
            let spec = rule.specificity();
            match best {
                None => best = Some((spec, rule.action)),
                Some((best_spec, best_action)) => {
                    if spec > best_spec
                        || (spec == best_spec
                            && rule.action == EndpointRuleAction::Drop
                            && best_action != EndpointRuleAction::Drop)
                    {
                        best = Some((spec, rule.action));
                    }
                }
            }
        }
        best.map(|(_, action)| action)
            .unwrap_or(EndpointRuleAction::Pass)
    }

    pub fn should_drop(&self, method: &str, path: &str) -> bool {
        self.evaluate(method, path) == EndpointRuleAction::Drop
    }

    fn typing_fast_path_flags(&self) -> (bool, bool) {
        let mut any_drop_candidate = false;
        let mut has_channel_specific_pass = false;
        for rule in self.rules.values() {
            if !rule.matches_method("POST") {
                continue;
            }
            let norm = normalize_endpoint_path(&rule.path_pattern);
            let segs: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
            let is_specific_channel_typing = segs.len() == 3
                && segs[0] == "channels"
                && segs[2] == "typing"
                && segs[1] != "*"
                && segs[1] != "**";
            match rule.action {
                EndpointRuleAction::Drop => {
                    if rule.matches("POST", "/channels/0/typing") || is_specific_channel_typing {
                        any_drop_candidate = true;
                    }
                }
                EndpointRuleAction::Pass => {
                    if is_specific_channel_typing {
                        has_channel_specific_pass = true;
                    }
                }
            }
        }
        let unconditional_drop =
            self.should_drop("POST", "/channels/0/typing") && !has_channel_specific_pass;
        (any_drop_candidate, unconditional_drop)
    }
}

static ENDPOINT_RULES: RwLock<EndpointRuleRegistry> = RwLock::new(EndpointRuleRegistry {
    rules: BTreeMap::new(),
});
static TYPING_DROP_RULE_ACTIVE: AtomicBool = AtomicBool::new(false);
static TYPING_UNCONDITIONAL_DROP_ACTIVE: AtomicBool = AtomicBool::new(false);
static SUPPRESSED_ENDPOINT_COUNT: AtomicU64 = AtomicU64::new(0);

fn sync_typing_fast_path(reg: &EndpointRuleRegistry) {
    let (any_candidate, unconditional) = reg.typing_fast_path_flags();
    TYPING_UNCONDITIONAL_DROP_ACTIVE.store(unconditional, Ordering::Release);
    TYPING_DROP_RULE_ACTIVE.store(any_candidate, Ordering::Release);
}

pub fn upsert_endpoint_rule(rule: EndpointRuleSpec) {
    let mut reg = ENDPOINT_RULES.write();
    reg.upsert_rule(rule);
    sync_typing_fast_path(&reg);
}

pub fn remove_endpoint_rule(plugin_id: &str, rule_id: &str) -> bool {
    let mut reg = ENDPOINT_RULES.write();
    let removed = reg.remove_rule(plugin_id, rule_id);
    if removed {
        sync_typing_fast_path(&reg);
    }
    removed
}

pub fn clear_plugin_endpoint_rules(plugin_id: &str) -> usize {
    let mut reg = ENDPOINT_RULES.write();
    let removed = reg.clear_plugin_rules(plugin_id);
    if removed > 0 {
        sync_typing_fast_path(&reg);
    }
    removed
}

pub fn clear_all_endpoint_rules() {
    let mut reg = ENDPOINT_RULES.write();
    reg.clear_all();
    sync_typing_fast_path(&reg);
}

pub fn list_endpoint_rules() -> Vec<EndpointRuleSpec> {
    ENDPOINT_RULES.read().list_rules()
}

pub fn should_drop_endpoint(method: &str, path: &str) -> bool {
    ENDPOINT_RULES.read().should_drop(method, path)
}

pub fn is_typing_drop_fast_path_active() -> bool {
    TYPING_DROP_RULE_ACTIVE.load(Ordering::Acquire)
}

pub fn suppressed_endpoint_count() -> u64 {
    SUPPRESSED_ENDPOINT_COUNT.load(Ordering::Acquire)
}

pub fn reset_suppressed_endpoint_count() {
    SUPPRESSED_ENDPOINT_COUNT.store(0, Ordering::Release);
}

type DroppedRequestCallback = Arc<dyn Fn(HttpMethod, &str) + Send + Sync>;

static ON_DROPPED_REQUEST: RwLock<Option<DroppedRequestCallback>> = RwLock::new(None);

/// Runs for every request that an endpoint rule kept Discord from sending, on the thread that
/// wanted to send it.
pub fn set_dropped_request_callback(callback: impl Fn(HttpMethod, &str) + Send + Sync + 'static) {
    *ON_DROPPED_REQUEST.write() = Some(Arc::new(callback));
}

pub fn report_dropped_request(method: HttpMethod, path: &str) {
    let callback = ON_DROPPED_REQUEST.read().clone();
    if let Some(callback) = callback {
        callback(method, path);
    }
}

pub trait HttpPollObserver: Send + Sync {
    fn on_client_poll(&self, future_ptr: usize);
    fn on_response_poll(&self, future_ptr: usize);
    fn on_scrubbed_request(&self, _req: &RestRequest) {}
    fn on_scrubbed_response(&self, _resp: &RestResponse) {}
}

static PINNED_CA_SHA256: RwLock<Option<[u8; 32]>> = RwLock::new(None);
static ORIG_CERT_VERIFY_POLICY: AtomicUsize = AtomicUsize::new(0);
static ORIG_HTTP_CLIENT_POLL: AtomicUsize = AtomicUsize::new(0);
static ORIG_HTTP_RESPONSE_POLL: AtomicUsize = AtomicUsize::new(0);
static ORIG_HTTP_TYPING_POLL: AtomicUsize = AtomicUsize::new(0);
static TYPING_DEALLOC_FN: AtomicUsize = AtomicUsize::new(0);
static HTTP_OBSERVER: RwLock<Option<Arc<dyn HttpPollObserver>>> = RwLock::new(None);
static HTTP_OBSERVER_ACTIVE: AtomicBool = AtomicBool::new(false);

pub fn set_http_poll_observer(observer: Option<Arc<dyn HttpPollObserver>>) {
    let active = observer.is_some();
    *HTTP_OBSERVER.write() = observer;
    HTTP_OBSERVER_ACTIVE.store(active, Ordering::Release);
}

pub fn set_pinned_loopback_ca_thumbprint(sha256: Option<[u8; 32]>) {
    *PINNED_CA_SHA256.write() = sha256;
}

pub fn is_allowed_discord_host(host: &str) -> bool {
    let lower = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    ALLOWED_LOOPBACK_HOSTS
        .iter()
        .any(|&suffix| lower == suffix || lower.ends_with(&format!(".{suffix}")))
}

pub fn should_allow_pinned_loopback_cert(
    chain_cert_ders: &[&[u8]],
    server_name: Option<&str>,
    pinned_ca_sha256: &[u8; 32],
) -> bool {
    let Some(host) = server_name else {
        return false;
    };
    if !is_allowed_discord_host(host) {
        return false;
    }
    if is_blocked_telemetry_url(host) {
        return false;
    }
    for der in chain_cert_ders {
        let mut hasher = Sha256::new();
        hasher.update(der);
        let digest = hasher.finalize();
        if digest.as_slice() == pinned_ca_sha256 {
            return true;
        }
    }
    false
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

#[cfg(test)]
static FORCE_CERT_VERIFY_POST_PANIC: AtomicBool = AtomicBool::new(false);

unsafe fn post_cert_verify_policy_check(
    policy_oid: PCSTR,
    chain_context: *const CERT_CHAIN_CONTEXT,
    policy_para: *const CERT_CHAIN_POLICY_PARA,
    policy_status: *mut CERT_CHAIN_POLICY_STATUS,
    ok: BOOL,
) -> BOOL {
    if ok.as_bool() && !policy_status.is_null() {
        let status = unsafe { &mut *policy_status };
        let is_ssl_policy = (policy_oid.0 as usize) == CERT_CHAIN_POLICY_SSL_ID;
        let is_pin_recoverable_error = matches!(
            status.dwError,
            CERT_E_UNTRUSTEDROOT | CERT_E_CHAINING | TRUST_E_CERT_SIGNATURE
        );
        if is_ssl_policy && is_pin_recoverable_error {
            #[cfg(test)]
            if FORCE_CERT_VERIFY_POST_PANIC.load(Ordering::Acquire) {
                panic!("simulated post-call TLS pin verification panic");
            }
            if let Some(pinned) = *PINNED_CA_SHA256.read() {
                let server_name = unsafe { extract_ssl_server_name(policy_para) };
                let ders = unsafe { extract_chain_cert_ders(chain_context) };
                if should_allow_pinned_loopback_cert(&ders, server_name.as_deref(), &pinned) {
                    status.dwError = 0;
                    status.lChainIndex = -1;
                    status.lElementIndex = -1;
                    return TRUE;
                }
            }
        }
    }
    ok
}

unsafe extern "system" fn hook_cert_verify_certificate_chain_policy(
    policy_oid: PCSTR,
    chain_context: *const CERT_CHAIN_CONTEXT,
    policy_para: *const CERT_CHAIN_POLICY_PARA,
    policy_status: *mut CERT_CHAIN_POLICY_STATUS,
) -> BOOL {
    let mut phase = DispatchPhase::BeforeOrig;
    let mut orig_ok = FALSE;
    let result = sunrise_abi::ffi_guard!(
        "hook_cert_verify_certificate_chain_policy",
        {
            let orig_addr = ORIG_CERT_VERIFY_POLICY.load(Ordering::Acquire);
            if orig_addr == 0 {
                return Some(FALSE);
            }
            let orig: CertVerifyPolicyFn = unsafe { std::mem::transmute(orig_addr) };
            set_phase(&mut phase, DispatchPhase::InOrig);
            let ok = unsafe { orig(policy_oid, chain_context, policy_para, policy_status) };
            unsafe {
                std::ptr::write_volatile(&mut orig_ok as *mut BOOL, ok);
            }
            set_phase(&mut phase, DispatchPhase::AfterOrig);
            Some(unsafe {
                post_cert_verify_policy_check(
                    policy_oid,
                    chain_context,
                    policy_para,
                    policy_status,
                    ok,
                )
            })
        },
        fallback => None
    );

    if let Some(ok) = result {
        return ok;
    }

    if read_phase(&phase) == DispatchPhase::BeforeOrig {
        let orig_addr = ORIG_CERT_VERIFY_POLICY.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: CertVerifyPolicyFn = unsafe { std::mem::transmute(orig_addr) };
            return unsafe { orig(policy_oid, chain_context, policy_para, policy_status) };
        }
    }

    unsafe { std::ptr::read_volatile(&orig_ok as *const BOOL) }
}

unsafe fn extract_ssl_server_name(policy_para: *const CERT_CHAIN_POLICY_PARA) -> Option<String> {
    if policy_para.is_null() {
        return None;
    }
    if (unsafe { (*policy_para).cbSize } as usize) < std::mem::size_of::<CERT_CHAIN_POLICY_PARA>() {
        return None;
    }
    let extra = unsafe { (*policy_para).pvExtraPolicyPara as *const SslExtraCertChainPolicyPara };
    if extra.is_null() {
        return None;
    }
    if (unsafe { (*extra).cb_size } as usize) < std::mem::size_of::<SslExtraCertChainPolicyPara>() {
        return None;
    }
    let wide = unsafe { (*extra).pwsz_server_name };
    if wide.is_null() {
        return None;
    }
    let mut len = 0usize;
    while len < 260 {
        if unsafe { *wide.0.add(len) } == 0 {
            break;
        }
        len += 1;
    }
    let slice = unsafe { std::slice::from_raw_parts(wide.0, len) };
    Some(String::from_utf16_lossy(slice))
}

unsafe fn extract_chain_cert_ders<'a>(chain_context: *const CERT_CHAIN_CONTEXT) -> Vec<&'a [u8]> {
    let mut ders = Vec::new();
    if chain_context.is_null() {
        return ders;
    }
    let ctx = unsafe { &*chain_context };
    if ctx.cChain == 0 || ctx.rgpChain.is_null() {
        return ders;
    }
    let chains = unsafe { std::slice::from_raw_parts(ctx.rgpChain, ctx.cChain as usize) };
    for &chain_ptr in chains {
        if chain_ptr.is_null() {
            continue;
        }
        let chain = unsafe { &*chain_ptr };
        if chain.cElement == 0 || chain.rgpElement.is_null() {
            continue;
        }
        let elems = unsafe { std::slice::from_raw_parts(chain.rgpElement, chain.cElement as usize) };
        for &elem_ptr in elems {
            if elem_ptr.is_null() {
                continue;
            }
            let cert_ctx = unsafe { (*elem_ptr).pCertContext };
            if cert_ctx.is_null() {
                continue;
            }
            let encoded = unsafe { (*cert_ctx).pbCertEncoded };
            let len = unsafe { (*cert_ctx).cbCertEncoded } as usize;
            if !encoded.is_null() && len > 0 && len < 65_536 {
                ders.push(unsafe { std::slice::from_raw_parts(encoded, len) });
            }
        }
    }
    ders
}

pub struct CertVerifyPinHook {
    hooks: IatHookTable,
}

impl CertVerifyPinHook {
    pub unsafe fn install(
        module_base: usize,
        pinned_ca_sha256: [u8; 32],
    ) -> Result<Self, HooksError> {
        set_pinned_loopback_ca_thumbprint(Some(pinned_ca_sha256));
        let mut hooks = IatHookTable::new();
        let slots = unsafe {
            find_iat_slots_any_dll(
                module_base,
                &["crypt32.dll"],
                "CertVerifyCertificateChainPolicy",
            )
        };
        if slots.is_empty() {
            return Err(HooksError::Iat(
                "crypt32.dll!CertVerifyCertificateChainPolicy not found in IAT".to_owned(),
            ));
        }
        for slot in slots {
            let h = unsafe {
                IatHook::install_slot_with_publisher(
                    slot,
                    hook_cert_verify_certificate_chain_policy as *const c_void as usize,
                    |orig| ORIG_CERT_VERIFY_POLICY.store(orig, Ordering::Release),
                )?
            };
            unsafe { hooks.push_hook(h) };
        }
        Ok(Self { hooks })
    }
}

impl Drop for CertVerifyPinHook {
    fn drop(&mut self) {
        self.hooks.rollback();
        ORIG_CERT_VERIFY_POLICY.store(0, Ordering::Release);
        set_pinned_loopback_ca_thumbprint(None);
    }
}

pub struct HttpPollHooks {
    client_detour: Option<InlineDetour>,
    response_detour: Option<InlineDetour>,
}

impl HttpPollHooks {
    pub unsafe fn install(
        module_base: usize,
        http_client_poll_rva: Option<u64>,
        http_response_poll_rva: Option<u64>,
    ) -> Result<Self, HooksError> {
        let mut client_guard = StaticResetGuard::disarmed(&ORIG_HTTP_CLIENT_POLL);
        let mut response_guard = StaticResetGuard::disarmed(&ORIG_HTTP_RESPONSE_POLL);

        let client_detour = if let Some(rva) = http_client_poll_rva {
            let va = module_base.wrapping_add(rva as usize);
            let d = unsafe { InlineDetour::new(va, http_client_poll_detour as *const () as usize)? };
            client_guard.store(d.trampoline_va());
            d.install()?;
            Some(d)
        } else {
            None
        };

        let response_detour = if let Some(rva) = http_response_poll_rva {
            let va = module_base.wrapping_add(rva as usize);
            let d = unsafe { InlineDetour::new(va, http_response_poll_detour as *const () as usize)? };
            response_guard.store(d.trampoline_va());
            d.install()?;
            Some(d)
        } else {
            None
        };

        client_guard.disarm();
        response_guard.disarm();

        Ok(Self {
            client_detour,
            response_detour,
        })
    }

    pub fn has_client_hook(&self) -> bool {
        self.client_detour.is_some()
    }

    pub fn has_response_hook(&self) -> bool {
        self.response_detour.is_some()
    }
}

impl Drop for HttpPollHooks {
    fn drop(&mut self) {
        if let Some(d) = self.client_detour.take() {
            let _ = d.remove();
        }
        if let Some(d) = self.response_detour.take() {
            let _ = d.remove();
        }
        ORIG_HTTP_CLIENT_POLL.store(0, Ordering::Release);
        ORIG_HTTP_RESPONSE_POLL.store(0, Ordering::Release);
    }
}

unsafe extern "C" fn http_client_poll_detour(future: *mut u8, cx: *mut u8) -> usize {
    sunrise_abi::ffi_guard!(
        "http_client_poll_detour",
        {
            if HTTP_OBSERVER_ACTIVE.load(Ordering::Relaxed) {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Some(obs) = HTTP_OBSERVER.read().clone() {
                        obs.on_client_poll(future as usize);
                    }
                }));
            }
            let orig_addr = ORIG_HTTP_CLIENT_POLL.load(Ordering::Acquire);
            if orig_addr == 0 {
                return 0;
            }
            let orig: HttpClientPollFn = unsafe { std::mem::transmute(orig_addr) };
            unsafe { orig(future, cx) }
        },
        fallback => {
            let orig_addr = ORIG_HTTP_CLIENT_POLL.load(Ordering::Acquire);
            if orig_addr == 0 {
                0
            } else {
                let orig: HttpClientPollFn = unsafe { std::mem::transmute(orig_addr) };
                unsafe { orig(future, cx) }
            }
        }
    )
}

unsafe extern "C" fn http_response_poll_detour(
    out: *mut u8,
    future: *mut u8,
    cx: *mut u8,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "http_response_poll_detour",
        {
            if HTTP_OBSERVER_ACTIVE.load(Ordering::Relaxed) {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if let Some(obs) = HTTP_OBSERVER.read().clone() {
                        obs.on_response_poll(future as usize);
                    }
                }));
            }
            let orig_addr = ORIG_HTTP_RESPONSE_POLL.load(Ordering::Acquire);
            if orig_addr == 0 {
                return out;
            }
            let orig: HttpResponsePollFn = unsafe { std::mem::transmute(orig_addr) };
            unsafe { orig(out, future, cx) }
        },
        fallback => {
            let orig_addr = ORIG_HTTP_RESPONSE_POLL.load(Ordering::Acquire);
            if orig_addr == 0 {
                out
            } else {
                let orig: HttpResponsePollFn = unsafe { std::mem::transmute(orig_addr) };
                unsafe { orig(out, future, cx) }
            }
        }
    )
}

struct StackPathBuf {
    buf: [u8; 64],
    len: usize,
}

impl StackPathBuf {
    fn new() -> Self {
        Self {
            buf: [0u8; 64],
            len: 0,
        }
    }

    fn as_str(&self) -> &str {
        std::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}

impl std::fmt::Write for StackPathBuf {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        let bytes = s.as_bytes();
        let avail = self.buf.len().saturating_sub(self.len);
        let take = bytes.len().min(avail);
        self.buf[self.len..self.len + take].copy_from_slice(&bytes[..take]);
        self.len += take;
        Ok(())
    }
}

pub unsafe fn try_suppress_typing_future(fut_ptr: *mut u8) -> bool {
    let mut phase = DispatchPhase::BeforeOrig;
    unsafe { try_suppress_typing_future_with_phase(fut_ptr, &mut phase) }
}

unsafe fn try_suppress_typing_future_with_phase(
    fut_ptr: *mut u8,
    phase: &mut DispatchPhase,
) -> bool {
    if fut_ptr.is_null() || !TYPING_DROP_RULE_ACTIVE.load(Ordering::Acquire) {
        return false;
    }
    let state_ptr = unsafe { fut_ptr.add(TYPING_FUTURE_STATE_OFFSET) };
    if unsafe { *state_ptr } != TYPING_FUTURE_STATE_UNPOLLED {
        return false;
    }
    let channel_id = unsafe { *(fut_ptr.add(TYPING_FUTURE_CHANNEL_ID_OFFSET) as *const u64) };
    let mut path_buf = StackPathBuf::new();
    let _ = write!(&mut path_buf, "/channels/{channel_id}/typing");
    if !TYPING_UNCONDITIONAL_DROP_ACTIVE.load(Ordering::Acquire)
        && !should_drop_endpoint("POST", path_buf.as_str())
    {
        return false;
    }
    let inner_ptr = unsafe { *(fut_ptr as *const *mut u8) };
    let inner_vtbl = unsafe { *(fut_ptr.add(8) as *const *const usize) };
    if inner_vtbl.is_null() {
        return false;
    }
    let drop_fn_addr = unsafe { *inner_vtbl };
    let alloc_size = unsafe { *inner_vtbl.add(1) };
    let alloc_align = unsafe { *inner_vtbl.add(2) };
    set_phase(phase, DispatchPhase::InOrig);
    if drop_fn_addr != 0 && !inner_ptr.is_null() {
        let drop_fn: unsafe extern "C-unwind" fn(*mut u8) =
            unsafe { std::mem::transmute(drop_fn_addr) };
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            drop_fn(inner_ptr);
        }));
    }
    if alloc_size != 0 && !inner_ptr.is_null() {
        let explicit_dealloc = TYPING_DEALLOC_FN.load(Ordering::Acquire);
        if explicit_dealloc != 0 {
            if alloc_align.is_power_of_two() {
                let dealloc: unsafe extern "C-unwind" fn(*mut u8, usize, usize) =
                    unsafe { std::mem::transmute(explicit_dealloc) };
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                    dealloc(inner_ptr, alloc_size, alloc_align);
                }));
            }
        } else if let Some(alloc) = global_allocator() {
            if let Some(nn) = std::ptr::NonNull::new(inner_ptr) {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                    alloc.dealloc(nn, alloc_size, alloc_align);
                }));
            }
        }
    }
    unsafe {
        *state_ptr = TYPING_FUTURE_STATE_COMPLETED;
    }
    set_phase(phase, DispatchPhase::AfterOrig);
    SUPPRESSED_ENDPOINT_COUNT.fetch_add(1, Ordering::AcqRel);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        report_dropped_request(HttpMethod::Post, path_buf.as_str());
    }));
    true
}

unsafe extern "C" fn http_typing_poll_detour(fut_ptr: *mut u8, waker_ctx: *mut u8) -> u8 {
    let mut phase = DispatchPhase::BeforeOrig;
    let result = sunrise_abi::ffi_guard!(
        "http_typing_poll_detour",
        {
            if unsafe { try_suppress_typing_future_with_phase(fut_ptr, &mut phase) } {
                return Some(POLL_READY_U8);
            }
            let orig_addr = ORIG_HTTP_TYPING_POLL.load(Ordering::Acquire);
            if orig_addr == 0 {
                return Some(POLL_READY_U8);
            }
            let orig: HttpTypingPollFn = unsafe { std::mem::transmute(orig_addr) };
            set_phase(&mut phase, DispatchPhase::InOrig);
            let ret = unsafe { orig(fut_ptr, waker_ctx) };
            set_phase(&mut phase, DispatchPhase::AfterOrig);
            Some(ret)
        },
        fallback => None
    );

    if let Some(ret) = result {
        return ret;
    }

    if read_phase(&phase) == DispatchPhase::BeforeOrig {
        let orig_addr = ORIG_HTTP_TYPING_POLL.load(Ordering::Acquire);
        if orig_addr != 0 {
            let orig: HttpTypingPollFn = unsafe { std::mem::transmute(orig_addr) };
            return unsafe { orig(fut_ptr, waker_ctx) };
        }
    }

    POLL_READY_U8
}

pub struct HttpTypingPollHook {
    detour: Option<InlineDetour>,
}

impl HttpTypingPollHook {
    pub unsafe fn install(
        module_base: usize,
        http_typing_poll_rva: u64,
        tracking_dealloc_rva: Option<u64>,
    ) -> Result<Self, HooksError> {
        let target_va = module_base.wrapping_add(http_typing_poll_rva as usize);
        let dealloc_va = tracking_dealloc_rva.map(|rva| module_base.wrapping_add(rva as usize));
        unsafe { Self::install_at_va(target_va, dealloc_va) }
    }

    pub unsafe fn install_at_va(
        target_va: usize,
        dealloc_va: Option<usize>,
    ) -> Result<Self, HooksError> {
        let mut dealloc_guard = StaticResetGuard::disarmed(&TYPING_DEALLOC_FN);
        let mut orig_guard = StaticResetGuard::disarmed(&ORIG_HTTP_TYPING_POLL);

        let detour = unsafe { InlineDetour::new(target_va, http_typing_poll_detour as *const () as usize)? };
        let safe_dealloc = match dealloc_va {
            Some(va) if va != 0 => make_cfg_call_thunk(va).unwrap_or(va),
            _ => 0,
        };
        dealloc_guard.store(safe_dealloc);
        orig_guard.store(detour.trampoline_va());
        detour.install()?;

        orig_guard.disarm();
        dealloc_guard.disarm();
        Ok(Self {
            detour: Some(detour),
        })
    }

    pub fn is_installed(&self) -> bool {
        self.detour.is_some()
    }
}

impl Drop for HttpTypingPollHook {
    fn drop(&mut self) {
        if let Some(d) = self.detour.take() {
            let _ = d.remove();
        }
        ORIG_HTTP_TYPING_POLL.store(0, Ordering::Release);
        TYPING_DEALLOC_FN.store(0, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    static NET_TEST_LOCK: Mutex<()> = Mutex::new(());

    struct NetTestResetGuard;

    impl Drop for NetTestResetGuard {
        fn drop(&mut self) {
            ORIG_HTTP_CLIENT_POLL.store(0, Ordering::Release);
            ORIG_HTTP_RESPONSE_POLL.store(0, Ordering::Release);
            ORIG_HTTP_TYPING_POLL.store(0, Ordering::Release);
            TYPING_DEALLOC_FN.store(0, Ordering::Release);
            ORIG_CERT_VERIFY_POLICY.store(0, Ordering::Release);
            FORCE_CERT_VERIFY_POST_PANIC.store(false, Ordering::Release);
            set_pinned_loopback_ca_thumbprint(None);
            *ON_DROPPED_REQUEST.write() = None;
            clear_all_endpoint_rules();
            reset_suppressed_endpoint_count();
        }
    }

    fn install_typing_drop_rule() {
        clear_all_endpoint_rules();
        reset_suppressed_endpoint_count();
        upsert_endpoint_rule(EndpointRuleSpec {
            rule_id: "suppress-typing".to_owned(),
            plugin_id: "net-unit-test".to_owned(),
            method: "POST".to_owned(),
            path_pattern: "/channels/*/typing".to_owned(),
            action: EndpointRuleAction::Drop,
        });
    }

    #[test]
    fn typing_detour_does_not_call_orig_when_dropped_request_callback_panics() {
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn mock_orig(_fut_ptr: *mut u8, _waker_ctx: *mut u8) -> u8 {
            ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
            1
        }

        unsafe extern "C" fn mock_drop(_ptr: *mut u8) {
            DROP_CALLS.fetch_add(1, Ordering::AcqRel);
        }

        unsafe extern "C" fn mock_dealloc(ptr: *mut u8, size: usize, align: usize) {
            DEALLOC_CALLS.fetch_add(1, Ordering::AcqRel);
            let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
            unsafe { std::alloc::dealloc(ptr, layout) };
        }

        ORIG_CALLS.store(0, Ordering::Release);
        DROP_CALLS.store(0, Ordering::Release);
        DEALLOC_CALLS.store(0, Ordering::Release);
        ORIG_HTTP_TYPING_POLL.store(mock_orig as *const () as usize, Ordering::Release);
        TYPING_DEALLOC_FN.store(mock_dealloc as *const () as usize, Ordering::Release);
        install_typing_drop_rule();
        set_dropped_request_callback(|_, _| {
            panic!("simulated UI callback panic");
        });

        let vtable: [usize; 3] = [mock_drop as *const () as usize, 64, 8];
        let layout = std::alloc::Layout::from_size_align(64, 8).unwrap();
        let inner = unsafe { std::alloc::alloc_zeroed(layout) };
        let mut fut = [0u64; 8];
        fut[0] = inner as u64;
        fut[1] = vtable.as_ptr() as u64;
        fut[2] = 12345;
        fut[4] = TYPING_FUTURE_STATE_UNPOLLED as u64;

        let poll_res =
            unsafe { http_typing_poll_detour(fut.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };

        assert_eq!(poll_res, POLL_READY_U8);
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(fut[4] as u8, TYPING_FUTURE_STATE_COMPLETED);
        assert_eq!(suppressed_endpoint_count(), 1);
    }

    #[test]
    fn typing_detour_does_not_call_orig_when_dealloc_panics() {
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn mock_orig(_fut_ptr: *mut u8, _waker_ctx: *mut u8) -> u8 {
            ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
            1
        }

        unsafe extern "C" fn mock_drop(_ptr: *mut u8) {
            DROP_CALLS.fetch_add(1, Ordering::AcqRel);
        }

        unsafe extern "C-unwind" fn panicking_dealloc(ptr: *mut u8, size: usize, align: usize) {
            DEALLOC_CALLS.fetch_add(1, Ordering::AcqRel);
            let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
            unsafe { std::alloc::dealloc(ptr, layout) };
            panic!("simulated dealloc panic");
        }

        ORIG_CALLS.store(0, Ordering::Release);
        DROP_CALLS.store(0, Ordering::Release);
        DEALLOC_CALLS.store(0, Ordering::Release);
        ORIG_HTTP_TYPING_POLL.store(mock_orig as *const () as usize, Ordering::Release);
        TYPING_DEALLOC_FN.store(panicking_dealloc as *const () as usize, Ordering::Release);
        install_typing_drop_rule();

        let vtable: [usize; 3] = [mock_drop as *const () as usize, 64, 8];
        let layout = std::alloc::Layout::from_size_align(64, 8).unwrap();
        let inner = unsafe { std::alloc::alloc_zeroed(layout) };
        let mut fut = [0u64; 8];
        fut[0] = inner as u64;
        fut[1] = vtable.as_ptr() as u64;
        fut[2] = 67890;
        fut[4] = TYPING_FUTURE_STATE_UNPOLLED as u64;

        let poll_res =
            unsafe { http_typing_poll_detour(fut.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };

        assert_eq!(poll_res, POLL_READY_U8);
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(fut[4] as u8, TYPING_FUTURE_STATE_COMPLETED);
        assert_eq!(suppressed_endpoint_count(), 1);
    }

    #[test]
    fn try_suppress_typing_future_guards_null_inner_ptr_and_invalid_align() {
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn mock_drop(_ptr: *mut u8) {
            DROP_CALLS.fetch_add(1, Ordering::AcqRel);
        }

        unsafe extern "C" fn mock_dealloc(_ptr: *mut u8, _size: usize, _align: usize) {
            DEALLOC_CALLS.fetch_add(1, Ordering::AcqRel);
        }

        DROP_CALLS.store(0, Ordering::Release);
        DEALLOC_CALLS.store(0, Ordering::Release);
        TYPING_DEALLOC_FN.store(mock_dealloc as *const () as usize, Ordering::Release);
        install_typing_drop_rule();

        // Case 1: null inner_ptr must skip both drop_fn and explicit_dealloc.
        let valid_vtable: [usize; 3] = [mock_drop as *const () as usize, 64, 8];
        let mut fut_null = [0u64; 8];
        fut_null[0] = 0;
        fut_null[1] = valid_vtable.as_ptr() as u64;
        fut_null[2] = 101;
        fut_null[4] = TYPING_FUTURE_STATE_UNPOLLED as u64;

        assert!(unsafe { try_suppress_typing_future(fut_null.as_mut_ptr() as *mut u8) });
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(fut_null[4] as u8, TYPING_FUTURE_STATE_COMPLETED);

        // Case 2: non-power-of-two alignments (0 and 3) must skip explicit_dealloc.
        for bad_align in [0usize, 3usize] {
            let bad_vtable: [usize; 3] = [mock_drop as *const () as usize, 64, bad_align];
            let mut dummy_inner = [0u8; 64];
            let mut fut_bad_align = [0u64; 8];
            fut_bad_align[0] = dummy_inner.as_mut_ptr() as u64;
            fut_bad_align[1] = bad_vtable.as_ptr() as u64;
            fut_bad_align[2] = 202;
            fut_bad_align[4] = TYPING_FUTURE_STATE_UNPOLLED as u64;

            assert!(unsafe { try_suppress_typing_future(fut_bad_align.as_mut_ptr() as *mut u8) });
            assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 0);
            assert_eq!(fut_bad_align[4] as u8, TYPING_FUTURE_STATE_COMPLETED);
        }
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 2);
    }

    #[test]
    fn cert_verify_hook_calls_orig_once_when_post_call_pin_check_panics() {
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "system" fn mock_orig(
            _policy_oid: PCSTR,
            _chain_context: *const CERT_CHAIN_CONTEXT,
            _policy_para: *const CERT_CHAIN_POLICY_PARA,
            policy_status: *mut CERT_CHAIN_POLICY_STATUS,
        ) -> BOOL {
            ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
            if !policy_status.is_null() {
                unsafe {
                    (*policy_status).dwError = CERT_E_UNTRUSTEDROOT;
                }
            }
            TRUE
        }

        ORIG_CALLS.store(0, Ordering::Release);
        ORIG_CERT_VERIFY_POLICY.store(mock_orig as *const () as usize, Ordering::Release);
        set_pinned_loopback_ca_thumbprint(Some([0xAB; 32]));
        FORCE_CERT_VERIFY_POST_PANIC.store(true, Ordering::Release);

        let mut status = CERT_CHAIN_POLICY_STATUS::default();
        let ret = unsafe {
            hook_cert_verify_certificate_chain_policy(
                PCSTR(CERT_CHAIN_POLICY_SSL_ID as *const u8),
                std::ptr::null(),
                std::ptr::null(),
                &mut status,
            )
        };

        assert_eq!(ret, TRUE);
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(status.dwError, CERT_E_UNTRUSTEDROOT);
    }

    #[test]
    fn typing_detour_calls_orig_once_without_a_drop_rule() {
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn mock_orig_passthrough(_fut_ptr: *mut u8, _waker_ctx: *mut u8) -> u8 {
            ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
            1
        }

        // Normal passthrough when no drop rule is active.
        clear_all_endpoint_rules();
        ORIG_CALLS.store(0, Ordering::Release);
        ORIG_HTTP_TYPING_POLL.store(mock_orig_passthrough as *const () as usize, Ordering::Release);
        let mut fut = [0u64; 8];
        let res =
            unsafe { http_typing_poll_detour(fut.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };
        assert_eq!(res, 1);
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 1);
    }

    #[test]
    fn cert_verify_hook_preserves_normal_passthrough_and_pinned_loopback_override() {
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "system" fn mock_orig_untrusted(
            _policy_oid: PCSTR,
            _chain_context: *const CERT_CHAIN_CONTEXT,
            _policy_para: *const CERT_CHAIN_POLICY_PARA,
            policy_status: *mut CERT_CHAIN_POLICY_STATUS,
        ) -> BOOL {
            ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
            if !policy_status.is_null() {
                unsafe {
                    (*policy_status).dwError = CERT_E_UNTRUSTEDROOT;
                    (*policy_status).lChainIndex = 0;
                    (*policy_status).lElementIndex = 0;
                }
            }
            TRUE
        }

        // Without matching pin/chain, returns orig's status unchanged.
        ORIG_CALLS.store(0, Ordering::Release);
        ORIG_CERT_VERIFY_POLICY.store(mock_orig_untrusted as *const () as usize, Ordering::Release);
        set_pinned_loopback_ca_thumbprint(None);
        let mut status = CERT_CHAIN_POLICY_STATUS::default();
        let ret = unsafe {
            hook_cert_verify_certificate_chain_policy(
                PCSTR(CERT_CHAIN_POLICY_SSL_ID as *const u8),
                std::ptr::null(),
                std::ptr::null(),
                &mut status,
            )
        };
        assert_eq!(ret, TRUE);
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(status.dwError, CERT_E_UNTRUSTEDROOT);
    }

    #[test]
    fn typing_detour_catches_unwinding_drop_fn_without_aborting() {
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        static ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DROP_CALLS: AtomicUsize = AtomicUsize::new(0);
        static DEALLOC_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn mock_orig(_fut_ptr: *mut u8, _waker_ctx: *mut u8) -> u8 {
            ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
            1
        }

        unsafe extern "C-unwind" fn panicking_drop(_ptr: *mut u8) {
            DROP_CALLS.fetch_add(1, Ordering::AcqRel);
            panic!("simulated foreign drop unwind");
        }

        unsafe extern "C" fn mock_dealloc(ptr: *mut u8, size: usize, align: usize) {
            DEALLOC_CALLS.fetch_add(1, Ordering::AcqRel);
            let layout = std::alloc::Layout::from_size_align(size, align).unwrap();
            unsafe { std::alloc::dealloc(ptr, layout) };
        }

        ORIG_CALLS.store(0, Ordering::Release);
        DROP_CALLS.store(0, Ordering::Release);
        DEALLOC_CALLS.store(0, Ordering::Release);
        ORIG_HTTP_TYPING_POLL.store(mock_orig as *const () as usize, Ordering::Release);
        TYPING_DEALLOC_FN.store(mock_dealloc as *const () as usize, Ordering::Release);
        install_typing_drop_rule();

        let vtable: [usize; 3] = [panicking_drop as *const () as usize, 64, 8];
        let layout = std::alloc::Layout::from_size_align(64, 8).unwrap();
        let inner = unsafe { std::alloc::alloc_zeroed(layout) };
        let mut fut = [0u64; 8];
        fut[0] = inner as u64;
        fut[1] = vtable.as_ptr() as u64;
        fut[2] = 54321;
        fut[4] = TYPING_FUTURE_STATE_UNPOLLED as u64;

        let poll_res =
            unsafe { http_typing_poll_detour(fut.as_mut_ptr() as *mut u8, std::ptr::null_mut()) };

        assert_eq!(poll_res, POLL_READY_U8);
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 0);
        assert_eq!(DROP_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(DEALLOC_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(fut[4] as u8, TYPING_FUTURE_STATE_COMPLETED);
        assert_eq!(suppressed_endpoint_count(), 1);
    }

    #[test]
    fn extract_ssl_server_name_rejects_undersized_structs_and_accepts_valid_structs() {
        let mut wide_host: Vec<u16> = "discord.com".encode_utf16().collect();
        wide_host.push(0);

        let mut extra = SslExtraCertChainPolicyPara {
            cb_size: std::mem::size_of::<SslExtraCertChainPolicyPara>() as u32,
            dw_auth_type: 2,
            fdw_checks: 0,
            pwsz_server_name: PCWSTR(wide_host.as_ptr()),
        };

        let mut para = CERT_CHAIN_POLICY_PARA {
            cbSize: std::mem::size_of::<CERT_CHAIN_POLICY_PARA>() as u32,
            dwFlags: Default::default(),
            pvExtraPolicyPara: (&mut extra as *mut SslExtraCertChainPolicyPara) as *mut c_void,
        };

        // Valid structs extract the server name.
        assert_eq!(
            unsafe { extract_ssl_server_name(&para) }.as_deref(),
            Some("discord.com")
        );

        // Undersized CERT_CHAIN_POLICY_PARA.cbSize returns None.
        para.cbSize = (std::mem::size_of::<CERT_CHAIN_POLICY_PARA>() - 1) as u32;
        assert_eq!(unsafe { extract_ssl_server_name(&para) }, None);

        para.cbSize = 0;
        assert_eq!(unsafe { extract_ssl_server_name(&para) }, None);

        // Restore valid outer cbSize; undersized SslExtraCertChainPolicyPara.cb_size returns None.
        para.cbSize = std::mem::size_of::<CERT_CHAIN_POLICY_PARA>() as u32;
        extra.cb_size = (std::mem::size_of::<SslExtraCertChainPolicyPara>() - 1) as u32;
        para.pvExtraPolicyPara = (&mut extra as *mut SslExtraCertChainPolicyPara) as *mut c_void;
        assert_eq!(unsafe { extract_ssl_server_name(&para) }, None);

        extra.cb_size = 0;
        para.pvExtraPolicyPara = (&mut extra as *mut SslExtraCertChainPolicyPara) as *mut c_void;
        assert_eq!(unsafe { extract_ssl_server_name(&para) }, None);
    }

    #[test]
    fn http_poll_hooks_install_resets_statics_on_failure() {
        let _detour_lock = crate::detour::DETOUR_INSTALL_TEST_LOCK.lock();
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        let page = crate::detour::TestTargetPage::new_nops();

        // Failure on the first (client) detour resets ORIG_HTTP_CLIENT_POLL.
        {
            let _fail = crate::detour::DetourInstallFailureGuard::fail_after(0);
            let res = unsafe {
                HttpPollHooks::install(0, Some(page.va(0) as u64), Some(page.va(64) as u64))
            };
            assert!(res.is_err());
            assert_eq!(ORIG_HTTP_CLIENT_POLL.load(Ordering::Acquire), 0);
            assert_eq!(ORIG_HTTP_RESPONSE_POLL.load(Ordering::Acquire), 0);
        }

        // Partial failure on the second (response) detour unpatches client_detour and resets both statics.
        {
            let _fail = crate::detour::DetourInstallFailureGuard::fail_after(1);
            let res = unsafe {
                HttpPollHooks::install(0, Some(page.va(0) as u64), Some(page.va(64) as u64))
            };
            assert!(res.is_err());
            assert_eq!(ORIG_HTTP_CLIENT_POLL.load(Ordering::Acquire), 0);
            assert_eq!(ORIG_HTTP_RESPONSE_POLL.load(Ordering::Acquire), 0);
            assert_eq!(
                page.bytes(0, crate::detour::ABS_JMP_LEN),
                &[0x90u8; crate::detour::ABS_JMP_LEN]
            );
        }
    }

    #[test]
    fn http_typing_poll_hook_install_at_va_resets_statics_on_failure() {
        let _detour_lock = crate::detour::DETOUR_INSTALL_TEST_LOCK.lock();
        let _lock = NET_TEST_LOCK.lock();
        let _reset = NetTestResetGuard;

        let page = crate::detour::TestTargetPage::new_nops();
        let _fail = crate::detour::DetourInstallFailureGuard::fail_after(0);

        let res = unsafe { HttpTypingPollHook::install_at_va(page.va(0), Some(page.va(128))) };
        assert!(res.is_err());
        assert_eq!(ORIG_HTTP_TYPING_POLL.load(Ordering::Acquire), 0);
        assert_eq!(TYPING_DEALLOC_FN.load(Ordering::Acquire), 0);
    }
}
