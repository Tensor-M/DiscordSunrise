use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use iced_x86::{FlowControl, Instruction, Mnemonic, OpKind, Register};
use parking_lot::RwLock;
use sunrise_abi::Snowflake;

use crate::chat_commands::{call_target, decode, single};
use crate::pe::PeImage;
use crate::solver::SectionIndex;
use rustc_hash::FxHashSet;

const MAX_LEN: u32 = 0x100;
const STEPS: usize = 4;

type FnRemoveMessage =
    unsafe extern "C" fn(client: *mut u8, channel_id: u64, message_id: u64) -> usize;
type RemovedMessageCallback = Arc<dyn Fn(Snowflake, Snowflake) + Send + Sync>;

static ORIG_REMOVE_MESSAGE: AtomicUsize = AtomicUsize::new(0);
static ON_REMOVED_MESSAGE: RwLock<Option<RemovedMessageCallback>> = RwLock::new(None);

pub fn set_removed_message_callback(
    callback: impl Fn(Snowflake, Snowflake) + Send + Sync + 'static,
) {
    *ON_REMOVED_MESSAGE.write() = Some(Arc::new(callback));
}

pub fn remove_message_hook_target() -> usize {
    remove_message_detour as *const () as usize
}

pub fn install_remove_message_orig(orig: usize) {
    ORIG_REMOVE_MESSAGE.store(orig, Ordering::Release);
}

unsafe extern "C" fn remove_message_detour(
    client: *mut u8,
    channel_id: u64,
    message_id: u64,
) -> usize {
    sunrise_abi::ffi_guard!(
        "remove_message_detour",
        {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let callback = ON_REMOVED_MESSAGE.read().clone();
                if let Some(callback) = callback {
                    callback(channel_id, message_id);
                }
            }));
            let orig: FnRemoveMessage =
                unsafe { std::mem::transmute(ORIG_REMOVE_MESSAGE.load(Ordering::Acquire)) };
            unsafe { orig(client, channel_id, message_id) }
        },
        fallback => {
            let orig_addr = ORIG_REMOVE_MESSAGE.load(Ordering::Acquire);
            if orig_addr == 0 {
                0
            } else {
                let orig: FnRemoveMessage = unsafe { std::mem::transmute(orig_addr) };
                unsafe { orig(client, channel_id, message_id) }
            }
        }
    )
}

pub(crate) fn solve_remove_message(pe: &PeImage, index: &SectionIndex<'_>) -> Option<u32> {
    let functions: FxHashSet<u32> = index
        .text
        .remove_message_sites()
        .iter()
        .copied()
        .filter_map(|site| Some(pe.find_function(site)?.begin_rva))
        .collect();
    single(functions.into_iter().filter(|&rva| {
        pe.find_function(rva)
            .is_some_and(|f| f.len() <= MAX_LEN && removes_message(&decode(pe, f)))
    }))
}

fn removes_message(code: &[Instruction]) -> bool {
    let is_straight = code.iter().all(|instr| {
        matches!(
            instr.flow_control(),
            FlowControl::Next | FlowControl::Call | FlowControl::Return
        )
    });
    let steps: Vec<&[Instruction]> = code.split(|instr| call_target(instr).is_some()).collect();
    if !is_straight || steps.len() != STEPS + 1 {
        return false;
    }
    let stores = |register| {
        steps[0].iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.op1_kind() == OpKind::Register
                && instr.op1_register() == register
        })
    };
    let has_one_change = steps[0].iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == Register::R8D
            && instr.op1_kind() == OpKind::Immediate32
            && instr.immediate(1) == 1
    });
    let is_not_forced = steps[2].iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Xor
            && instr.op0_register() == Register::R8D
            && instr.op1_register() == Register::R8D
    });
    let tells_kind = steps[3]
        .iter()
        .any(|instr| instr.op1_kind() == OpKind::Immediate64);
    stores(Register::RDX) && stores(Register::R8) && has_one_change && is_not_forced && tells_kind
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    static STEPS_TAKEN: Mutex<Vec<(&str, u64, u64)>> = Mutex::new(Vec::new());

    unsafe extern "C" fn test_remove(_client: *mut u8, channel_id: u64, message_id: u64) -> usize {
        STEPS_TAKEN.lock().push(("removed", channel_id, message_id));
        7
    }

    #[test]
    fn sunrise_hears_of_a_message_before_it_is_gone() {
        install_remove_message_orig(test_remove as *const () as usize);
        set_removed_message_callback(|channel_id, message_id| {
            STEPS_TAKEN.lock().push(("told", channel_id, message_id));
            assert_ne!(message_id, 16, "a mistake in Sunrise");
        });
        for id in [15, 16] {
            assert_eq!(
                unsafe { remove_message_detour(std::ptr::null_mut(), 400, id) },
                7
            );
        }
        let steps = [15, 16].map(|id| [("told", 400, id), ("removed", 400, id)]);
        assert_eq!(*STEPS_TAKEN.lock(), steps.concat());
    }
}
