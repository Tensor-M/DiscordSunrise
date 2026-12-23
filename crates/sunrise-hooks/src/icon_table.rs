use iced_x86::{Instruction, Mnemonic, OpKind, Register};

use crate::chat_commands::decode;
use crate::pe::PeImage;

const MIN_ICONS: u64 = 100;
const MAX_ICONS: u64 = 4096;
const ICON_SIZE: u32 = 80;
const ICON_VARIANTS: u32 = 0x10;
const VARIANT_PATH: u32 = 0x18;

/// Where Discord keeps the pointer to its list of icons. Its title bar button looks one up there.
pub(crate) fn solve_icon_table(pe: &PeImage, title_bar_button: u32) -> Option<u32> {
    let code = decode(pe, pe.find_function(title_bar_button)?);
    code.windows(3)
        .find_map(|run| table_before_bounds_check(run))
        .filter(|&table| is_icon_table(pe, table))
}

fn table_before_bounds_check(run: &[Instruction]) -> Option<u32> {
    let [table, len, check] = run else {
        return None;
    };
    let is_load = table.mnemonic() == Mnemonic::Mov
        && table.op0_kind() == OpKind::Register
        && table.is_ip_rel_memory_operand();
    let is_len = len.mnemonic() == Mnemonic::Mov
        && len.op0_kind() == OpKind::Register
        && len.op1_kind() == OpKind::Memory
        && len.memory_base() == table.op0_register()
        && len.memory_index() == Register::None
        && len.memory_displacement64() == 8;
    let is_check = check.mnemonic() == Mnemonic::Cmp && check.op0_register() == len.op0_register();
    (is_load && is_len && is_check).then(|| table.ip_rel_memory_address() as u32)
}

fn is_icon_table(pe: &PeImage, table: u32) -> bool {
    let read = || {
        let list = pe.va_to_rva(pe.read_u64_rva(table)?)?;
        let icons = pe.va_to_rva(pe.read_u64_rva(list)?)?;
        let len = pe.read_u64_rva(list + 8)?;
        let is_icon = |at: u32| {
            let variant = pe.va_to_rva(pe.read_u64_rva(icons + at * ICON_SIZE + ICON_VARIANTS)?)?;
            let path = pe.va_to_rva(pe.read_u64_rva(variant + VARIANT_PATH)?)?;
            Some(pe.slice_rva(path, 6)? == b"icons/")
        };
        let is_list = (MIN_ICONS..=MAX_ICONS).contains(&len)
            && is_icon(0)?
            && is_icon(len as u32 - 1)?;
        Some(is_list)
    };
    read().unwrap_or(false)
}
