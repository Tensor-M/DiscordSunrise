//! Dedicated microbenchmark measuring Phoenix node-render and layout detour overhead.
//!
//! Run explicitly with:
//! `cargo bench -p sunrise-gpui --bench node_hook_cost_bench`

use std::ffi::c_void;
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use sunrise_abi::*;
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::dom_mutations::{
    ElementSelector, GuiMutationEngine, GuiMutationOp, GuiMutationRule, global_mutation_engine,
    install_div_request_layout_orig_ptr, register_global_mutation_engine,
};
use sunrise_gpui::node_tree::{
    install_node_render_orig_ptr, install_node_render_plain_orig_ptr, install_nodes_from_locators,
    sunrise_node_render_detour, sunrise_node_render_plain_detour, trust_nodes_again_for_tests,
};
use sunrise_gpui::seams::{
    SeamCoordinator, StyleRefinementPatcher, register_global_seam_coordinator,
};
use sunrise_gpui::splicer::{
    PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET, PhoenixAnyElement, SimulatedPhoenixHostOps,
    VNodeMaterializer, register_global_materializer,
};
use sunrise_gpui::test_support::{DrawableDivLayoutBuilder, mock_div_request_layout_noop};

const WORDS: usize = 34;
const HEADER: usize = 2;
const LABELS: usize = 0x70;
const RARE: usize = 0xA8;
const CHILDREN: usize = 0xB0;
const STYLE: usize = 0x68;
const ROLE: usize = 0xFB;
const ROLE_OF_NAMES: u8 = 4;
const PROFILE_USER: usize = 0x258;
const LAYOUT: usize = 0x210;
static NAME_LINES: [u64; 2] = [1, 2];
const PART_WORDS: usize = 96;
const LABEL: usize = 0x198;
const GROUP: usize = 0x120;
const ID: usize = 0x198;
const PLUGIN: &str = "bench-plugin";

type Child = [u64; 4];

fn new_node() -> *mut u64 {
    let node = Box::leak(Box::new([0u64; WORDS])).as_mut_ptr();
    unsafe {
        node.write(1);
        node.add(1).write(1);
        node.add(HEADER).write(2);
    }
    node
}

fn inner(node: *mut u64) -> *mut u8 {
    unsafe { node.add(HEADER) as *mut u8 }
}

unsafe fn word(at: *mut u8, offset: usize) -> *mut u64 {
    unsafe { at.add(offset) as *mut u64 }
}

unsafe fn write_text(at: *mut u8, text: &str) {
    unsafe {
        if text.len() < 24 {
            at.write(text.len() as u8);
            std::ptr::copy_nonoverlapping(text.as_ptr(), at.add(1), text.len());
            return;
        }
        let counted: Vec<u8> = [[0; 16].as_slice(), text.as_bytes()].concat();
        let counted = Box::leak(counted.into_boxed_slice());
        at.write(25);
        word(at, 8).write(counted.as_ptr() as u64);
        word(at, 16).write(text.len() as u64);
    }
}

unsafe fn part(node: *mut u64, slot: usize) -> *mut u8 {
    unsafe {
        let slot = word(inner(node), slot);
        if *slot == 0 {
            let part = Box::leak(Box::new([0u64; PART_WORDS])).as_mut_ptr() as *mut u8;
            part.add(GROUP).write(0xFF);
            part.add(ID).write(0xFF - u8::from(slot.addr() == word(inner(node), RARE).addr()));
            *slot = part as u64;
        }
        *slot as *mut u8
    }
}

unsafe fn text_arg<'a>(text: *const u8, len: usize) -> &'a str {
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(text, len) }).unwrap()
}

unsafe extern "C" fn mock_new() -> *mut c_void {
    new_node() as *mut c_void
}

unsafe extern "C" fn mock_set_key(node: *mut c_void, text: *const u8, len: usize) -> *mut c_void {
    unsafe {
        let at = inner(node as *mut u64);
        word(at, 0).write(0);
        write_text(at.add(8), text_arg(text, len));
    }
    node
}

unsafe extern "C" fn mock_set_name(node: *mut c_void, text: *const u8, len: usize) -> *mut c_void {
    unsafe { write_text(part(node as *mut u64, RARE).add(ID), text_arg(text, len)) };
    node
}

unsafe fn write_children(node: *mut u8, children: Vec<Child>) {
    unsafe {
        let list = node.add(CHILDREN);
        if let [only] = children[..] {
            (list as *mut Child).write(only);
        } else if children.len() > 1 {
            word(list, 0).write(children.as_ptr() as u64);
            word(list, 8).write(children.len() as u64);
        }
        word(list, 0x20).write(children.len() as u64);
        std::mem::forget(children);
    }
}

unsafe fn children_of(node: *mut u8) -> Vec<Child> {
    unsafe {
        let list = node.add(CHILDREN);
        let count = *word(list, 0x20) as usize;
        let start = if count < 2 { list as u64 } else { *word(list, 0) };
        std::slice::from_raw_parts(start as *const Child, count).to_vec()
    }
}

unsafe extern "C" fn mock_push_child(node: *mut u8, child: *const Child) {
    unsafe {
        let mut children = children_of(node);
        children.push(*child);
        write_children(node, children);
    }
}

fn new_style(owners: u64) -> *mut u8 {
    let style = Box::leak(Box::new([0u64; HEADER + 80]));
    style[0] = owners;
    style[1] = 1;
    style.as_mut_ptr() as *mut u8
}

unsafe extern "C" fn mock_own_style(slot: *mut usize) -> *mut c_void {
    let own = new_style(1);
    unsafe { slot.write(own as usize) };
    own as *mut c_void
}

unsafe extern "C" fn mock_own_node(slot: *mut usize) -> *mut u8 {
    unsafe {
        let shared = slot.read() as *mut u64;
        if shared.read() != 1 {
            shared.write(shared.read() - 1);
            let own = new_node();
            std::ptr::copy_nonoverlapping(shared.add(HEADER), own.add(HEADER), WORDS - HEADER);
            write_children(inner(own), children_of(inner(shared)));
            for [kind, node, ..] in children_of(inner(own)) {
                if kind == 0 {
                    *(node as *mut u64) += 1;
                }
            }
            slot.write(own as usize);
        }
        inner(slot.read() as *mut u64)
    }
}

#[derive(Default)]
struct Named<'a> {
    key: Option<&'a str>,
    group: Option<&'a str>,
    children: usize,
}

fn node(named: Named<'_>) -> *mut u64 {
    let node = new_node();
    unsafe {
        if let Some(key) = named.key {
            mock_set_key(node as *mut c_void, key.as_ptr(), key.len());
        }
        if let Some(group) = named.group {
            write_text(part(node, RARE).add(GROUP), group);
        }
        for number in 0..named.children {
            mock_push_child(inner(node), &[1, number as u64, 0, 0]);
        }
    }
    node
}

fn short_id(node: *mut u64) -> Option<String> {
    let rare = unsafe { *word(inner(node), RARE) } as *const u8;
    if rare.is_null() {
        return None;
    }
    let len = unsafe { *rare.add(ID) } as usize;
    (len < 24).then(|| unsafe { text_arg(rare.add(ID + 1), len) }.to_owned())
}

fn shown(node: *mut u8) -> Vec<String> {
    unsafe { children_of(node) }
        .into_iter()
        .map(|[kind, value, ..]| {
            if kind == 1 {
                return value.to_string();
            }
            short_id(value as *mut u64).unwrap_or_default()
        })
        .collect()
}

static DRAWN: Mutex<Vec<Vec<String>>> = Mutex::new(Vec::new());

unsafe extern "C" fn mock_render(
    out: *mut PhoenixAnyElement,
    node: *mut u8,
    _flag: u32,
    limits: *mut c_void,
    path: *mut c_void,
    scope: *mut c_void,
    window: *mut c_void,
    app: *mut c_void,
) -> *mut PhoenixAnyElement {
    unsafe { sunrise_node_render_plain_detour(out, node, limits, path, scope, window, app) }
}

unsafe extern "C" fn mock_render_plain(
    out: *mut PhoenixAnyElement,
    node: *mut u8,
    _limits: *mut c_void,
    _path: *mut c_void,
    _scope: *mut c_void,
    _window: *mut c_void,
    _app: *mut c_void,
) -> *mut PhoenixAnyElement {
    DRAWN.lock().push(shown(node));
    out
}

fn draw(node: *mut u64) {
    let mut out = PhoenixAnyElement::empty();
    let null = std::ptr::null_mut();
    unsafe { sunrise_node_render_detour(&mut out, inner(node), 0, null, null, null, null, null) };
}

fn text_node(text: &str) -> Vec<UiNode> {
    vec![UiNode {
        id: 1,
        widget_type: WidgetType::Text(text.to_owned()),
        ..Default::default()
    }]
}

fn with_children(node: *mut u64, children: &[*mut u64]) -> *mut u64 {
    for &child in children {
        unsafe { mock_push_child(inner(node), &[0, child as u64, 0, 0]) };
    }
    node
}

fn line(children: &[*mut u64]) -> *mut u64 {
    let line = with_children(node(Named::default()), children);
    let style = new_style(1);
    unsafe {
        style.add(16 + 631).write(1);
        style.add(16 + 632).write(0);
        word(inner(line), STYLE).write(style as u64);
    }
    line
}

fn person() -> *mut u64 {
    let name = node(Named::default());
    unsafe { inner(name).add(ROLE).write(ROLE_OF_NAMES) };
    name
}

fn host_in(node: *mut u64) -> Option<usize> {
    let hosts = unsafe { children_of(inner(node)) };
    hosts.iter().position(|&[kind, node, ..]| {
        kind == 0 && short_id(node as *mut u64).is_some_and(|id| id.starts_with("snr-"))
    })
}

fn decorate_at(prefix: &str, place: DecorationPlace) {
    global_decorations().add(DecoratorSpec {
        plugin_id: PLUGIN.to_owned(),
        handler_id: 7,
        prefix: prefix.to_owned(),
        place,
    });
}

fn answer(id: Snowflake, text: Option<&str>) {
    let decoration = Decoration {
        id,
        root: text.map(|_| 1),
        nodes: text.map(text_node).unwrap_or_default(),
        style: None,
    };
    global_decorations().set_drawn(PLUGIN, 7, vec![decoration]);
    global_decorations().flush();
}

fn main() {
    let mut locators = LocatorTable::default();
    let functions: [(&str, usize); 6] = [
        (RVA_NODE_V_FLEX, mock_new as *const () as usize),
        (RVA_NODE_SET_ID, mock_set_key as *const () as usize),
        (RVA_NODE_SET_NAME, mock_set_name as *const () as usize),
        (RVA_NODE_PUSH_CHILD, mock_push_child as *const () as usize),
        (RVA_NODE_OWN_STYLE, mock_own_style as *const () as usize),
        (RVA_NODE_OWN, mock_own_node as *const () as usize),
    ];
    for (at, (key, _)) in functions.iter().enumerate() {
        locators.rvas.insert((*key).to_owned(), at as u64 + 1);
    }
    for (key, offset) in [
        (OFF_NODE_LABELS, LABELS),
        (OFF_NODE_RARE, RARE),
        (OFF_NODE_CHILDREN, CHILDREN),
        (OFF_NODE_LABELS_NAME, LABEL),
        (OFF_NODE_RARE_GROUP, GROUP),
        (OFF_NODE_RARE_ID, ID),
        (OFF_NODE_STYLE, STYLE),
        (OFF_NODE_ROLE, ROLE),
        (OFF_NODE_RARE_LAYOUT, LAYOUT),
        (OFF_NODE_ROLE_OF_NAMES, ROLE_OF_NAMES.into()),
        (OFF_PROFILE_USER, PROFILE_USER),
    ] {
        locators.struct_offsets.insert(key.to_owned(), offset);
    }
    const BASE: usize = 0x20000;
    for (key, layout) in [GLOBAL_NAME_LINE, GLOBAL_NAME_LINE_OTHER]
        .into_iter()
        .zip(&NAME_LINES)
    {
        let at = layout as *const u64 as usize - BASE;
        locators.globals.insert(key.to_owned(), at as u64);
    }
    install_nodes_from_locators(BASE, &locators, |va| functions[va - BASE - 1].1);
    install_node_render_orig_ptr(mock_render as *mut c_void);
    install_node_render_plain_orig_ptr(mock_render_plain as *mut c_void);
    install_div_request_layout_orig_ptr(mock_div_request_layout_noop as *mut c_void);

    let host = Arc::new(SimulatedPhoenixHostOps::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET));
    let patcher = StyleRefinementPatcher::canonical();
    register_global_materializer(Arc::new(VNodeMaterializer::new(host.clone(), patcher)));
    let seams = SeamCoordinator::from_locators(&LocatorTable::default());
    register_global_seam_coordinator(Arc::new(seams));
    register_global_mutation_engine(Arc::new(GuiMutationEngine::new()));
    let engine = global_mutation_engine().expect("global mutation engine");
    trust_nodes_again_for_tests();

    const ROUNDS: u32 = 200_000;
    let time = |what: &str, run: &mut dyn FnMut()| {
        let started = Instant::now();
        for _ in 0..ROUNDS {
            run();
        }
        println!("{what}: {:?}", started.elapsed() / ROUNDS);
    };
    let nodes = [
        ("no name", node(Named { children: 1, ..Default::default() })),
        ("other name", node(Named { key: Some("control"), children: 1, ..Default::default() })),
        (
            "member row",
            node(Named {
                group: Some("member-row-100000000000000001"),
                children: 1,
                ..Default::default()
            }),
        ),
    ];
    let render = |node: *mut u64| {
        let mut out = PhoenixAnyElement::empty();
        let null = std::ptr::null_mut();
        unsafe extern "C" fn nothing(
            out: *mut PhoenixAnyElement,
            _: *mut u8,
            _: *mut c_void,
            _: *mut c_void,
            _: *mut c_void,
            _: *mut c_void,
            _: *mut c_void,
        ) -> *mut PhoenixAnyElement {
            out
        }
        install_node_render_plain_orig_ptr(nothing as *mut c_void);
        unsafe {
            sunrise_node_render_plain_detour(&mut out, inner(node), null, null, null, null, null)
        };
    };
    for (what, node) in nodes {
        time(&format!("off, {what}"), &mut || render(node));
    }
    decorate_at("member-row-", DecorationPlace::End);
    engine.register_rule(GuiMutationRule {
        rule_id: "add".to_owned(),
        plugin_id: PLUGIN.to_owned(),
        selector: ElementSelector::parse("#account-row"),
        op: GuiMutationOp::Append {
            root: 1,
            nodes: text_node("A"),
        },
        priority: 0,
        enabled: true,
    });
    render(nodes[2].1);
    answer(100_000_000_000_000_001, Some("online"));
    for (what, node) in nodes {
        time(&format!("on, {what}"), &mut || render(node));
    }
    let name = shown(inner(nodes[2].1)).pop().unwrap();
    global_decorations().remove(PLUGIN, 7);
    global_decorations().flush();
    engine.on_frame_end();
    global_decorations().on_frame_end();
    install_node_render_plain_orig_ptr(mock_render_plain as *mut c_void);
    decorate_at("member-row-", DecorationPlace::Name);
    draw(node(Named {
        group: Some("member-row-100000000000000001"),
        ..Default::default()
    }));
    answer(100_000_000_000_000_001, Some("online"));
    let plain = |count| -> Vec<*mut u64> { (0..count).map(|_| node(Named::default())).collect() };
    let avatar = with_children(node(Named::default()), &plain(3));
    let names = line(&[person(), node(Named::default())]);
    let column = with_children(node(Named::default()), &[names, line(&plain(2))]);
    let row = with_children(
        node(Named {
            group: Some("member-row-100000000000000001"),
            ..Default::default()
        }),
        &[avatar, column],
    );
    time("on, member row, beside the name", &mut || render(row));
    assert_eq!(host_in(names), Some(1));
    let time_layout = |what: &str, name: &str| {
        let started = Instant::now();
        for _ in 0..20_000 {
            DrawableDivLayoutBuilder::named(host.as_ref(), name)
                .passes(2)
                .run_layout();
        }
        println!("{what}: {:?}", started.elapsed() / 20_000);
    };
    time_layout("laying out an element without anything", "control");
    time_layout("laying out one with a text", &name);
    let icon = |id| UiNode {
        id,
        widget_type: WidgetType::Icon("sunrise/test/phone.svg".to_owned()),
        tooltip: Some("Phone".to_owned()),
        ..Default::default()
    };
    let row = UiNode {
        id: 4,
        children: vec![1, 2, 3],
        ..Default::default()
    };
    let icons = Decoration {
        id: 100_000_000_000_000_001,
        root: Some(4),
        nodes: vec![icon(1), icon(2), icon(3), row],
        style: None,
    };
    global_decorations().set_drawn(PLUGIN, 7, vec![icons]);
    global_decorations().flush();
    time_layout("laying out one with three icons", &name);
    install_node_render_plain_orig_ptr(mock_render_plain as *mut c_void);
}
