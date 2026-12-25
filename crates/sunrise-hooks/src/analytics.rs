use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::chat_commands::{decode, single};
use crate::detour::InlineDetour;
use crate::error::HooksError;
use crate::pe::PeImage;
use crate::telemetry_guard::{is_telemetry_guard_enabled, record_analytics_block};
use crate::veh::register_patched_prologue;

const NOT_STARTED: u8 = 0;
const DONE: u64 = u64::MAX;
const PENDING: u64 = u64::MAX - 1;
const PROLOGUE_LEN: usize = 24;
const VTABLE_POLL_OFF: u32 = 0x18;
pub(crate) const HOOK_ID: u32 = 70;
pub(crate) const HOOK_NAME: &str = "telemetry_choke_points";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnalyticsSend {
    pub poll: u64,
    pub state_off: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Answer {
    Flag,
    Words(u32),
}

pub(crate) fn solve_send(
    pe: &PeImage,
    functions: &[u32],
    answer: Answer,
    pointers_to: &FxHashMap<u32, Vec<u32>>,
) -> Option<AnalyticsSend> {
    single(functions.iter().filter_map(|&rva| {
        let f = pe.find_function(rva).filter(|f| f.begin_rva == rva)?;
        let state_off = read_send(&decode(pe, f), answer)?;
        pointers_to
            .get(&rva)?
            .iter()
            .any(|&slot| is_future_vtable(pe, slot, state_off))
            .then_some(AnalyticsSend {
                poll: rva.into(),
                state_off,
            })
    }))
}

fn is_future_vtable(pe: &PeImage, slot: u32, state_off: usize) -> bool {
    let Some(vtable) = slot.checked_sub(VTABLE_POLL_OFF) else {
        return false;
    };
    let word = |at: u32| pe.read_u64_rva(vtable + at * 8);
    let has_drop = word(0)
        .and_then(|va| pe.va_to_rva(va))
        .is_some_and(|rva| pe.text.contains_rva(rva));
    let size = (state_off as u64 + 1).next_multiple_of(8);
    has_drop && word(1) == Some(size) && word(2) == Some(8)
}

fn read_send(code: &[Instruction], answer: Answer) -> Option<usize> {
    let future = match answer {
        Answer::Flag => Register::RCX,
        Answer::Words(_) => Register::RDX,
    };
    let start = &code[..code.len().min(PROLOGUE_LEN)];
    let state_off = start.iter().find_map(|i| {
        (i.mnemonic() == Mnemonic::Movzx
            && i.op1_kind() == OpKind::Memory
            && i.memory_size().size() == 1
            && i.memory_base() == future
            && i.memory_index() == Register::None)
            .then(|| i.memory_displacement64() as usize)
    })?;
    let answers = match answer {
        Answer::Flag => code.windows(2).any(|pair| {
            pair[0].mnemonic() == Mnemonic::Cmp
                && is_immediate(&pair[0])
                && pair[0].immediate(1) as u32 == PENDING as u32
                && pair[1].mnemonic() == Mnemonic::Sete
                && pair[1].op0_register() == Register::AL
        }),
        Answer::Words(count) => {
            let out = start.iter().find_map(|i| {
                (i.mnemonic() == Mnemonic::Mov
                    && i.op1_kind() == OpKind::Register
                    && i.op1_register() == Register::RCX
                    && i.op0_kind() == OpKind::Register)
                    .then(|| i.op0_register())
            })?;
            writes(code, out, 0, |i| {
                is_immediate(i) && i.immediate(1) == PENDING
            }) && (0..count).all(|word| {
                writes(code, out, word * 8, |i| {
                    i.op1_kind() == OpKind::Register && can_be_done(code, i.op1_register())
                })
            })
        }
    };
    answers.then_some(state_off)
}

fn is_immediate(i: &Instruction) -> bool {
    matches!(
        i.op1_kind(),
        OpKind::Immediate32to64 | OpKind::Immediate8to32 | OpKind::Immediate8to64
    )
}

fn writes(
    code: &[Instruction],
    base: Register,
    off: u32,
    is_value: impl Fn(&Instruction) -> bool,
) -> bool {
    code.iter().any(|i| {
        i.mnemonic() == Mnemonic::Mov
            && i.op0_kind() == OpKind::Memory
            && i.memory_base() == base
            && i.memory_index() == Register::None
            && i.memory_displacement64() == u64::from(off)
            && i.memory_size().size() == 8
            && is_value(i)
    })
}

fn can_be_done(code: &[Instruction], register: Register) -> bool {
    code.iter().any(|i| {
        i.mnemonic() == Mnemonic::Mov
            && i.op0_kind() == OpKind::Register
            && i.op0_register() == register
            && is_immediate(i)
            && i.immediate(1) == DONE
    })
}

struct Blocked {
    request: &'static str,
    original: AtomicUsize,
    state_off: AtomicUsize,
}

impl Blocked {
    const fn new(request: &'static str) -> Self {
        Self {
            request,
            original: AtomicUsize::new(0),
            state_off: AtomicUsize::new(0),
        }
    }

    unsafe fn let_through(&self, future: *const u8) -> Option<usize> {
        if future.is_null() {
            return None;
        }
        let original = self.original.load(Ordering::Acquire);
        let state_off = self.state_off.load(Ordering::Acquire);
        let is_new = unsafe { *future.add(state_off) } == NOT_STARTED;
        if original != 0 && !(is_new && is_telemetry_guard_enabled()) {
            return Some(original);
        }
        record_analytics_block(self.request);
        None
    }
}

static SCIENCE: Blocked = Blocked::new("POST /science");
static CLIENT_TELEMETRY: Blocked = Blocked::new("POST /beaker");
static METRICS: Blocked = Blocked::new("POST /metrics/v2");

type SendFn = unsafe extern "C" fn(out: *mut u64, future: *mut u8, cx: *mut u8) -> *mut u64;
type SendMetricsFn = unsafe extern "C" fn(future: *mut u8, cx: *mut u8) -> u8;

unsafe extern "C" fn science_detour(out: *mut u64, future: *mut u8, cx: *mut u8) -> *mut u64 {
    sunrise_abi::ffi_guard!(
        "science_detour",
        {
            match unsafe { SCIENCE.let_through(future) } {
                Some(original) => unsafe {
                    std::mem::transmute::<usize, SendFn>(original)(out, future, cx)
                },
                None => {
                    if !out.is_null() {
                        unsafe { out.cast::<[u64; 2]>().write_unaligned([DONE; 2]) };
                    }
                    out
                }
            }
        },
        fallback => {
            if !out.is_null() {
                unsafe { out.cast::<[u64; 2]>().write_unaligned([DONE; 2]) };
            }
            out
        }
    )
}

unsafe extern "C" fn client_telemetry_detour(
    out: *mut u64,
    future: *mut u8,
    cx: *mut u8,
) -> *mut u64 {
    sunrise_abi::ffi_guard!(
        "client_telemetry_detour",
        {
            match unsafe { CLIENT_TELEMETRY.let_through(future) } {
                Some(original) => unsafe {
                    std::mem::transmute::<usize, SendFn>(original)(out, future, cx)
                },
                None => {
                    if !out.is_null() {
                        unsafe { out.write_unaligned(DONE) };
                    }
                    out
                }
            }
        },
        fallback => {
            if !out.is_null() {
                unsafe { out.write_unaligned(DONE) };
            }
            out
        }
    )
}

unsafe extern "C" fn metrics_detour(future: *mut u8, cx: *mut u8) -> u8 {
    sunrise_abi::ffi_guard!(
        "metrics_detour",
        {
            match unsafe { METRICS.let_through(future) } {
                Some(original) => unsafe {
                    std::mem::transmute::<usize, SendMetricsFn>(original)(future, cx)
                },
                None => 0,
            }
        },
        fallback => 0
    )
}

pub fn unblocked_analytics() -> Vec<&'static str> {
    [&SCIENCE, &CLIENT_TELEMETRY, &METRICS]
        .into_iter()
        .filter(|blocked| blocked.original.load(Ordering::Acquire) == 0)
        .map(|blocked| blocked.request)
        .collect()
}

pub struct AnalyticsBlock {
    detours: Vec<(InlineDetour, &'static Blocked)>,
}

impl AnalyticsBlock {
    pub unsafe fn install(
        module_base: usize,
        science: Option<AnalyticsSend>,
        client_telemetry: Option<AnalyticsSend>,
        metrics: Option<AnalyticsSend>,
    ) -> Self {
        let mut detours = Vec::new();
        for (send, blocked, detour_va) in [
            (science, &SCIENCE, science_detour as *const () as usize),
            (
                client_telemetry,
                &CLIENT_TELEMETRY,
                client_telemetry_detour as *const () as usize,
            ),
            (metrics, &METRICS, metrics_detour as *const () as usize),
        ] {
            let Some(send) = send else { continue };
            let target_va = module_base.wrapping_add(send.poll as usize);
            match unsafe { Self::block(target_va, send.state_off, blocked, detour_va) } {
                Ok(detour) => detours.push((detour, blocked)),
                Err(err) => {
                    tracing::warn!(request = blocked.request, %err, "analytics are not blocked");
                }
            }
        }
        Self { detours }
    }

    unsafe fn block(
        target_va: usize,
        state_off: usize,
        blocked: &'static Blocked,
        detour_va: usize,
    ) -> Result<InlineDetour, HooksError> {
        let detour = unsafe { InlineDetour::new(target_va, detour_va)? };
        blocked.state_off.store(state_off, Ordering::Release);
        blocked
            .original
            .store(detour.trampoline_va(), Ordering::Release);
        if let Err(err) = detour.install() {
            blocked.original.store(0, Ordering::Release);
            return Err(err);
        }
        let _ = register_patched_prologue(target_va, detour.stolen_len(), HOOK_ID, HOOK_NAME);
        Ok(detour)
    }

    pub fn len(&self) -> usize {
        self.detours.len()
    }

    pub fn is_empty(&self) -> bool {
        self.detours.is_empty()
    }
}

impl Drop for AnalyticsBlock {
    fn drop(&mut self) {
        for (detour, blocked) in self.detours.drain(..) {
            let _ = detour.remove();
            blocked.original.store(0, Ordering::Release);
        }
    }
}

#[cfg(test)]
mod tests {
    use iced_x86::{Decoder, DecoderOptions};

    use super::*;

    const MOV_RSI_RCX: &[u8] = &[0x48, 0x89, 0xCE];
    const READ_STATE_RDX: &[u8] = &[0x0F, 0xB6, 0x82, 0x88, 0x05, 0x00, 0x00];
    const READ_STATE_RCX: &[u8] = &[0x0F, 0xB6, 0x81, 0x38, 0x03, 0x00, 0x00];
    const WRITE_PENDING: &[u8] = &[0x48, 0xC7, 0x06, 0xFE, 0xFF, 0xFF, 0xFF];
    const MOV_R15_DONE: &[u8] = &[0x49, 0xC7, 0xC7, 0xFF, 0xFF, 0xFF, 0xFF];
    const MOV_R15_ZERO: &[u8] = &[0x49, 0xC7, 0xC7, 0x00, 0x00, 0x00, 0x00];
    const MOV_RBX_DONE: &[u8] = &[0x48, 0xC7, 0xC3, 0xFF, 0xFF, 0xFF, 0xFF];
    const WRITE_R15: &[u8] = &[0x4C, 0x89, 0x3E];
    const WRITE_RBX_SECOND: &[u8] = &[0x48, 0x89, 0x5E, 0x08];
    const IS_PENDING: &[u8] = &[0x41, 0x83, 0xFE, 0xFE];
    const SETE_AL: &[u8] = &[0x0F, 0x94, 0xC0];
    const SETNE_AL: &[u8] = &[0x0F, 0x95, 0xC0];

    fn read(parts: &[&[u8]], answer: Answer) -> Option<usize> {
        let code: Vec<Instruction> = Decoder::with_ip(64, &parts.concat(), 0, DecoderOptions::NONE)
            .into_iter()
            .collect();
        read_send(&code, answer)
    }

    #[test]
    fn a_send_is_found_only_if_it_answers_the_way_the_block_does() {
        let science = [
            MOV_RSI_RCX,
            READ_STATE_RDX,
            WRITE_PENDING,
            MOV_R15_DONE,
            MOV_RBX_DONE,
            WRITE_R15,
            WRITE_RBX_SECOND,
        ];
        assert_eq!(read(&science, Answer::Words(2)), Some(0x588));
        assert_eq!(read(&science, Answer::Flag), None);
        for missing in 0..science.len() {
            let mut parts = science.to_vec();
            parts.remove(missing);
            assert_eq!(read(&parts, Answer::Words(2)), None, "without part {missing}");
        }
        let mut other_done = science;
        other_done[3] = MOV_R15_ZERO;
        assert_eq!(read(&other_done, Answer::Words(2)), None);
        assert_eq!(read(&science[..6], Answer::Words(1)), Some(0x588));

        let metrics = [READ_STATE_RCX, IS_PENDING, SETE_AL];
        assert_eq!(read(&metrics, Answer::Flag), Some(0x338));
        assert_eq!(read(&metrics, Answer::Words(1)), None);
        assert_eq!(read(&[READ_STATE_RCX, IS_PENDING, SETNE_AL], Answer::Flag), None);
    }

    static ANALYTICS_ORIG_CALLS: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "C" fn dummy_send_orig(
        out: *mut u64,
        _future: *mut u8,
        _cx: *mut u8,
    ) -> *mut u64 {
        ANALYTICS_ORIG_CALLS.fetch_add(1, Ordering::SeqCst);
        out
    }

    unsafe extern "C" fn dummy_metrics_orig(_future: *mut u8, _cx: *mut u8) -> u8 {
        ANALYTICS_ORIG_CALLS.fetch_add(1, Ordering::SeqCst);
        1
    }

    #[test]
    fn null_future_and_out_pointers_are_handled_safely() {
        ANALYTICS_ORIG_CALLS.store(0, Ordering::SeqCst);
        SCIENCE
            .original
            .store(dummy_send_orig as *const () as usize, Ordering::Release);
        SCIENCE.state_off.store(0, Ordering::Release);
        CLIENT_TELEMETRY
            .original
            .store(dummy_send_orig as *const () as usize, Ordering::Release);
        CLIENT_TELEMETRY.state_off.store(0, Ordering::Release);
        METRICS
            .original
            .store(dummy_metrics_orig as *const () as usize, Ordering::Release);
        METRICS.state_off.store(0, Ordering::Release);

        // Blocked::let_through returns None on null future even when original is set
        assert_eq!(unsafe { SCIENCE.let_through(std::ptr::null()) }, None);
        assert_eq!(
            unsafe { CLIENT_TELEMETRY.let_through(std::ptr::null()) },
            None
        );
        assert_eq!(unsafe { METRICS.let_through(std::ptr::null()) }, None);

        // Detours handle null out and null future without dereferencing invalid memory
        assert!(
            unsafe {
                science_detour(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            }
            .is_null()
        );
        assert!(
            unsafe {
                client_telemetry_detour(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            }
            .is_null()
        );
        assert_eq!(
            unsafe { metrics_detour(std::ptr::null_mut(), std::ptr::null_mut()) },
            0
        );

        // Valid out receives DONE when future is null
        let mut science_out = [0u64; 2];
        let returned = unsafe {
            science_detour(
                science_out.as_mut_ptr(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(returned, science_out.as_mut_ptr());
        assert_eq!(science_out, [DONE; 2]);

        let mut telemetry_out = 0u64;
        let returned = unsafe {
            client_telemetry_detour(
                &mut telemetry_out,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(returned, &raw mut telemetry_out);
        assert_eq!(telemetry_out, DONE);

        // Valid NOT_STARTED future with null out does not crash when blocked
        let mut new_future = [NOT_STARTED; 8];
        assert!(
            unsafe {
                science_detour(
                    std::ptr::null_mut(),
                    new_future.as_mut_ptr(),
                    std::ptr::null_mut(),
                )
            }
            .is_null()
        );
        assert!(
            unsafe {
                client_telemetry_detour(
                    std::ptr::null_mut(),
                    new_future.as_mut_ptr(),
                    std::ptr::null_mut(),
                )
            }
            .is_null()
        );
        assert_eq!(ANALYTICS_ORIG_CALLS.load(Ordering::SeqCst), 0);

        SCIENCE.original.store(0, Ordering::Release);
        CLIENT_TELEMETRY.original.store(0, Ordering::Release);
        METRICS.original.store(0, Ordering::Release);
    }
}
