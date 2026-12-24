use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rustc_hash::FxHashSet;

use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::pe::PeImage;
use crate::solver::{TextXrefIndex, lea_sites};

const IMAGE_COMPONENT: &[u8] = b"Image failed to load.";
const IMAGE_LOADER: &[u8] = b"\x1dEmbedded resource not found: ";

const INTERACTIVITY_SIZE: u64 = 0x4F8;
const IMAGE_SIZE: u64 = 0x568;
const DRAWABLE_IMAGE_SIZE: u64 = 0x5F8;
const EMBEDDED: u64 = 2;
const LONG_STRING: u64 = 0x19;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ImageElement {
    pub new: u32,
    pub into_any: u32,
}

pub(crate) fn solve_image_element(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
) -> Option<ImageElement> {
    let texts = |text: &[u8]| -> FxHashSet<u32> {
        memmem::find_iter(pe.rdata_bytes(), text)
            .map(|at| pe.rdata.virtual_address + at as u32)
            .collect()
    };
    let (component, loader) = (texts(IMAGE_COMPONENT), texts(IMAGE_LOADER));
    let sites = lea_sites(xref_index, component.iter().chain(loader.iter()).copied());
    let users = |texts: &FxHashSet<u32>| -> Vec<Vec<Instruction>> {
        let starts: FxHashSet<u32> = sites
            .iter()
            .filter(|(_, text)| texts.contains(text))
            .filter_map(|(site, _)| Some(pe.find_function(*site)?.begin_rva))
            .collect();
        let functions = starts.into_iter().filter_map(|rva| pe.find_function(rva));
        functions.map(|f| decode(pe, f)).collect()
    };
    if !users(&loader).iter().any(|code| takes_embedded(code)) {
        return None;
    }
    let calls: FxHashSet<u32> = users(&component)
        .iter()
        .flatten()
        .filter_map(call_target)
        .collect();
    let code_of = |rva: u32| Some(decode(pe, pe.find_function(rva)?));
    Some(ImageElement {
        new: single(calls.iter().copied().filter(|&rva| {
            code_of(rva).is_some_and(|code| is_image_new(&code))
        }))?,
        into_any: calls
            .iter()
            .copied()
            .filter(|&rva| code_of(rva).is_some_and(|code| is_image_into_any(pe, &code)))
            .min()?,
    })
}

fn takes_embedded(code: &[Instruction]) -> bool {
    let target = code.windows(2).find_map(|pair| {
        let is_test = pair[0].mnemonic() == Mnemonic::Cmp
            && pair[0].op0_kind() == OpKind::Register
            && pair[0].op1_kind() == OpKind::Immediate8to64
            && pair[0].immediate(1) == EMBEDDED;
        (is_test && pair[1].mnemonic() == Mnemonic::Je).then(|| pair[1].near_branch64())
    });
    let block = target.and_then(|at| code.iter().find(|instr| instr.ip() == at));
    block.is_some_and(|instr| {
        instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Memory
            && instr.op1_kind() == OpKind::Immediate8
            && instr.immediate(1) == LONG_STRING
    })
}

fn copies(code: &[Instruction], size: u64) -> bool {
    code.iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == Register::R8D
            && instr.op1_kind() == OpKind::Immediate32
            && instr.immediate(1) == size
    })
}

fn is_image_new(code: &[Instruction]) -> bool {
    let stores = |offset: u64, mnemonic: Mnemonic| {
        code.iter().any(|instr| {
            instr.mnemonic() == mnemonic
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_displacement64() == offset
        })
    };
    let sets = |offset: u64, value: u64| {
        code.iter().any(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_displacement64() == offset
                && matches!(
                    instr.op1_kind(),
                    OpKind::Immediate16 | OpKind::Immediate32 | OpKind::Immediate32to64
                )
                && instr.immediate(1) == value
        })
    };
    copies(code, INTERACTIVITY_SIZE)
        && stores(INTERACTIVITY_SIZE, Mnemonic::Movups)
        && stores(INTERACTIVITY_SIZE + 0x10, Mnemonic::Movups)
        && sets(INTERACTIVITY_SIZE + 0x20, 0)
        && sets(INTERACTIVITY_SIZE + 0x30, 0)
        && sets(INTERACTIVITY_SIZE + 0x40, 1)
        && sets(INTERACTIVITY_SIZE + 0x48, 0)
}

fn is_image_into_any(pe: &PeImage, code: &[Instruction]) -> bool {
    copies(code, IMAGE_SIZE)
        && code.iter().filter_map(|instr| rdata_lea(pe, instr)).any(|at| {
            pe.read_u64_rva(at + 8) == Some(DRAWABLE_IMAGE_SIZE)
                && pe.read_u64_rva(at + 16) == Some(8)
        })
}
