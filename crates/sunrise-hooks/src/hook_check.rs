use std::collections::BTreeMap;

use iced_x86::{
    Decoder, DecoderOptions, FlowControl, Instruction, InstructionInfoFactory, Mnemonic, OpAccess,
    OpKind, Register,
};
use sunrise_abi::LocatorTable;

use crate::detour::ABS_JMP_LEN;
use crate::hook_list::HOOKS;
use crate::pe::PeImage;
use crate::unwind::{Frame, IS_FRAGMENT};

const MAX_LEAF_LEN: u32 = 0x1000;
const FIRST_STACK_ARG: i32 = 0x28;
const CALL_DEPTH: usize = 3;
const PADDING: u8 = 0xCC;
const NO_TIME: u32 = u32::MAX;
const ALL_REGISTERS: u8 = 0xFF;

struct Function {
    begin: u32,
    prologue_end: u32,
    frame: Frame,
    code: Vec<Instruction>,
    room: u32,
}

#[derive(Debug, Clone, Copy, Default)]
struct ArgsRead {
    registers: u8,
    on_stack: u8,
}

impl ArgsRead {
    fn count(self) -> u8 {
        let (whole, floats) = (self.registers & 0xF, self.registers >> 4);
        let is_mixed_up = whole & floats != 0;
        let used = if is_mixed_up { whole } else { whole | floats };
        self.on_stack.max((8 - used.leading_zeros()) as u8)
    }
}

impl Function {
    fn read(pe: &PeImage, rva: u32) -> Result<Self, String> {
        if !pe.text.contains_rva(rva) {
            return Err("it is not code".to_owned());
        }
        let next = pe.next_function(rva).unwrap_or(pe.text.virtual_address + pe.text.virtual_size);
        let (end, frame, prologue) = match pe.find_function(rva) {
            Some(function) if function.begin_rva != rva => {
                return Err(format!("it is inside the function at {:#x}", function.begin_rva));
            }
            Some(function) => {
                let unwind = pe.unwind_info(function).ok_or("its exception data is broken")?;
                if unwind.flags & IS_FRAGMENT != 0 {
                    return Err("it is only a part of a function".to_owned());
                }
                let frame = unwind.frame().ok_or("its exception data is broken")?;
                (function.end_rva, frame, unwind.prologue_len)
            }
            None => (next.min(rva + MAX_LEAF_LEN), Frame::default(), 0),
        };
        let has_entry = pe.find_function(rva).is_some();
        let bytes = pe.slice_rva(rva, (end - rva) as usize).ok_or("it is not in the file")?;
        let mut code = Vec::with_capacity(bytes.len() / 4);
        let mut furthest = rva;
        let decoder = Decoder::with_ip(64, bytes, u64::from(rva), DecoderOptions::NONE);
        for instr in decoder {
            if instr.is_invalid() {
                return Err(format!("unknown instruction at {:#x}", instr.ip()));
            }
            code.push(instr);
            if has_entry {
                continue;
            }
            if let Some(target) = branch_target(&instr).filter(|to| (rva..end).contains(to)) {
                furthest = furthest.max(target);
            }
            if !falls_through(&instr) && instr.next_ip32() > furthest {
                break;
            }
        }
        let last = code.last().ok_or("it is empty")?;
        if !has_entry && falls_through(last) {
            return Err("its end is not known".to_owned());
        }
        let end = last.next_ip32();
        let after = pe.slice_rva(end, (next - end).min(16) as usize).unwrap_or_default();
        let padding = after.iter().take_while(|&&byte| byte == PADDING).count();
        Ok(Self {
            begin: rva,
            prologue_end: rva + u32::from(prologue),
            frame,
            code,
            room: end - rva + padding as u32,
        })
    }

    fn index_of(&self, ip: u32) -> Option<usize> {
        self.code.binary_search_by_key(&ip, |instr| instr.ip32()).ok()
    }

    fn check_patch(&self) -> Result<(), String> {
        let patch = ABS_JMP_LEN as u32;
        if self.room < patch {
            return Err(format!("it has only {} bytes", self.room));
        }
        let end = self
            .code
            .iter()
            .map(|instr| instr.next_ip32())
            .find(|&next| next - self.begin >= patch)
            .unwrap_or(self.begin + patch);
        let hit = self.code.iter().find(|instr| {
            branch_target(instr).is_some_and(|to| (self.begin..end).contains(&to))
        });
        match hit {
            Some(instr) => Err(format!("{:#x} jumps back to its start", instr.ip())),
            None => Ok(()),
        }
    }

    fn read_args(&self, pe: &PeImage, depth: usize) -> ArgsRead {
        let mut reader = ArgReader {
            pe,
            depth,
            prologue_end: self.prologue_end,
            frame: self.frame,
            infos: InstructionInfoFactory::new(),
            eax: 0,
            found: ArgsRead::default(),
        };
        let mut seen: Vec<Option<State>> = vec![None; self.code.len()];
        let mut todo = vec![(0, State { sp: Some(0), incoming: ALL_REGISTERS })];
        let mut first_unseen = 0;
        loop {
            while let Some((mut at, mut state)) = todo.pop() {
                while let Some(instr) = self.code.get(at) {
                    match &mut seen[at] {
                        Some(old) if old.incoming | state.incoming == old.incoming => break,
                        Some(old) => {
                            old.incoming |= state.incoming;
                            state = *old;
                        }
                        new => *new = Some(state),
                    }
                    reader.step(&self.code[..at], instr, &mut state);
                    let target = branch_target(instr).and_then(|to| self.index_of(to));
                    match instr.flow_control() {
                        FlowControl::UnconditionalBranch => match target {
                            Some(target) => at = target,
                            None => break,
                        },
                        FlowControl::ConditionalBranch => {
                            todo.extend(target.map(|target| (target, state)));
                            at += 1;
                        }
                        FlowControl::IndirectBranch => {
                            todo.extend(self.switch_targets(pe, at).map(|target| (target, state)));
                            break;
                        }
                        _ if falls_through(instr) => at += 1,
                        _ => break,
                    }
                }
            }
            first_unseen += match seen[first_unseen..].iter().position(Option::is_none) {
                Some(skipped) => skipped,
                None => break,
            };
            todo.push((first_unseen, State { sp: Some(-self.frame.size), incoming: 0 }));
        }
        reader.found
    }

    fn compares_with_no_time(&self, register: Register) -> bool {
        self.code
            .iter()
            .take_while(|instr| !sets(instr, register))
            .any(|instr| instr.mnemonic() == Mnemonic::Cmp && has_no_time(instr, register))
    }

    fn switch_targets(&self, pe: &PeImage, jump: usize) -> impl Iterator<Item = usize> {
        let before = &self.code[jump.saturating_sub(12)..jump];
        let is_switch = before.iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Movsxd && instr.memory_index_scale() == 4
        });
        let table = before
            .iter()
            .rev()
            .find(|instr| instr.mnemonic() == Mnemonic::Lea && instr.is_ip_rel_memory_operand())
            .filter(|_| is_switch)
            .map(|instr| instr.ip_rel_memory_address() as u32);
        (0..4096)
            .map_while(move |entry| {
                let table = table?;
                let offset = pe.read_u32_rva(table.checked_add(entry * 4)?)?;
                self.index_of(table.wrapping_add(offset))
            })
    }
}

#[derive(Debug, Clone, Copy)]
struct State {
    sp: Option<i32>,
    incoming: u8,
}

struct ArgReader<'a> {
    pe: &'a PeImage,
    depth: usize,
    prologue_end: u32,
    frame: Frame,
    infos: InstructionInfoFactory,
    eax: i32,
    found: ArgsRead,
}

impl ArgReader<'_> {
    fn step(&mut self, before: &[Instruction], instr: &Instruction, state: &mut State) {
        self.read_stack(instr, state);
        self.read_registers(instr, state);
        self.move_stack(instr, state);
        let is_call = matches!(instr.flow_control(), FlowControl::Call | FlowControl::IndirectCall);
        if is_call && instr.ip32() >= self.prologue_end {
            if instr.is_call_near() && state.incoming != 0 && self.depth > 0 {
                if let Ok(callee) = Function::read(self.pe, instr.near_branch_target() as u32) {
                    let needs = callee.read_args(self.pe, self.depth - 1).registers;
                    self.found.registers |= needs & state.incoming & !unset_time(before, &callee);
                }
            }
            state.incoming = 0;
        }
    }

    fn place(&self, instr: &Instruction, state: &State) -> Option<i32> {
        if instr.memory_index() != Register::None {
            return None;
        }
        let base = match (instr.memory_base(), self.frame.base) {
            (Register::RSP, _) => state.sp?,
            (reg, Some((base, off))) if reg == base => off,
            _ => return None,
        };
        base.checked_add(instr.memory_displacement64() as i32)
    }

    fn read_stack(&mut self, instr: &Instruction, state: &State) {
        if !instr.op_kinds().any(|op| op == OpKind::Memory) || instr.mnemonic() == Mnemonic::Nop {
            return;
        }
        let Some(place) = self.place(instr, state).filter(|&place| place >= FIRST_STACK_ARG) else {
            return;
        };
        let last = place + instr.memory_size().size().max(1) as i32 - 1;
        let arg = 5 + (last - FIRST_STACK_ARG) / 8;
        self.found.on_stack = self.found.on_stack.max(arg.min(u8::MAX.into()) as u8);
    }

    fn read_registers(&mut self, instr: &Instruction, state: &mut State) {
        if state.incoming == 0 {
            return;
        }
        let keeps_nothing = clears_register(instr);
        let mut written = 0;
        for used in self.infos.info(instr).used_registers() {
            let Some(bit) = arg_bit(used.register()) else { continue };
            let is_target = instr.op0_kind() == OpKind::Register && instr.op0_register() == used.register();
            let reads = matches!(
                used.access(),
                OpAccess::Read | OpAccess::CondRead | OpAccess::ReadWrite | OpAccess::ReadCondWrite
            );
            if reads && state.incoming & bit != 0 && !(keeps_nothing && is_target) {
                self.found.registers |= bit;
            }
            let is_whole = used.register().is_vector_register() || used.register().size() >= 4;
            if matches!(used.access(), OpAccess::Write | OpAccess::ReadWrite) && is_whole {
                written |= bit;
            }
        }
        state.incoming &= !written;
    }

    fn move_stack(&mut self, instr: &Instruction, state: &mut State) {
        let is_register = instr.op0_kind() == OpKind::Register;
        let to = if is_register { instr.op0_register() } else { Register::None };
        let is_number = instr.op_count() == 2 && instr.op1_kind() != OpKind::Register && instr.op1_kind() != OpKind::Memory;
        let number = || instr.immediate(1) as i32;
        match instr.mnemonic() {
            Mnemonic::Mov if to == Register::EAX && is_number => self.eax = number(),
            Mnemonic::Push | Mnemonic::Pushfq => state.sp = state.sp.map(|sp| sp - 8),
            Mnemonic::Pop | Mnemonic::Popfq => state.sp = state.sp.map(|sp| sp + 8),
            _ if to != Register::RSP => {}
            Mnemonic::Sub if is_number => state.sp = state.sp.map(|sp| sp - number()),
            Mnemonic::Add if is_number => state.sp = state.sp.map(|sp| sp + number()),
            Mnemonic::Sub if instr.op1_register() == Register::RAX => {
                state.sp = state.sp.map(|sp| sp - self.eax);
            }
            Mnemonic::Lea => state.sp = self.place(instr, state),
            Mnemonic::Mov => {
                let base = self.frame.base.filter(|&(reg, _)| instr.op1_register() == reg);
                state.sp = base.map(|(_, off)| off);
            }
            Mnemonic::Cmp | Mnemonic::Test => {}
            _ => state.sp = None,
        }
    }
}

fn arg_bit(register: Register) -> Option<u8> {
    if register.is_vector_register() {
        return (register.number() < 4).then(|| 0x10 << register.number());
    }
    match register.full_register() {
        Register::RCX => Some(1),
        Register::RDX => Some(2),
        Register::R8 => Some(4),
        Register::R9 => Some(8),
        _ => None,
    }
}

fn sets(instr: &Instruction, register: Register) -> bool {
    let is_target = instr.op0_kind() == OpKind::Register
        && instr.op0_register().full_register() == register.full_register();
    is_target && !matches!(instr.mnemonic(), Mnemonic::Cmp | Mnemonic::Test)
}

fn has_no_time(instr: &Instruction, register: Register) -> bool {
    let is_number = matches!(instr.op1_kind(), OpKind::Immediate32 | OpKind::Immediate8to32);
    is_number && instr.op0_register() == register && instr.immediate(1) as u32 == NO_TIME
}

fn unset_time(before: &[Instruction], callee: &Function) -> u8 {
    let has_none = |nanos: Register| {
        let block = before.iter().rev().take_while(|instr| instr.flow_control() == FlowControl::Next);
        let last = block.into_iter().find(|instr| sets(instr, nanos));
        last.is_some_and(|instr| instr.mnemonic() == Mnemonic::Mov && has_no_time(instr, nanos))
            && callee.compares_with_no_time(nanos)
    };
    let pairs = [(Register::RDX, Register::R8D), (Register::R8, Register::R9D)];
    pairs
        .into_iter()
        .filter(|&(_, nanos)| has_none(nanos))
        .filter_map(|(seconds, _)| arg_bit(seconds))
        .sum()
}

fn clears_register(instr: &Instruction) -> bool {
    use Mnemonic as M;
    let is_same = instr.op_count() == 2
        && instr.op0_kind() == OpKind::Register
        && instr.op1_kind() == OpKind::Register
        && instr.op0_register() == instr.op1_register();
    match instr.mnemonic() {
        M::Xor | M::Sub | M::Sbb | M::Pxor | M::Xorps | M::Xorpd => is_same,
        M::Pcmpeqb | M::Pcmpeqw | M::Pcmpeqd | M::Pcmpeqq => is_same,
        M::Cvtsi2ss | M::Cvtsi2sd | M::Cvtss2sd | M::Cvtsd2ss | M::Sqrtss | M::Sqrtsd => true,
        M::Roundss | M::Roundsd | M::Rcpss | M::Rsqrtss => true,
        _ => false,
    }
}

fn branch_target(instr: &Instruction) -> Option<u32> {
    let is_branch = matches!(
        instr.flow_control(),
        FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch
    );
    is_branch.then(|| instr.near_branch_target() as u32)
}

fn falls_through(instr: &Instruction) -> bool {
    !matches!(
        instr.flow_control(),
        FlowControl::UnconditionalBranch
            | FlowControl::IndirectBranch
            | FlowControl::Return
            | FlowControl::Exception
    )
}

pub(crate) fn check_function(pe: &PeImage, rva: u32, args: Option<u8>) -> Result<(), String> {
    let function = Function::read(pe, rva)?;
    function.check_patch()?;
    let Some(args) = args else { return Ok(()) };
    let found = function.read_args(pe, CALL_DEPTH).count();
    if found != args {
        return Err(format!("it takes {found} arguments, not {args}"));
    }
    Ok(())
}

pub(crate) fn find_hook_problems(pe: &PeImage, table: &LocatorTable) -> BTreeMap<String, String> {
    HOOKS
        .iter()
        .filter_map(|hook| {
            let rva = u32::try_from(table.rva(hook.rva)?).unwrap_or(0);
            let problem = check_function(pe, rva, Some(hook.args)).err()?;
            Some((hook.name.to_owned(), format!("{} at {rva:#x}: {problem}", hook.rva)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pe::tests::{SectionSpec, build_minimal_pe, open_pe_from_bytes};

    const TEXT: u32 = 0x1000;
    const UNWIND: u32 = 0x2000;

    fn pe_with(code: &[u8], functions: &[(u32, u32, &[u8])]) -> PeImage {
        let section = |name, virtual_address, raw_offset| SectionSpec {
            name,
            virtual_size: 0x200,
            virtual_address,
            raw_size: 0x200,
            raw_offset,
        };
        let mut pdata = section(b".pdata", 0x4000, 0xA00);
        pdata.virtual_size = functions.len() as u32 * 12;
        let mut file = build_minimal_pe(
            0x1000,
            &[
                section(b".text", TEXT, 0x400),
                section(b".rdata", UNWIND, 0x600),
                section(b".data", 0x3000, 0x800),
                pdata,
            ],
        );
        file[0x400..0x600].fill(PADDING);
        file[0x400..0x400 + code.len()].copy_from_slice(code);
        for (index, (start, end, unwind)) in functions.iter().enumerate() {
            let at = index * 0x20;
            file[0x600 + at..][..unwind.len()].copy_from_slice(unwind);
            let entry = [TEXT + start, TEXT + end, UNWIND + at as u32].map(u32::to_le_bytes).concat();
            file[0xA00 + index * 12..][..12].copy_from_slice(&entry);
        }
        open_pe_from_bytes(&file).expect("test PE")
    }

    #[test]
    fn counts_the_arguments_that_a_function_reads() {
        let six = [
            0x48, 0x83, 0xEC, 0x28, 0x4C, 0x89, 0x4C, 0x24, 0x20, 0x48, 0x8B, 0x44, 0x24, 0x58, 0x48,
            0x83, 0xC4, 0x28, 0xC3,
        ];
        let pe = pe_with(&six, &[(0, 19, &[1, 4, 1, 0, 4, 0x42])]);
        assert_eq!(check_function(&pe, TEXT, Some(6)), Ok(()));
        assert_eq!(check_function(&pe, TEXT, None), Ok(()));
        let problem = check_function(&pe, TEXT, Some(5)).unwrap_err();
        assert_eq!(problem, "it takes 6 arguments, not 5");

        let in_a_frame = [
            0x55, 0x48, 0x83, 0xEC, 0x30, 0x48, 0x8D, 0x6C, 0x24, 0x30, 0xF3, 0x0F, 0x10, 0x55, 0x30,
            0x48, 0x83, 0xC4, 0x30, 0x5D, 0xC3,
        ];
        let pe = pe_with(&in_a_frame, &[(0, 21, &[1, 10, 3, 0x35, 10, 3, 5, 0x52, 1, 0x50])]);
        assert_eq!(check_function(&pe, TEXT, Some(5)), Ok(()));

        let hands_on = [
            0x48, 0x83, 0xEC, 0x28, 0x31, 0xC9, 0x0F, 0x1F, 0x40, 0x00, 0xE8, 0x11, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xC4, 0x28, 0xC3,
        ];
        let reads_the_third = [0x4C, 0x89, 0xC0, 0xC3];
        let mut code = [PADDING; 0x24];
        code[..20].copy_from_slice(&hands_on);
        code[0x20..].copy_from_slice(&reads_the_third);
        let pe = pe_with(&code, &[(0, 20, &[1, 4, 1, 0, 4, 0x42])]);
        assert_eq!(check_function(&pe, TEXT, Some(3)), Ok(()));
    }

    #[test]
    fn a_time_that_is_not_there_is_no_argument() {
        let mut code = [PADDING; 0x28];
        code[..20].copy_from_slice(&[
            0x48, 0x83, 0xEC, 0x28, 0x41, 0xB9, 0xFF, 0xFF, 0xFF, 0xFF, 0xE8, 0x11, 0x00, 0x00, 0x00,
            0x48, 0x83, 0xC4, 0x28, 0xC3,
        ]);
        code[0x20..].copy_from_slice(&[0x4C, 0x89, 0xC0, 0x41, 0x83, 0xF9, 0xFF, 0xC3]);
        let count = |code: &[u8]| {
            let pe = pe_with(code, &[(0, 20, &[1, 4, 1, 0, 4, 0x42])]);
            (0..5).find(|&args| check_function(&pe, TEXT, Some(args)).is_ok())
        };
        assert_eq!(count(&code), Some(0));
        let mut has_other_number = code;
        has_other_number[6] = 5;
        assert_eq!(count(&has_other_number), Some(3));
        let mut does_not_check = code;
        does_not_check[0x26] = 5;
        assert_eq!(count(&does_not_check), Some(3));
    }

    #[test]
    fn refuses_functions_that_cannot_be_patched() {
        let jumps_back = [
            0x48, 0x83, 0xEC, 0x28, 0x48, 0xFF, 0xC8, 0x48, 0xFF, 0xC1, 0x48, 0xFF, 0xC2, 0x90, 0x75,
            0xF4, 0x48, 0x83, 0xC4, 0x28, 0xC3,
        ];
        let small_frame: &[u8] = &[1, 4, 1, 0, 4, 0x42];
        let pe = pe_with(&jumps_back, &[(0, 21, small_frame)]);
        let problem = check_function(&pe, TEXT, None).unwrap_err();
        assert_eq!(problem, "0x100e jumps back to its start");
        let problem = check_function(&pe, TEXT + 4, None).unwrap_err();
        assert_eq!(problem, "it is inside the function at 0x1000");
        let pe = pe_with(&jumps_back, &[(0, 21, &[0x21, 0, 0, 0])]);
        let problem = check_function(&pe, TEXT, None).unwrap_err();
        assert_eq!(problem, "it is only a part of a function");

        let leaf = [0x48, 0x8D, 0x04, 0x11, 0xC3];
        assert_eq!(check_function(&pe_with(&leaf, &[]), TEXT, Some(2)), Ok(()));
        let mut crowded = [0x90; 0x20];
        crowded[..5].copy_from_slice(&leaf);
        let pe = pe_with(&crowded, &[(5, 0x20, small_frame)]);
        let problem = check_function(&pe, TEXT, Some(2)).unwrap_err();
        assert_eq!(problem, "it has only 5 bytes");
        assert!(check_function(&pe, UNWIND, None).is_err());
    }
}
