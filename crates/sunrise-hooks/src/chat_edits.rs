//! Finds how Discord saves a message that was edited.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use rustc_hash::FxHashSet;

use crate::chat_commands::{call_target, decode, single};
use crate::pe::PeImage;
use crate::solver::find_direct_callers_batch;

/// The answer for an edit that leaves nothing of the message.
const EDIT_IS_EMPTY: u64 = 0x8000_0000_0000_0002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ChatEdits {
    pub save: u32,
    /// Decides what an edit is: a new text, nothing new, too long.
    pub plan: u32,
    /// Whether the text still has a field to fill in. Then Enter goes there instead.
    pub has_blank: u32,
    /// In the chat's state: which message is being edited. Which entity its box is follows.
    pub edit_off: usize,
}

/// Saving an edit starts like `submit`, with a look for fields that are not filled in.
pub(crate) fn solve_chat_edits(pe: &PeImage, submit: u32, state_off: usize) -> Option<ChatEdits> {
    let checks: Vec<u32> = decode(pe, pe.find_function(submit)?)
        .windows(4)
        .filter_map(|code| checked_call(code))
        .collect();
    let found = find_direct_callers_batch(pe, &checks);
    let pairs: FxHashSet<(u32, u32)> = found
        .into_iter()
        .flat_map(|(check, callers)| callers.into_iter().map(move |caller| (check, caller)))
        .filter(|&(_, caller)| caller != submit)
        .collect();
    single(pairs.into_iter().filter_map(|(has_blank, save)| {
        let code = decode(pe, pe.find_function(save)?);
        let box_off = edit_box(&code, state_off)?;
        let edit_off = box_off.checked_sub(8)?;
        let loads_id = code.iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Register
                && instr.op0_register().size() == 8
                && instr.op1_kind() == OpKind::Memory
                && instr.memory_displacement64() == edit_off as u64
        });
        let is_checked = code
            .windows(4)
            .any(|code| checked_call(code) == Some(has_blank));
        (loads_id && is_checked).then_some(ChatEdits {
            save,
            plan: plan_call(&code)?,
            has_blank,
            edit_off,
        })
    }))
}

/// ```text
/// call check
/// nop
/// test al, al
/// je   ..
/// ```
fn checked_call(code: &[Instruction]) -> Option<u32> {
    let [call, rest @ ..] = code else {
        return None;
    };
    let mut rest = rest.iter().filter(|instr| instr.mnemonic() != Mnemonic::Nop);
    let (test, jump) = (rest.next()?, rest.next()?);
    let is_checked = test.mnemonic() == Mnemonic::Test
        && test.op0_register() == Register::AL
        && matches!(jump.mnemonic(), Mnemonic::Je | Mnemonic::Jne);
    call_target(call).filter(|_| is_checked)
}

/// At the start, with the chat in rcx:
/// ```text
/// mov  state, [rcx+STATE]
/// ..
/// cmp  dword [state+BOX], 0
/// je   ..
/// ```
fn edit_box(code: &[Instruction], state_off: usize) -> Option<usize> {
    let start = &code[..code.len().min(28)];
    let at = start.iter().position(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_kind() == OpKind::Register
            && instr.op1_kind() == OpKind::Memory
            && instr.memory_base() == Register::RCX
            && instr.memory_displacement64() == state_off as u64
    })?;
    let state = start[at].op0_register();
    start[at..].windows(2).find_map(|pair| {
        let is_check = pair[0].mnemonic() == Mnemonic::Cmp
            && pair[0].op0_kind() == OpKind::Memory
            && pair[0].memory_base() == state
            && pair[0].memory_size().size() == 4
            && pair[0].immediate(1) == 0
            && pair[1].mnemonic() == Mnemonic::Je;
        is_check.then(|| pair[0].memory_displacement64() as usize)
    })
}

/// ```text
/// lea  rcx, [answer]
/// movdqu [rsp+20h], text
/// lea  rdx, [store]
/// mov  r8, channel
/// mov  r9, [message]
/// call plan
/// ..
/// mov  .., EDIT_IS_EMPTY
/// ```
fn plan_call(code: &[Instruction]) -> Option<u32> {
    single(code.iter().enumerate().filter_map(|(at, call)| {
        let plan = call_target(call)?;
        let before = &code[at.saturating_sub(8)..at];
        let sets = |register: Register, mnemonic: Mnemonic| {
            before
                .iter()
                .any(|instr| instr.mnemonic() == mnemonic && instr.op0_register() == register)
        };
        let passes_text = before.iter().any(|instr| {
            instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == Register::RSP
                && instr.memory_displacement64() == 0x20
                && instr.memory_size().size() == 16
        });
        let compares = code[at..code.len().min(at + 20)].iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op1_kind() == OpKind::Immediate64
                && instr.immediate64() == EDIT_IS_EMPTY
        });
        let is_plan = passes_text
            && compares
            && sets(Register::RCX, Mnemonic::Lea)
            && sets(Register::RDX, Mnemonic::Lea)
            && sets(Register::R8, Mnemonic::Mov)
            && sets(Register::R9, Mnemonic::Mov);
        is_plan.then_some(plan)
    }))
}
