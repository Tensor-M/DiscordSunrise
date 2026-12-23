//! Finds the two functions that turn a node of Discord's own UI layer into an element, and what is
//! needed to read a node's names and to give it another child.

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use memchr::memmem;
use rustc_hash::{FxHashMap, FxHashSet};
use std::collections::BTreeSet;
use sunrise_abi::{
    GLOBAL_NAME_LINE, GLOBAL_NAME_LINE_OTHER, LocatorTable, OFF_NODE_RARE_LAYOUT, OFF_NODE_CHILDREN, OFF_NODE_LABELS, OFF_NODE_LABELS_NAME, OFF_NODE_RARE,
    OFF_NODE_RARE_GROUP, OFF_NODE_RARE_ID, OFF_NODE_ROLE, OFF_NODE_ROLE_OF_NAMES, OFF_NODE_STYLE,
    OFF_PROFILE_USER, RVA_DIV_LAYOUT_CORE, RVA_NODE_OWN, RVA_NODE_OWN_STYLE, RVA_NODE_PUSH_CHILD,
    RVA_PROFILE_NAME, RVA_PROFILE_NAME_OTHER,
    RVA_NODE_RENDER, RVA_NODE_RENDER_PLAIN, RVA_NODE_SET_ID, RVA_NODE_SET_NAME, RVA_NODE_V_FLEX,
    RVA_SETTINGS_SECTION_APPEND,
};

use crate::avatars::{PICTURE_TABLE, picture_tables};
use crate::chat_commands::{call_target, decode, rdata_lea, single};
use crate::pe::{PeImage, RuntimeFunction};
use crate::solver::{find_direct_callers_batch, lea_sites};

const RENDER_TEXTS: [&[u8]; 2] = [b"{}/list-nav-watch", b"{}/clamp-next-line"];
const PLAIN_TEXT: &[u8] = b"mana-heading-named-by-text";
const NAMED_TEXT: &[u8] = b"user-settings-content-anchor";
/// `fmt` keeps the length in front of the text and marks where a value goes with 0xC0.
const LABEL_TEXTS: [&[u8]; 2] = [b"\x0fmessage-author-\xC0", b"\x0fmessage-header-\xC0"];
const GROUP_TEXTS: [&[u8]; 2] = [b"profile-badges", b"\x0bmember-row-\xC0"];

const STYLED_NAME_TEXT: &[u8] = b"\x13member-styled-name-\xC0";
const PROFILE_NAME_TEXT: &[u8] = b"\x12profile-card-name-\xC0";
/// Discord notes down what the name in a message is on the web.
const INLINE_NAME_TEXT: &[u8] = b"display:inline;margin-inline-end:0.25rem;";
const STYLE_TEXT: &[u8] = b"internal error: entered unreachable code: a style was just taken";
const MAX_STYLE_GETTER_LEN: u32 = 0xA0;

/// Both names and labels sit behind the two counts of an `Rc`.
const RC_HEADER: usize = 0x10;
const MAX_NODE_SIZE: usize = 0x400;
const MAX_PART_SIZE: usize = 0x400;
const MAX_SETTER_LEN: u32 = 0x180;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct NodeRender {
    render: u32,
    render_plain: u32,
    set_name: u32,
    push_child: u32,
    labels_off: usize,
    rare_off: usize,
    children_off: usize,
    label_off: usize,
    group_off: usize,
    id_off: usize,
}

pub(crate) fn insert_node_render(pe: &PeImage, table: &mut LocatorTable) {
    let texts = TextUsers::find(pe);
    if let Some((own_style, style_off)) = solve_node_style(pe, &texts) {
        table.rvas.insert(RVA_NODE_OWN_STYLE.to_owned(), own_style.into());
        table.struct_offsets.insert(OFF_NODE_STYLE.to_owned(), style_off);
    }
    let new_node = table.rva(RVA_NODE_V_FLEX).map(|rva| rva as u32);
    if let Some(names) = new_node.and_then(|new_node| solve_names(pe, &texts, new_node)) {
        table.rvas.insert(RVA_NODE_OWN.to_owned(), names.own.into());
        table.struct_offsets.insert(OFF_NODE_ROLE.to_owned(), names.role_off);
        table.struct_offsets.insert(OFF_NODE_ROLE_OF_NAMES.to_owned(), names.role);
    }
    if let Some(([one, other], user_off)) = solve_profile_names(pe, &texts) {
        table.rvas.insert(RVA_PROFILE_NAME.to_owned(), one.into());
        table.rvas.insert(RVA_PROFILE_NAME_OTHER.to_owned(), other.into());
        table.struct_offsets.insert(OFF_PROFILE_USER.to_owned(), user_off);
    }
    if let Some(([one, other], layout_off)) = solve_name_lines(pe, &texts) {
        table.globals.insert(GLOBAL_NAME_LINE.to_owned(), one.into());
        table.globals.insert(GLOBAL_NAME_LINE_OTHER.to_owned(), other.into());
        table.struct_offsets.insert(OFF_NODE_RARE_LAYOUT.to_owned(), layout_off + RC_HEADER);
    }
    crate::avatars::insert_avatars(pe, &texts, table);
    let append = table.rva(RVA_SETTINGS_SECTION_APPEND).map(|rva| rva as u32);
    let Some(found) = append.and_then(|append| solve_node_render(pe, &texts, append)) else {
        return;
    };
    for (key, rva) in [
        (RVA_NODE_RENDER, found.render),
        (RVA_NODE_RENDER_PLAIN, found.render_plain),
        (RVA_NODE_SET_NAME, found.set_name),
        (RVA_NODE_PUSH_CHILD, found.push_child),
    ] {
        table.rvas.insert(key.to_owned(), rva.into());
    }
    for (key, off) in [
        (OFF_NODE_LABELS, found.labels_off),
        (OFF_NODE_RARE, found.rare_off),
        (OFF_NODE_CHILDREN, found.children_off),
        (OFF_NODE_LABELS_NAME, found.label_off + RC_HEADER),
        (OFF_NODE_RARE_GROUP, found.group_off + RC_HEADER),
        (OFF_NODE_RARE_ID, found.id_off + RC_HEADER),
    ] {
        table.struct_offsets.insert(key.to_owned(), off);
    }
}

/// Whether everything is there that drawing on nodes needs.
pub(crate) fn resolves_node_render(table: &LocatorTable) -> bool {
    [
        RVA_NODE_RENDER,
        RVA_NODE_RENDER_PLAIN,
        RVA_NODE_SET_NAME,
        RVA_NODE_PUSH_CHILD,
        RVA_NODE_SET_ID,
        RVA_NODE_V_FLEX,
        RVA_DIV_LAYOUT_CORE,
    ]
    .iter()
    .all(|key| table.rva(key).is_some())
        && [
            OFF_NODE_LABELS,
            OFF_NODE_RARE,
            OFF_NODE_CHILDREN,
            OFF_NODE_LABELS_NAME,
            OFF_NODE_RARE_GROUP,
            OFF_NODE_RARE_ID,
        ]
        .iter()
        .all(|key| table.offset(key).is_some())
}

/// Styles are shared between nodes until one is written to. What hands out a style to write to
/// first makes sure that the node has it for itself. Returns the function for that, and where a
/// node keeps its style.
fn solve_node_style(pe: &PeImage, texts: &TextUsers) -> Option<(u32, usize)> {
    single(
        texts
            .functions(STYLE_TEXT)
            .into_iter()
            .filter_map(|rva| pe.find_function(rva))
            .filter(|f| f.len() <= MAX_STYLE_GETTER_LEN)
            .filter_map(|getter| {
                let code: Vec<Instruction> = decode(pe, getter);
                let reads: FxHashSet<u64> = code
                    .iter()
                    .filter(|instr| {
                        instr.mnemonic() == Mnemonic::Mov && instr.op1_kind() == OpKind::Memory
                    })
                    .map(Instruction::memory_displacement64)
                    .collect();
                let slot = code.iter().find(|instr| {
                    instr.mnemonic() == Mnemonic::Add
                        && instr.op0_register() != Register::RSP
                        && instr.op1_kind() == OpKind::Immediate8to64
                        && reads.contains(&instr.immediate(1))
                })?;
                let own_style = code
                    .iter()
                    .skip_while(|instr| instr.ip() != slot.ip())
                    .find_map(call_target)?;
                Some((own_style, node_offset(slot.immediate(1))?))
            }),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Names {
    /// Makes sure that nobody else has the same node, and returns it to write to.
    own: u32,
    role_off: usize,
    role: usize,
}

/// The name of a person is made as a new node, and the first thing it gets is its role.
fn solve_names(pe: &PeImage, texts: &TextUsers, new_node: u32) -> Option<Names> {
    single(texts.functions(STYLED_NAME_TEXT).into_iter().filter_map(|rva| {
        let code = decode(pe, pe.find_function(rva)?);
        let after: Vec<&Instruction> = code
            .iter()
            .skip_while(|instr| call_target(instr) != Some(new_node))
            .skip(1)
            .take(6)
            .collect();
        let role = after.iter().find(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_register() == Register::DL
                && instr.op1_kind() == OpKind::Immediate8
        })?;
        let set_role = after.iter().find_map(|instr| call_target(instr))?;
        let setter = decode(pe, pe.find_function(set_role)?);
        let write = setter.iter().find(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() == Register::RAX
                && instr.op1_register().is_gpr8()
        })?;
        let role_off = usize::try_from(write.memory_displacement64()).ok()?;
        (role_off < MAX_NODE_SIZE).then_some(Names {
            own: setter.iter().find_map(call_target)?,
            role_off,
            role: role.immediate(1) as usize,
        })
    }))
}

/// The two functions that build the name in a profile, and where the user's ID is in what they
/// get first. They write the ID into a name right after they looked it up.
fn solve_profile_names(pe: &PeImage, texts: &TextUsers) -> Option<([u32; 2], usize)> {
    const MAX_PROFILE_SIZE: usize = 0x1000;
    let mut functions: Vec<u32> = texts.functions(PROFILE_NAME_TEXT).into_iter().collect();
    functions.sort_unstable();
    let functions: [u32; 2] = functions.try_into().ok()?;
    let user_off = single(texts.sites(PROFILE_NAME_TEXT).iter().map(|&(site, f)| {
        decode(pe, f)
            .iter()
            .take_while(|instr| instr.ip() as u32 != site)
            .filter(|instr| {
                instr.mnemonic() == Mnemonic::Lea
                    && !instr.is_ip_rel_memory_operand()
                    && !matches!(instr.memory_base(), Register::RSP | Register::RBP)
            })
            .last()
            .map(|instr| instr.memory_displacement64() as usize)
            .filter(|off| *off >= 8 && *off < MAX_PROFILE_SIZE && off % 8 == 0)
    }))??;
    Some((functions, user_off))
}

/// The name in a message is in a line that has a layout of its own, one for normal and one for
/// compact messages. Both lines are put together the same way, and get their layout last. Returns
/// the tables of both layouts, and where a node keeps the table of its layout.
fn solve_name_lines(pe: &PeImage, texts: &TextUsers) -> Option<([u32; 2], usize)> {
    let marks_name = single(texts.functions(INLINE_NAME_TEXT).into_iter())?;
    let sites = find_direct_callers_batch(pe, &[marks_name]).remove(&marks_name)?;
    let lines: BTreeSet<u32> =
        sites.iter().filter_map(|&site| Some(pe.find_function(site)?.begin_rva)).collect();
    let layouts: Vec<(u32, usize)> = lines
        .iter()
        .map(|&line| {
            let set_layout = decode(pe, pe.find_function(line)?).iter().filter_map(call_target).last()?;
            let code = decode(pe, pe.find_function(set_layout)?);
            let table = single(code.iter().filter_map(|instr| rdata_lea(pe, instr)))?;
            let stored = code.windows(2).find(|pair| {
                rdata_lea(pe, &pair[0]).is_some()
                    && pair[1].mnemonic() == Mnemonic::Mov
                    && pair[1].op0_kind() == OpKind::Memory
                    && pair[1].op1_register() == pair[0].op0_register()
                    && !matches!(pair[1].memory_base(), Register::RSP | Register::RBP)
            })?;
            let off = usize::try_from(stored[1].memory_displacement64()).ok()?;
            (off < MAX_PART_SIZE).then_some((table, off))
        })
        .collect::<Option<_>>()?;
    let [(one, off), (other, other_off)] = layouts.try_into().ok()?;
    (one != other && off == other_off).then_some(([one, other], off))
}

fn solve_node_render(
    pe: &PeImage,
    texts: &TextUsers,
    section_append: u32,
) -> Option<NodeRender> {
    let render = single(texts.functions_with_all(&RENDER_TEXTS).into_iter())?;
    let called = calls(pe, render);
    let render_plain = single(
        texts
            .functions(PLAIN_TEXT)
            .into_iter()
            .filter(|rva| called.contains(rva)),
    )?;

    let named = single(
        texts
            .calls_after(pe, NAMED_TEXT, 1)
            .into_iter()
            .filter_map(|rva| Some((rva, parts_written(pe, rva)?)))
            .filter(|(_, parts)| parts.len() == 2),
    )?;
    let (set_name, parts) = named;
    let [labels, rare] = parts[..] else {
        return None;
    };

    let written_once = |rva: u32, part: u32| match parts_written(pe, rva)?[..] {
        [only] if only.getter == part => Some(only.offset),
        _ => None,
    };
    let label_off = single(LABEL_TEXTS.iter().flat_map(|text| {
        texts
            .calls_after(pe, text, 3)
            .into_iter()
            .filter_map(|rva| written_once(rva, labels.getter))
    }))?;
    let [badges, members] = GROUP_TEXTS.map(|text| {
        texts
            .functions(text)
            .into_iter()
            .flat_map(|user| calls(pe, user))
            .filter_map(|rva| written_once(rva, rare.getter))
            .filter(|&offset| offset != rare.offset)
            .collect::<FxHashSet<_>>()
    });
    let group_off = single(badges.intersection(&members).copied())?;

    let push_child = decode(pe, pe.find_function(section_append)?)
        .iter()
        .filter_map(call_target)
        .last()?;
    Some(NodeRender {
        render,
        render_plain,
        set_name,
        push_child,
        labels_off: part_slot(pe, labels.getter)?,
        rare_off: part_slot(pe, rare.getter)?,
        children_off: children_offset(pe, push_child)?,
        label_off,
        group_off,
        id_off: rare.offset,
    })
}

/// Where the code uses the texts above.
pub(crate) struct TextUsers {
    sites: FxHashMap<&'static [u8], Vec<(u32, RuntimeFunction)>>,
}

impl TextUsers {
    fn find(pe: &PeImage) -> Self {
        let wanted: Vec<&'static [u8]> = RENDER_TEXTS
            .into_iter()
            .chain([PLAIN_TEXT, NAMED_TEXT, STYLE_TEXT, STYLED_NAME_TEXT, PROFILE_NAME_TEXT])
            .chain([INLINE_NAME_TEXT])
            .chain(crate::avatars::texts())
            .chain(LABEL_TEXTS)
            .chain(GROUP_TEXTS)
            .collect();
        let rdata_rva = pe.rdata.virtual_address;
        let texts: FxHashMap<u32, &'static [u8]> = wanted
            .iter()
            .flat_map(|&text| {
                memmem::find_iter(pe.rdata_bytes(), text)
                    .map(move |at| (rdata_rva + at as u32, text))
            })
            .chain(picture_tables(pe).into_iter().map(|table| (table, PICTURE_TABLE)))
            .collect();
        let mut sites: FxHashMap<&'static [u8], Vec<(u32, RuntimeFunction)>> = FxHashMap::default();
        for (site, target) in lea_sites(pe, |target| texts.contains_key(&target)) {
            if let Some(f) = pe.find_function(site) {
                sites.entry(texts[&target]).or_default().push((site, f));
            }
        }
        Self { sites }
    }

    pub(crate) fn sites(&self, text: &[u8]) -> &[(u32, RuntimeFunction)] {
        self.sites.get(text).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn functions(&self, text: &[u8]) -> FxHashSet<u32> {
        self.sites(text).iter().map(|(_, f)| f.begin_rva).collect()
    }

    pub(crate) fn functions_with_all(&self, texts: &[&[u8]]) -> FxHashSet<u32> {
        let mut found = self.functions(texts[0]);
        for text in &texts[1..] {
            let others = self.functions(text);
            found.retain(|rva| others.contains(rva));
        }
        found
    }

    /// The first `count` functions called after each use of `text`.
    fn calls_after(&self, pe: &PeImage, text: &[u8], count: usize) -> FxHashSet<u32> {
        self.sites(text)
            .iter()
            .flat_map(|&(site, f)| {
                decode(pe, f)
                    .iter()
                    .skip_while(|instr| instr.ip() as u32 != site)
                    .filter_map(call_target)
                    .take(count)
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

fn calls(pe: &PeImage, rva: u32) -> FxHashSet<u32> {
    pe.find_function(rva)
        .map(|f| decode(pe, f).iter().filter_map(call_target).collect())
        .unwrap_or_default()
}

/// A field that a setter writes: the function that hands out the part of the node it is in, and
/// where it is in that part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PartField {
    getter: u32,
    offset: usize,
}

fn parts_written(pe: &PeImage, setter: u32) -> Option<Vec<PartField>> {
    let f = pe.find_function(setter).filter(|f| f.begin_rva == setter && f.len() <= MAX_SETTER_LEN)?;
    let code: Vec<Instruction> = decode(pe, f)
        .into_iter()
        .filter(|instr| instr.mnemonic() != Mnemonic::Nop)
        .collect();
    let fields = code
        .windows(2)
        .filter_map(|pair| {
            let getter = call_target(&pair[0])?;
            let add = &pair[1];
            let is_field = add.mnemonic() == Mnemonic::Add
                && add.op0_register() == Register::RAX
                && add.op1_kind() == OpKind::Immediate32to64;
            let offset = is_field.then(|| add.immediate(1) as usize)?;
            (offset < MAX_PART_SIZE && offset % 8 == 0).then_some(PartField { getter, offset })
        })
        .collect();
    Some(fields)
}

/// Where a node keeps the part that `getter` hands out. The getter first checks if there is one.
fn part_slot(pe: &PeImage, getter: u32) -> Option<usize> {
    let check = decode(pe, pe.find_function(getter)?)
        .into_iter()
        .take(12)
        .find(|instr| {
            instr.mnemonic() == Mnemonic::Cmp
                && instr.op0_kind() == OpKind::Memory
                && instr.memory_base() != Register::RSP
                && instr.memory_base() != Register::RBP
                && instr.op1_kind() == OpKind::Immediate8to64
                && instr.immediate(1) == 0
        })?;
    node_offset(check.memory_displacement64())
}

/// The list starts with room for one child or with where the others are. The count comes after it.
fn children_offset(pe: &PeImage, push_child: u32) -> Option<usize> {
    const COUNT: usize = 0x20;
    const LEN: usize = 8;
    let read: Vec<usize> = decode(pe, pe.find_function(push_child)?)
        .iter()
        .take(14)
        .filter(|instr| {
            instr.mnemonic() == Mnemonic::Mov
                && instr.op1_kind() == OpKind::Memory
                && instr.memory_base() == Register::RCX
        })
        .filter_map(|instr| node_offset(instr.memory_displacement64()))
        .collect();
    let children = read.iter().max()?.checked_sub(COUNT)?;
    read.contains(&(children + LEN)).then_some(children)
}

fn node_offset(displacement: u64) -> Option<usize> {
    usize::try_from(displacement)
        .ok()
        .filter(|off| *off >= 8 && *off < MAX_NODE_SIZE && off % 8 == 0)
}
