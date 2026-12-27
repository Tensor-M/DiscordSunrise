use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use parking_lot::RwLock;
use sunrise_abi::{
    LocatorTable, OFF_ITEM_ID, OFF_MESSAGE_ID, OFF_MESSAGE_SIZE, OFF_MESSAGE_TYPE, OFF_TIMELINE_CHANNEL,
    OFF_TIMELINE_DUE, RVA_CLIENT_NOW, RVA_MESSAGE_DROP, RVA_MESSAGE_FROM_JSON,
    RVA_MESSAGE_SLICES, RVA_REMOVE_MESSAGE, RVA_TIMELINE_ROWS, RVA_TIMELINE_UPDATE,
};

use crate::chat_commands::{call_target, decode, single};
use crate::chat_reply::functions_with_texts;
use crate::detour::load_trampoline;
use crate::pe::PeImage;
use crate::solver::TextXrefIndex;
use crate::removed_messages::solve_remove_message;
use crate::timeline::{
    solve_message_size, solve_timeline, solve_timeline_clock, solve_timeline_update,
};

const READING_FAILED: &[u8] = b"bot message didn't parse";
const NOT_A_MESSAGE: u32 = 2;
const MAX_READER_LEN: u32 = 0x80;
const MAX_ARGS: usize = 8;
const MAX_JSON_LEN: usize = 1024 * 1024;

type FnMessageFromJson =
    unsafe extern "C" fn(message: *mut u8, json: *const u8, len: usize) -> *mut u8;
type LoadedMessageCallback = Arc<dyn Fn(&str) + Send + Sync>;

static ORIG_MESSAGE_FROM_JSON: AtomicUsize = AtomicUsize::new(0);
static ON_LOADED_MESSAGE: RwLock<Option<LoadedMessageCallback>> = RwLock::new(None);

pub fn set_loaded_message_callback(callback: impl Fn(&str) + Send + Sync + 'static) {
    *ON_LOADED_MESSAGE.write() = Some(Arc::new(callback));
}

pub fn message_from_json_hook_target() -> usize {
    message_from_json_detour as *const () as usize
}

pub fn install_message_from_json_orig(orig: usize) {
    ORIG_MESSAGE_FROM_JSON.store(orig, Ordering::Release);
}

pub(crate) unsafe fn read_message(message: *mut u8, json: &str) -> bool {
    let Some(orig) = (unsafe { load_trampoline::<FnMessageFromJson>(&ORIG_MESSAGE_FROM_JSON) })
    else {
        return false;
    };
    unsafe {
        orig(message, json.as_ptr(), json.len());
        !message.is_null() && message.cast::<u32>().read_unaligned() != NOT_A_MESSAGE
    }
}

unsafe extern "C" fn message_from_json_detour(
    message: *mut u8,
    json: *const u8,
    len: usize,
) -> *mut u8 {
    sunrise_abi::ffi_guard!(
        "message_from_json_detour",
        {
            let Some(orig) =
                (unsafe { load_trampoline::<FnMessageFromJson>(&ORIG_MESSAGE_FROM_JSON) })
            else {
                return message;
            };
            let answer = unsafe { orig(message, json, len) };
            let _ = catch_unwind(AssertUnwindSafe(|| {
                if message.is_null() || json.is_null() || len > MAX_JSON_LEN {
                    return;
                }
                let is_message =
                    unsafe { message.cast::<u32>().read_unaligned() } != NOT_A_MESSAGE;
                if !is_message {
                    return;
                }
                let json = unsafe { std::slice::from_raw_parts(json, len) };
                let callback = ON_LOADED_MESSAGE.read().clone();
                if let (Some(callback), Ok(json)) = (callback, std::str::from_utf8(json)) {
                    callback(json);
                }
            }));
            answer
        },
        fallback => message
    )
}

pub(crate) fn insert_messages(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    table: &mut LocatorTable,
) {
    let Some(message_from_json) = solve_message_from_json(pe, xref_index) else {
        return;
    };
    table.rvas.insert(RVA_MESSAGE_FROM_JSON.to_owned(), message_from_json.into());
    let timeline = table
        .offset(OFF_MESSAGE_TYPE)
        .zip(table.offset(OFF_ITEM_ID))
        .and_then(|(type_off, item_id_off)| solve_timeline(pe, type_off, item_id_off));
    let Some(timeline) = timeline else {
        return;
    };
    let Some(message_size) =
        solve_message_size(pe, xref_index, message_from_json, timeline.message_id_off)
    else {
        return;
    };
    let update = solve_timeline_update(pe, xref_index, timeline.rows);
    let clock = update.and_then(|update| solve_timeline_clock(pe, update));
    for (key, rva) in [
        (RVA_TIMELINE_ROWS, Some(timeline.rows)),
        (RVA_MESSAGE_SLICES, Some(timeline.slices)),
        (RVA_MESSAGE_DROP, Some(timeline.drop_message)),
        (RVA_TIMELINE_UPDATE, update),
        (RVA_CLIENT_NOW, clock.map(|clock| clock.now)),
        (RVA_REMOVE_MESSAGE, solve_remove_message(pe)),
    ] {
        if let Some(rva) = rva {
            table.rvas.insert(key.to_owned(), rva.into());
        }
    }
    for (key, off) in [
        (OFF_TIMELINE_CHANNEL, timeline.channel_off),
        (OFF_MESSAGE_ID, timeline.message_id_off),
        (OFF_MESSAGE_SIZE, message_size),
    ] {
        table.struct_offsets.insert(key.to_owned(), off);
    }
    if let Some(clock) = clock {
        table.struct_offsets.insert(OFF_TIMELINE_DUE.to_owned(), clock.due_off);
    }
}

fn solve_message_from_json(pe: &PeImage, xref_index: &TextXrefIndex) -> Option<u32> {
    let [functions] = functions_with_texts(pe, xref_index, [READING_FAILED]);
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

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;
    use std::sync::atomic::AtomicBool;

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static CALLBACK_CALLED: AtomicBool = AtomicBool::new(false);

    unsafe extern "C" fn mock_message_returns_sentinel(
        _message: *mut u8,
        _json: *const u8,
        _len: usize,
    ) -> *mut u8 {
        0x3000 as *mut u8
    }

    #[test]
    fn detour_returns_message_and_read_message_returns_false_when_trampoline_is_zero() {
        let _guard = TEST_LOCK.lock();
        install_message_from_json_orig(0);
        CALLBACK_CALLED.store(false, Ordering::SeqCst);
        set_loaded_message_callback(|_| {
            CALLBACK_CALLED.store(true, Ordering::SeqCst);
        });

        let mut tag = 0u32;
        let msg_ptr = (&raw mut tag).cast::<u8>();
        let json = b"{\"id\":\"1\"}";

        let res = unsafe { message_from_json_detour(msg_ptr, json.as_ptr(), json.len()) };
        assert_eq!(res, msg_ptr);
        assert!(!unsafe { read_message(msg_ptr, "{\"id\":\"1\"}") });
        assert!(!CALLBACK_CALLED.load(Ordering::SeqCst));
    }

    #[test]
    fn detour_skips_reading_null_message_and_returns_trampoline_result() {
        let _guard = TEST_LOCK.lock();
        install_message_from_json_orig(mock_message_returns_sentinel as *const () as usize);
        CALLBACK_CALLED.store(false, Ordering::SeqCst);
        set_loaded_message_callback(|_| {
            CALLBACK_CALLED.store(true, Ordering::SeqCst);
        });

        let json = b"{\"id\":\"1\"}";
        let res =
            unsafe { message_from_json_detour(std::ptr::null_mut(), json.as_ptr(), json.len()) };
        assert_eq!(res, 0x3000 as *mut u8);
        assert!(!CALLBACK_CALLED.load(Ordering::SeqCst));

        install_message_from_json_orig(0);
    }
}
