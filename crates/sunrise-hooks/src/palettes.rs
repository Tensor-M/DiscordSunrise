use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use sunrise_abi::{
    LocatorTable, OFF_BUILT_IN_THEME_COUNT, OFF_BUILT_IN_THEME_PALETTE, OFF_BUILT_IN_THEME_SIZE,
    OFF_MANA_PALETTE_SIZE, OFF_THEME_SATURATION, RVA_BUILT_IN_THEMES, RVA_MANA_PALETTE_BUILD,
    RVA_MANA_PALETTE_POOL_80, RVA_SET_THEME_SATURATION,
};

use crate::account_actions::code_at;
use crate::chat_commands::{call_target, decode, single};
use crate::pe::PeImage;
use crate::solver::SectionIndex;

const ARC_HEADER: usize = 0x10;
const PALETTE_ALIGN: usize = 8;
const THEME_PALETTE_FIELDS: [u64; 6] = [0x10, 0x18, 0x20, 0x28, 0x30, 0x38];
const NO_ORIGINAL: u64 = u64::MAX;
const MAX_GETTER_LEN: u32 = 0x60;
const MAX_THEMES: usize = 16;
const NEAR: usize = 8;

struct BuiltInThemes {
    rva: u32,
    size: usize,
    count: usize,
    palette: usize,
}

pub(crate) fn add_locators(pe: &PeImage, index: &SectionIndex<'_>, table: &mut LocatorTable) {
    let found = || {
        let size = table.offset(OFF_MANA_PALETTE_SIZE)?;
        let pool = table.rva(RVA_MANA_PALETTE_POOL_80)? as u32;
        let build = only_caller(pe, index, pool).filter(|&rva| {
            allocates_palettes(pe, pool, size) && reads_a_theme(&code_at(pe, rva))
        })?;
        let callers = index.text.direct_callers_batch(pe, &[build]).remove(&build)?;
        let (setter, saturation) = single(callers.into_iter().filter_map(|rva| {
            let offset = sets_a_float(&code_at(pe, rva), build)?;
            Some((rva, offset))
        }))?;
        let themes = built_in_themes(pe, &code_at(pe, setter), size)?;
        Some((build, setter, saturation, themes))
    };
    let Some((build, setter, saturation, themes)) = found() else {
        return;
    };
    for (key, rva) in [
        (RVA_MANA_PALETTE_BUILD, build),
        (RVA_SET_THEME_SATURATION, setter),
        (RVA_BUILT_IN_THEMES, themes.rva),
    ] {
        table.rvas.insert(key.to_owned(), rva.into());
    }
    for (key, offset) in [
        (OFF_THEME_SATURATION, saturation),
        (OFF_BUILT_IN_THEME_SIZE, themes.size),
        (OFF_BUILT_IN_THEME_COUNT, themes.count),
        (OFF_BUILT_IN_THEME_PALETTE, themes.palette),
    ] {
        table.struct_offsets.insert(key.to_owned(), offset);
    }
}

fn only_caller(pe: &PeImage, index: &SectionIndex<'_>, rva: u32) -> Option<u32> {
    single(index.text.direct_callers_batch(pe, &[rva]).remove(&rva)?.into_iter())
}

fn is_register_load(instr: &Instruction) -> bool {
    instr.op0_kind() == OpKind::Register && instr.op1_kind() == OpKind::Memory
}

fn allocates_palettes(pe: &PeImage, pool: u32, palette_size: usize) -> bool {
    let whole = (palette_size + ARC_HEADER).next_multiple_of(PALETTE_ALIGN) as u64;
    code_at(pe, pool).iter().any(|instr| {
        instr.mnemonic() == Mnemonic::Mov
            && instr.op0_register() == Register::ECX
            && instr.op1_kind() == OpKind::Immediate32
            && instr.immediate(1) == whole
    })
}

fn reads_a_theme(code: &[Instruction]) -> bool {
    let holds_theme = |register: Register| {
        register == Register::RDX
            || code.iter().take(16).any(|instr| {
                instr.mnemonic() == Mnemonic::Mov
                    && instr.op0_register() == register
                    && instr.op1_register() == Register::RDX
            })
    };
    let reads = |offset: u64| {
        code.iter().any(|instr| {
            is_register_load(instr)
                && instr.memory_displacement64() == offset
                && holds_theme(instr.memory_base())
        })
    };
    let checks_for_original = code.iter().take(24).any(|instr| {
        instr.mnemonic() == Mnemonic::Cmp
            && instr.op0_kind() == OpKind::Register
            && instr.immediate(1) == NO_ORIGINAL
    });
    checks_for_original && THEME_PALETTE_FIELDS.into_iter().all(reads)
}

fn sets_a_float(code: &[Instruction], build: u32) -> Option<usize> {
    let builds: Vec<usize> = (0..code.len())
        .filter(|&at| call_target(&code[at]) == Some(build))
        .collect();
    if builds.len() < 2 {
        return None;
    }
    let offsets = builds.into_iter().map(|at| {
        let before = &code[at.saturating_sub(NEAR)..at];
        let theme = before.iter().rev().find(|instr| {
            instr.mnemonic() == Mnemonic::Lea && instr.op0_register() == Register::RDX
        })?;
        let (_, store) = before.iter().zip(before.iter().skip(1)).find(|(load, store)| {
            load.mnemonic() == Mnemonic::Movss
                && is_register_load(load)
                && load.memory_displacement64() == 0
                && store.mnemonic() == Mnemonic::Movss
                && store.op0_kind() == OpKind::Memory
                && store.op1_register() == load.op0_register()
                && store.memory_base() == theme.memory_base()
        })?;
        let offset = store.memory_displacement64().checked_sub(theme.memory_displacement64())?;
        (0x40..0x100).contains(&offset).then_some(offset as usize)
    });
    single(offsets).flatten()
}

fn built_in_themes(
    pe: &PeImage,
    setter: &[Instruction],
    palette_size: usize,
) -> Option<BuiltInThemes> {
    let found = setter.iter().enumerate().filter_map(|(at, instr)| {
        let rva = call_target(instr)?;
        let (size, count) = theme_list(pe, rva)?;
        let palette = setter[at + 1..].iter().take(NEAR).find_map(|instr| {
            let adds = instr.mnemonic() == Mnemonic::Add
                && instr.op0_register().is_gpr64()
                && matches!(instr.op1_kind(), OpKind::Immediate8to64 | OpKind::Immediate32to64);
            adds.then(|| instr.immediate(1) as usize)
        })?;
        (palette + palette_size <= size).then_some((rva, size, count, palette))
    });
    single(found).map(|(rva, size, count, palette)| BuiltInThemes {
        rva,
        size,
        count,
        palette,
    })
}

fn theme_list(pe: &PeImage, rva: u32) -> Option<(usize, usize)> {
    let f = pe.find_function(rva).filter(|f| f.begin_rva == rva && f.len() <= MAX_GETTER_LEN)?;
    let code = decode(pe, f);
    let size = code
        .iter()
        .find(|instr| instr.mnemonic() == Mnemonic::Imul && instr.op_count() == 3)
        .map(|instr| instr.immediate(2) as usize)?;
    let address = |mnemonic: Mnemonic| {
        code.iter()
            .find(|instr| instr.mnemonic() == mnemonic && instr.is_ip_rel_memory_operand())
            .map(Instruction::ip_rel_memory_address)
    };
    let list = address(Mnemonic::Lea)?;
    let state = address(Mnemonic::Mov)?;
    let len = state.checked_sub(list)? as usize;
    let count = len.checked_div(size)?;
    (len.is_multiple_of(size) && (1..=MAX_THEMES).contains(&count)).then_some((size, count))
}
