//! Sees the messages that Discord reads from JSON: pages of a channel's history, its own cache and
//! the gateway. It only looks. Discord gets the message that it read itself.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use parking_lot::RwLock;

use crate::chat_commands::{call_target, decode, single};
use crate::chat_reply::functions_with_texts;
use crate::pe::PeImage;

const READING_FAILED: &[u8] = b"bot message didn't parse";
/// What the first field of the answer is if the JSON was not a message.
const NOT_A_MESSAGE: u32 = 2;
const MAX_READER_LEN: u32 = 0x80;
const MAX_ARGS: usize = 8;
const MAX_JSON_LEN: usize = 1024 * 1024;

type FnMessageFromJson =
    unsafe extern "C" fn(message: *mut u8, json: *const u8, len: usize) -> *mut u8;
type LoadedMessageCallback = Arc<dyn Fn(&str) + Send + Sync>;

static ORIG_MESSAGE_FROM_JSON: AtomicUsize = AtomicUsize::new(0);
static ON_LOADED_MESSAGE: RwLock<Option<LoadedMessageCallback>> = RwLock::new(None);

/// Runs for every message Discord reads, on the thread that reads it.
pub fn set_loaded_message_callback(callback: impl Fn(&str) + Send + Sync + 'static) {
    *ON_LOADED_MESSAGE.write() = Some(Arc::new(callback));
}

pub fn message_from_json_hook_target() -> usize {
    message_from_json_detour as *const () as usize
}

pub fn install_message_from_json_orig(orig: usize) {
    ORIG_MESSAGE_FROM_JSON.store(orig, Ordering::Release);
}

unsafe extern "C" fn message_from_json_detour(
    message: *mut u8,
    json: *const u8,
    len: usize,
) -> *mut u8 {
    let orig = ORIG_MESSAGE_FROM_JSON.load(Ordering::Acquire);
    let orig: FnMessageFromJson = unsafe { std::mem::transmute(orig) };
    let answer = unsafe { orig(message, json, len) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let is_message = unsafe { message.cast::<u32>().read_unaligned() } != NOT_A_MESSAGE;
        if !is_message || json.is_null() || len > MAX_JSON_LEN {
            return;
        }
        let json = unsafe { std::slice::from_raw_parts(json, len) };
        let callback = ON_LOADED_MESSAGE.read().clone();
        if let (Some(callback), Ok(json)) = (callback, std::str::from_utf8(json)) {
            callback(json);
        }
    }));
    answer
}

/// ```text
/// match Message::from_json(json) {
///     Err(err) => log("bot message didn't parse"),
///     ..
/// }
/// ```
pub(crate) fn solve_message_from_json(pe: &PeImage) -> Option<u32> {
    let [functions] = functions_with_texts(pe, [READING_FAILED]);
    let readers = functions.iter().filter_map(|&rva| {
        let code = decode(pe, pe.find_function(rva)?);
        single(
            (0..code.len())
                .filter_map(|at| checked_call(&code, at))
                .filter(|&rva| only_calls_one(pe, rva)),
        )
    });
    single(readers).filter(|_| functions.len() >= 2)
}

/// The function that `code[at]` calls, if its answer is compared with `NOT_A_MESSAGE` next.
fn checked_call(code: &[Instruction], at: usize) -> Option<u32> {
    let called = call_target(&code[at])?;
    let answer = code[at.saturating_sub(MAX_ARGS)..at].iter().rev().find(|instr| {
        instr.op0_kind() == OpKind::Register && instr.op0_register() == Register::RCX
    })?;
    let check = code[at + 1..].iter().find(|instr| instr.mnemonic() != Mnemonic::Nop)?;
    let is_checked = answer.mnemonic() == Mnemonic::Lea
        && check.mnemonic() == Mnemonic::Cmp
        && check.op0_kind() == OpKind::Memory
        && check.op1_kind() == OpKind::Immediate8to32
        && check.immediate(1) == u64::from(NOT_A_MESSAGE)
        && check.memory_base() == answer.memory_base()
        && check.memory_displacement64() == answer.memory_displacement64();
    is_checked.then_some(called)
}

fn only_calls_one(pe: &PeImage, rva: u32) -> bool {
    pe.find_function(rva).is_some_and(|f| {
        f.begin_rva == rva
            && f.len() <= MAX_READER_LEN
            && decode(pe, f).iter().filter_map(call_target).count() == 1
    })
}
