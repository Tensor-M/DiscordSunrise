//! Drawing on the nodes of Discord's own UI layer, with stand-ins for Discord's functions.

use parking_lot::{Mutex, MutexGuard};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Instant;
use sunrise_abi::*;
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::dom_mutations::{
    ElementSelector, GuiMutationEngine, GuiMutationOp, GuiMutationRule,
    INTERACTIVITY_ELEMENT_ID_OFFSET, global_mutation_engine, install_div_request_layout_orig_ptr,
    read_div_children, register_global_mutation_engine, sunrise_div_request_layout_detour,
};
use sunrise_gpui::interaction::register_owned_ui_event_sink;
use sunrise_gpui::node_tree::{
    can_draw_on_nodes, install_node_render_orig_ptr, install_node_render_plain_orig_ptr,
    install_nodes_from_locators, install_profile_name_orig_ptr, sunrise_node_render_detour,
    sunrise_node_render_plain_detour, sunrise_profile_name_detour, trust_nodes_again_for_tests,
};
use sunrise_gpui::seams::{
    SeamCoordinator, StyleRefinementPatcher, register_global_seam_coordinator,
};
use sunrise_gpui::splicer::{
    PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET, PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps,
    SimulatedPhoenixHostOps, VNodeMaterializer, register_global_materializer,
};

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
const ACCOUNT: &str = "account-row";
const PLUGIN: &str = "test-plugin";

type Child = [u64; 4];

/// A node behind the counts of its `Rc`, like Discord's `new` returns it.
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

unsafe extern "C" fn mock_push_child(node: *mut u8, child: *const Child) {
    unsafe {
        let mut children = children_of(node);
        children.push(*child);
        write_children(node, children);
    }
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

/// 640 bytes like GPUI's, behind the counts of an `Rc`.
fn new_style(owners: u64) -> *mut u8 {
    let style = Box::leak(Box::new([0u64; HEADER + 80]));
    style[0] = owners;
    style[1] = 1;
    style.as_mut_ptr() as *mut u8
}

/// Discord's copy on write.
unsafe extern "C" fn mock_own_style(slot: *mut usize) -> *mut c_void {
    let own = new_style(1);
    unsafe { slot.write(own as usize) };
    own as *mut c_void
}

/// Discord's copy on write for nodes. Children are shared between the copies.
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

/// Whether somebody wrote into this style.
unsafe fn is_changed(style: *const u8) -> bool {
    let content = unsafe { std::slice::from_raw_parts(style.add(16), 640) };
    content.iter().any(|byte| *byte != 0)
}

#[derive(Default)]
struct Named<'a> {
    key: Option<&'a str>,
    id: Option<&'a str>,
    group: Option<&'a str>,
    label: Option<&'a str>,
    children: usize,
}

fn node(named: Named<'_>) -> *mut u64 {
    let node = new_node();
    unsafe {
        if let Some(key) = named.key {
            mock_set_key(node as *mut c_void, key.as_ptr(), key.len());
        }
        if let Some(id) = named.id {
            write_text(part(node, RARE).add(ID), id);
        }
        if let Some(group) = named.group {
            write_text(part(node, RARE).add(GROUP), group);
        }
        if let Some(label) = named.label {
            write_text(part(node, LABELS).add(LABEL), label);
        }
        for number in 0..named.children {
            mock_push_child(inner(node), &[1, number as u64, 0, 0]);
        }
    }
    node
}

/// The ID on a node that is short enough to be in place, like the ones Sunrise gives.
fn short_id(node: *mut u64) -> Option<String> {
    let rare = unsafe { *word(inner(node), RARE) } as *const u8;
    if rare.is_null() {
        return None;
    }
    let len = unsafe { *rare.add(ID) } as usize;
    (len < 24).then(|| unsafe { text_arg(rare.add(ID + 1), len) }.to_owned())
}

/// The children of a node: numbers for its own, names for the ones Sunrise added.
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
/// Nodes that are drawn while the outer one is.
static INSIDE: Mutex<Vec<usize>> = Mutex::new(Vec::new());
static QUESTIONS: Mutex<Vec<String>> = Mutex::new(Vec::new());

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
    let inside = std::mem::take(&mut *INSIDE.lock());
    for node in inside {
        draw(node as *mut u64);
    }
    // Discord hands plain nodes on to the other renderer.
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

unsafe extern "C" fn mock_layout(_: *mut u8, _: *mut c_void, _: *mut c_void) {}

struct Discord {
    host: Arc<SimulatedPhoenixHostOps>,
    engine: Arc<GuiMutationEngine>,
}

fn discord() -> (MutexGuard<'static, ()>, &'static Discord) {
    static LOCK: Mutex<()> = Mutex::new(());
    static DISCORD: OnceLock<Discord> = OnceLock::new();
    let guard = LOCK.lock();
    let discord = DISCORD.get_or_init(|| {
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
        for (key, layout) in [GLOBAL_NAME_LINE, GLOBAL_NAME_LINE_OTHER].into_iter().zip(&NAME_LINES) {
            let at = layout as *const u64 as usize - BASE;
            locators.globals.insert(key.to_owned(), at as u64);
        }
        install_nodes_from_locators(BASE, &locators, |va| functions[va - BASE - 1].1);
        install_node_render_orig_ptr(mock_render as *mut c_void);
        install_node_render_plain_orig_ptr(mock_render_plain as *mut c_void);
        install_div_request_layout_orig_ptr(mock_layout as *mut c_void);

        let host = Arc::new(SimulatedPhoenixHostOps::new(PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET));
        let patcher = StyleRefinementPatcher::canonical();
        register_global_materializer(Arc::new(VNodeMaterializer::new(host.clone(), patcher)));
        let seams = SeamCoordinator::from_locators(&LocatorTable::default());
        register_global_seam_coordinator(Arc::new(seams));
        register_global_mutation_engine(Arc::new(GuiMutationEngine::new()));
        register_owned_ui_event_sink(|event| {
            if let UiEvent::Submit(ids) = event.event {
                QUESTIONS.lock().push(ids);
            }
        });
        Discord {
            host,
            engine: global_mutation_engine().unwrap(),
        }
    });
    trust_nodes_again_for_tests();
    discord.engine.unregister_plugin_rules(PLUGIN);
    global_decorations().remove_plugin(PLUGIN);
    global_decorations().flush();
    QUESTIONS.lock().clear();
    next_frame(discord);
    (guard, discord)
}

/// Draws a node like Discord does, and returns its children at that moment.
fn draw(node: *mut u64) -> Option<Vec<String>> {
    let before = DRAWN.lock().len();
    let mut out = PhoenixAnyElement::empty();
    let null = std::ptr::null_mut();
    unsafe { sunrise_node_render_detour(&mut out, inner(node), 0, null, null, null, null, null) };
    let mut drawn = DRAWN.lock();
    let is_drawn = drawn.len() > before;
    assert!(is_drawn || out.is_valid(), "a hidden node still needs an element");
    is_drawn.then(|| drawn.pop().unwrap())
}

fn text_node(text: &str) -> Vec<UiNode> {
    vec![UiNode {
        id: 1,
        widget_type: WidgetType::Text(text.to_owned()),
        ..Default::default()
    }]
}

fn rule(rule_id: &str, selector: &str, op: GuiMutationOp) -> GuiMutationRule {
    GuiMutationRule {
        rule_id: rule_id.to_owned(),
        plugin_id: PLUGIN.to_owned(),
        selector: ElementSelector::parse(selector),
        op,
        priority: 0,
        enabled: true,
    }
}

fn append(text: &str) -> GuiMutationOp {
    GuiMutationOp::Append {
        root: 1,
        nodes: text_node(text),
    }
}

/// How many children the element with this name has after layout.
fn lay_out(discord: &Discord, name: &str) -> usize {
    lay_out_as(discord, name, None)
}

fn lay_out_as(discord: &Discord, name: &str, number: Option<u64>) -> usize {
    let host = discord.host.as_ref();
    let mut div = [0; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div);
    unsafe {
        let interactivity = *(div.as_ptr().add(8) as *const *mut u8);
        let id = interactivity.add(INTERACTIVITY_ELEMENT_ID_OFFSET);
        match number {
            Some(number) => {
                id.write(5);
                word(id, 8).write(number);
                write_text(id.add(16), name);
            }
            None => {
                id.write(2);
                write_text(id.add(8), name);
            }
        }
    }
    let mut drawable = [0u64; 0x22];
    let null = std::ptr::null_mut();
    unsafe {
        let start = drawable.as_mut_ptr() as *mut u8;
        std::ptr::copy_nonoverlapping(div.as_ptr(), start.add(0x88), PHOENIX_DIV_SIZE);
        sunrise_div_request_layout_detour(start, null, null);
        // Discord has two places Sunrise listens at, and an element can pass both.
        sunrise_div_request_layout_detour(start, null, null);
        std::ptr::copy_nonoverlapping(start.add(0x88), div.as_mut_ptr(), PHOENIX_DIV_SIZE);
    }
    let children = read_div_children(host, &div).len();
    let element = host.gpui_div_into_any(&mut div);
    host.release_any_element(element);
    children
}

/// Which number the host of this row has.
fn host_of(row: &str) -> String {
    draw(node(Named { group: Some(row), ..Default::default() })).unwrap().pop().unwrap()
}

fn next_frame(discord: &Discord) {
    discord.engine.on_frame_end();
    global_decorations().on_frame_end();
}

fn decorate(prefix: &str) {
    decorate_at(prefix, DecorationPlace::End);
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

fn questions() -> Vec<String> {
    global_decorations().flush();
    std::mem::take(&mut *QUESTIONS.lock())
}

#[test]
fn rules_reach_nodes_by_any_of_their_names() {
    let (_guard, discord) = discord();
    assert!(can_draw_on_nodes());
    let named = |name| {
        [
            Named { key: Some(name), children: 2, ..Default::default() },
            Named { id: Some(name), children: 2, ..Default::default() },
            Named { group: Some(name), children: 2, ..Default::default() },
            Named { label: Some(name), children: 2, ..Default::default() },
        ]
    };
    discord.engine.register_rule(rule("add", "#account-row", append("A")));
    for named in named(ACCOUNT) {
        let children = draw(node(named)).unwrap();
        assert_eq!(children.len(), 3);
        assert!(children[2].starts_with("snr-r"), "{children:?}");
        assert_eq!(lay_out(discord, &children[2]), 1);
    }
    for named in named("account-rows") {
        assert_eq!(draw(node(named)).unwrap(), ["0", "1"]);
    }
    discord.engine.unregister_rule("add");
    for named in named(ACCOUNT) {
        assert_eq!(draw(node(named)).unwrap(), ["0", "1"]);
    }
}

#[test]
fn additions_go_where_the_rule_says() {
    let (_guard, discord) = discord();
    let (root, nodes) = (1, text_node("A"));
    for (op, at) in [
        (GuiMutationOp::Prepend { root, nodes: nodes.clone() }, 0),
        (GuiMutationOp::InsertBefore { anchor_child_index: 1, root, nodes: nodes.clone() }, 1),
        (GuiMutationOp::InsertAfter { anchor_child_index: 1, root, nodes: nodes.clone() }, 2),
        (GuiMutationOp::Append { root, nodes }, 3),
    ] {
        discord.engine.register_rule(rule("add", "#account-row", op));
        let children = draw(node(Named { key: Some(ACCOUNT), children: 3, ..Default::default() }));
        let children = children.unwrap();
        assert_eq!(children.iter().position(|child| child.starts_with("snr-")), Some(at));
        assert_eq!(children.len(), 4);
    }
}

#[test]
fn an_element_that_was_a_node_gets_its_addition_once() {
    let (_guard, discord) = discord();
    discord.engine.register_rule(rule("add", "#account-row", append("A")));
    let named = || Named { key: Some(ACCOUNT), id: Some(ACCOUNT), ..Default::default() };
    assert_eq!(draw(node(named())).unwrap().len(), 1);
    assert_eq!(lay_out(discord, ACCOUNT), 0);
    // An element that never was a node still gets it.
    next_frame(discord);
    assert_eq!(lay_out(discord, ACCOUNT), 1);

    // Discord can draw a copy of a node that was drawn before.
    let twice = node(named());
    assert_eq!(draw(twice).unwrap(), draw(twice).unwrap());
}

#[test]
fn hidden_nodes_are_not_drawn() {
    let (_guard, discord) = discord();
    discord.engine.register_rule(rule("hide", "#account-row", GuiMutationOp::Hide));
    let named = || Named { key: Some(ACCOUNT), ..Default::default() };
    assert_eq!(draw(node(named())), None);
    discord.engine.unregister_rule("hide");
    assert_eq!(draw(node(named())), Some(Vec::new()));
}

#[test]
fn a_parent_tells_apart_nodes_with_the_same_name() {
    let (_guard, discord) = discord();
    discord.engine.register_rule(rule("add", "#account-row #buttons", append("A")));
    let buttons = || node(Named { key: Some("buttons"), ..Default::default() });
    assert_eq!(draw(buttons()).unwrap().len(), 0);

    let inside = buttons();
    INSIDE.lock().push(inside as usize);
    draw(node(Named { key: Some(ACCOUNT), ..Default::default() }));
    assert_eq!(shown(inner(inside)).len(), 1);

    assert_eq!(draw(buttons()).unwrap().len(), 0);
}

#[test]
fn a_row_shows_what_the_plugin_answered_last() {
    let (_guard, discord) = discord();
    const USER: Snowflake = 100_000_000_000_000_001;
    let name = format!("member-row-{USER}-2");
    let row = || draw(node(Named { group: Some(&name), children: 1, ..Default::default() }));
    decorate("member-row-");

    assert_eq!(row().unwrap(), ["0"]);
    assert_eq!(questions(), [format!("[\"{USER}\"]")]);
    row();
    assert!(questions().is_empty(), "one question per row is enough");

    answer(USER, Some("online"));
    let children = row().unwrap();
    assert_eq!(children.len(), 2);
    assert_eq!(lay_out(discord, &children[1]), 1);

    global_decorations().refresh(PLUGIN, 7, Some(vec![USER, 5]));
    assert_eq!(questions(), [format!("[\"{USER}\"]")]);
    assert_eq!(row().unwrap(), children, "the old one stays until the answer is there");
    answer(USER, None);
    assert_eq!(row().unwrap(), ["0"]);
    assert!(questions().is_empty(), "nothing is an answer too");

    global_decorations().refresh(PLUGIN, 7, None);
    row();
    assert_eq!(questions().len(), 1);
    answer(USER, Some("online"));
    global_decorations().remove(PLUGIN, 7);
    global_decorations().flush();
    assert_eq!(row().unwrap(), ["0"]);
}

#[test]
fn a_decorated_element_can_be_a_node_or_not() {
    let (_guard, discord) = discord();
    const MESSAGE: Snowflake = 200_000_000_000_000_002;
    let name = format!("message-content-{MESSAGE}");
    decorate("message-content-");
    lay_out(discord, &name);
    assert_eq!(questions().len(), 1);
    answer(MESSAGE, Some("translated"));
    assert_eq!(lay_out(discord, &name), 1);

    next_frame(discord);
    let named = || Named { key: Some("message-content"), id: Some(&name), ..Default::default() };
    assert_eq!(draw(node(named())).unwrap().len(), 1);
    assert_eq!(lay_out(discord, &name), 0);
}

/// The bar with buttons on a message: Discord gives it a key, and its ID only as a label.
#[test]
fn a_button_goes_behind_the_ones_in_the_bar_of_a_message() {
    let (_guard, discord) = discord();
    const MESSAGE: Snowflake = 200_000_000_000_000_002;
    let name = format!("msg-bar-{MESSAGE}");
    let bar = || {
        let named = Named {
            key: Some("hover-bar-frame"),
            label: Some(&name),
            children: 4,
            ..Default::default()
        };
        draw(node(named)).unwrap()
    };
    decorate("msg-bar-");
    assert_eq!(bar(), ["0", "1", "2", "3"]);
    assert_eq!(questions(), [format!("[\"{MESSAGE}\"]")]);
    let overview = |drawn| [(PLUGIN.to_owned(), "msg-bar-".to_owned(), 1, drawn)];
    assert_eq!(global_decorations().overview(), overview(0));
    answer(MESSAGE, Some("translate"));
    assert_eq!(global_decorations().overview(), overview(1));
    let buttons = bar();
    assert_eq!(buttons[..4], ["0", "1", "2", "3"]);
    assert_eq!(lay_out(discord, &buttons[4]), 1);
}

#[test]
fn old_rows_are_forgotten() {
    let (_guard, _) = discord();
    decorate("member-row-");
    let row = |id: usize| {
        let name = format!("member-row-{id}");
        draw(node(Named { group: Some(&name), ..Default::default() })).unwrap().len()
    };
    for id in 0..5000 {
        row(id);
        answer(id as Snowflake, Some("online"));
        assert_eq!(row(id), 1);
    }
    questions();
    assert_eq!(row(4999), 1);
    assert_eq!(row(0), 0);
    assert_eq!(questions(), ["[\"0\"]"]);
}

#[test]
fn numbers_rest_for_long_before_they_are_used_again() {
    let (_guard, _) = discord();
    let mut last_used = std::collections::HashMap::new();
    let mut shortest_rest = None;
    for round in 1..=9_000_u64 {
        decorate("member-row-");
        let name = format!("member-row-{round}");
        draw(node(Named { group: Some(&name), ..Default::default() }));
        answer(round, Some("online"));
        if let Some(before) = last_used.insert(host_of(&name), round) {
            let rest = round - before;
            shortest_rest = Some(shortest_rest.map_or(rest, |known: u64| known.min(rest)));
        }
        global_decorations().remove(PLUGIN, 7);
        global_decorations().flush();
    }
    assert!(shortest_rest.is_some_and(|rest| rest > 8_000), "{shortest_rest:?}");
}

#[test]
fn buttons_keep_their_id_and_pictures_have_none() {
    let (_guard, discord) = discord();
    let ids = |drawn: UiNode| {
        discord.engine.register_rule(rule(
            "add",
            "#account-row",
            GuiMutationOp::Append { root: 1, nodes: vec![UiNode { id: 1, ..drawn }] },
        ));
        let named = Named { key: Some(ACCOUNT), ..Default::default() };
        let host = draw(node(named)).unwrap().pop().unwrap();
        discord.host.clear_recorded_ids();
        assert_eq!(lay_out(discord, &host), 1);
        discord.host.recorded_ids()
    };
    let text = || WidgetType::Text("A".to_owned());
    assert!(ids(UiNode { widget_type: text(), ..Default::default() }).is_empty());
    let with_tooltip = ids(UiNode {
        widget_type: text(),
        tooltip: Some("B".to_owned()),
        ..Default::default()
    });
    assert_eq!(with_tooltip.len(), 1);
    assert!(!with_tooltip[0].contains("sunrise-"), "nothing to click on: {with_tooltip:?}");
    let button = ids(UiNode { widget_type: text(), on_click: Some(5), ..Default::default() });
    assert!(button[0].starts_with("sunrise-vnode-r"), "{button:?}");
}

#[test]
fn a_changed_style_never_reaches_other_nodes() {
    let (_guard, discord) = discord();
    const MESSAGE: Snowflake = 200_000_000_000_000_002;
    let name = format!("message-content-{MESSAGE}");
    let faded = StyleProps { opacity: Some(0.5), ..Default::default() };
    let styled = |style: *mut u8| {
        let node = node(Named { id: Some(&name), ..Default::default() });
        unsafe { word(inner(node), STYLE).write(style as u64) };
        assert_eq!(draw(node).unwrap().len(), 0);
        unsafe { *word(inner(node), STYLE) as *mut u8 }
    };
    decorate("message-content-");
    assert!(styled(std::ptr::null_mut()).is_null());
    questions();
    global_decorations().set_drawn(
        PLUGIN,
        7,
        vec![Decoration { id: MESSAGE, style: Some(faded.clone()), ..Default::default() }],
    );
    global_decorations().flush();

    let own = new_style(1);
    assert_eq!(styled(own), own, "a style of its own does not need a copy");
    assert!(unsafe { is_changed(own) });
    let shared = new_style(2);
    let copy = styled(shared);
    assert_ne!(copy, shared);
    assert!(unsafe { is_changed(copy) && !is_changed(shared) });
    assert!(unsafe { is_changed(styled(std::ptr::null_mut())) });
    assert_eq!(lay_out(discord, &name), 0);

    global_decorations().remove(PLUGIN, 7);
    global_decorations().flush();
    let op = GuiMutationOp::PatchStyle { style: faded };
    discord.engine.register_rule(rule("fade", "[id^=\"message-content-\"]", op));
    assert!(unsafe { is_changed(styled(new_style(1))) });
    discord.engine.unregister_rule("fade");
    assert!(unsafe { !is_changed(styled(new_style(1))) });
}

fn with_children(node: *mut u64, children: &[*mut u64]) -> *mut u64 {
    for &child in children {
        unsafe { mock_push_child(inner(node), &[0, child as u64, 0, 0]) };
    }
    node
}

/// A node that puts its children next to each other.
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

/// Where Sunrise's node is among the children, if there is one.
fn host_in(node: *mut u64) -> Option<usize> {
    let hosts = unsafe { children_of(inner(node)) };
    hosts.iter().position(|&[kind, node, ..]| {
        kind == 0 && short_id(node as *mut u64).is_some_and(|id| id.starts_with("snr-"))
    })
}

/// Has the plugin's answer ready before the row is drawn.
fn known(prefix: &str, id: Snowflake) {
    decorate_at(prefix, DecorationPlace::Name);
    let name = format!("{prefix}{id}");
    draw(node(Named { group: Some(&name), ..Default::default() }));
    answer(id, Some("online"));
}

#[test]
fn a_drawing_can_go_right_after_the_name() {
    let (_guard, _) = discord();
    known("member-row-", 5);
    let row = |line: *mut u64| {
        let avatar = node(Named { children: 2, ..Default::default() });
        let column = with_children(node(Named::default()), &[line]);
        with_children(
            node(Named { group: Some("member-row-5"), ..Default::default() }),
            &[avatar, column],
        )
    };
    let [tag, badge] = [(); 2].map(|()| node(Named::default()));
    let names = line(&[person(), tag, badge]);
    let shown = row(names);
    draw(shown);
    assert_eq!(host_in(names), Some(1));
    assert_eq!(host_in(shown), None);

    // Without a line around the name, or without a name, the end of a row has to do.
    for without in [node(Named::default()), with_children(node(Named::default()), &[person()])] {
        let column = row(without);
        draw(column);
        assert_eq!(host_in(column), None, "it would get a line of its own");
        let shown = line(&[without]);
        unsafe { write_text(part(shown, RARE).add(GROUP), "member-row-5") };
        draw(shown);
        assert_eq!(host_in(shown), Some(1));
    }
}

/// The first line of a message: something that is always there, the name, and what follows.
fn text_line(layout: &'static u64, children: &[*mut u64]) -> *mut u64 {
    let line = with_children(node(Named::default()), children);
    unsafe {
        let rare = part(line, RARE);
        word(rare, LAYOUT - 8).write(1);
        word(rare, LAYOUT).write(layout as *const u64 as u64);
    }
    line
}

#[test]
fn in_a_message_it_goes_between_the_name_and_the_time() {
    let (_guard, _) = discord();
    known("message-header-", 7);
    let plain = || node(Named::default());
    let label = |header: *mut u64| unsafe {
        write_text(part(header, LABELS).add(LABEL), "message-header-7");
        header
    };
    for layout in &NAME_LINES {
        let line = text_line(layout, &[plain(), plain(), plain()]);
        let header = label(with_children(plain(), &[with_children(plain(), &[line])]));
        draw(header);
        assert_eq!(host_in(line), Some(2));
        draw(header);
        assert_eq!(unsafe { children_of(inner(line)) }.len(), 4, "only once");
        assert_eq!(host_in(header), None);

        let line = label(text_line(layout, &[plain(), plain()]));
        draw(line);
        assert_eq!(host_in(line), Some(2));
    }
    static OTHER: u64 = 3;
    let other = text_line(&OTHER, &[plain(), plain(), plain()]);
    let header = label(with_children(plain(), &[other]));
    draw(header);
    assert_eq!([host_in(header), host_in(other)], [None, None], "better nothing than another line");
}

#[test]
fn a_row_that_discord_keeps_is_not_written_to() {
    let (_guard, _) = discord();
    known("member-row-", 5);
    let names = line(&[person()]);
    let row = node(Named { group: Some("member-row-5"), ..Default::default() });
    with_children(row, &[names]);
    unsafe { names.write(2) };
    draw(row);
    let drawn = unsafe { children_of(inner(row)) }[0][1] as *mut u64;
    assert_ne!(drawn, names);
    assert_eq!(host_in(drawn), Some(1));
    assert_eq!(host_in(names), None);
}

#[test]
fn messages_and_profiles_have_their_name_elsewhere() {
    let (_guard, discord) = discord();
    known("message-header-", 7);
    let author = node(Named { label: Some("message-author-7"), ..Default::default() });
    let header = line(&[author, node(Named::default())]);
    unsafe { write_text(part(header, LABELS).add(LABEL), "message-header-7") };
    draw(header);
    assert_eq!(host_in(header), Some(1));

    static BUILT: Mutex<usize> = Mutex::new(0);
    unsafe extern "C" fn build(
        _: *const u8,
        _: *mut c_void,
        _: *mut c_void,
        _: *mut c_void,
    ) -> *mut c_void {
        *BUILT.lock() as *mut c_void
    }
    known("profile-card-", 9);
    let mut profile = [0u64; 128];
    profile[PROFILE_USER / 8] = 9;
    for which in 0..2 {
        install_profile_name_orig_ptr(which, build as *mut c_void);
        let block = || line(&[node(Named { key: Some("profile-name"), ..Default::default() })]);
        let shown = block();
        *BUILT.lock() = shown as usize;
        let null = std::ptr::null_mut();
        let profile = profile.as_ptr() as *const u8;
        let build = [sunrise_profile_name_detour::<0>, sunrise_profile_name_detour::<1>][which];
        assert_eq!(unsafe { build(profile, null, null, null) }, shown as *mut c_void);
        draw(shown);
        assert_eq!(host_in(shown), Some(1));

        // Something else can be at the same place in the next frame.
        let other = block();
        *BUILT.lock() = other as usize;
        unsafe { build(profile, null, null, null) };
        next_frame(discord);
        draw(other);
        assert_eq!(host_in(other), None);
    }
}

#[test]
fn elements_with_a_number_count_as_named() {
    let (_guard, discord) = discord();
    const CHANNEL: u64 = 300_000_000_000_000_003;
    decorate("dm-name-box-");
    lay_out_as(discord, "dm-name-box", Some(CHANNEL));
    assert_eq!(questions(), [format!("[\"{CHANNEL}\"]")]);
    answer(CHANNEL, Some("online"));
    assert_eq!(lay_out_as(discord, "dm-name-box", Some(CHANNEL)), 1);
    assert_eq!(lay_out_as(discord, "dm-name-tip", Some(CHANNEL)), 0);
}

#[test]
fn a_node_that_looks_wrong_turns_drawing_off() {
    let (_guard, discord) = discord();
    discord.engine.register_rule(rule("add", "#account-row", append("A")));
    let named = || Named { key: Some(ACCOUNT), children: 2, ..Default::default() };
    let strange = node(named());
    unsafe { word(inner(strange), RARE).write(0x1234_5678_9ABC_DEF1) };
    assert_eq!(draw(strange).unwrap(), ["0", "1"]);
    assert_eq!(draw(node(named())).unwrap(), ["0", "1"]);
    assert!(!can_draw_on_nodes());
}

/// `cargo test --workspace --test node_tests cost -- --ignored --nocapture`
#[test]
#[ignore = "prints what the hook costs"]
fn cost() {
    let (_guard, discord) = discord();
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
        ("member row", node(Named { group: Some("member-row-100000000000000001"), children: 1, ..Default::default() })),
    ];
    let render = |node: *mut u64| {
        let mut out = PhoenixAnyElement::empty();
        let null = std::ptr::null_mut();
        unsafe extern "C" fn nothing(
            out: *mut PhoenixAnyElement, _: *mut u8, _: *mut c_void, _: *mut c_void,
            _: *mut c_void, _: *mut c_void, _: *mut c_void,
        ) -> *mut PhoenixAnyElement {
            out
        }
        install_node_render_plain_orig_ptr(nothing as *mut c_void);
        unsafe { sunrise_node_render_plain_detour(&mut out, inner(node), null, null, null, null, null) };
    };
    for (what, node) in nodes {
        time(&format!("off, {what}"), &mut || render(node));
    }
    decorate("member-row-");
    discord.engine.register_rule(rule("add", "#account-row", append("A")));
    render(nodes[2].1);
    answer(100_000_000_000_000_001, Some("online"));
    for (what, node) in nodes {
        time(&format!("on, {what}"), &mut || render(node));
    }
    let name = shown(inner(nodes[2].1)).pop().unwrap();
    global_decorations().remove(PLUGIN, 7);
    global_decorations().flush();
    next_frame(discord);
    install_node_render_plain_orig_ptr(mock_render_plain as *mut c_void);
    known("member-row-", 100_000_000_000_000_001);
    let plain = |count| -> Vec<*mut u64> { (0..count).map(|_| node(Named::default())).collect() };
    let avatar = with_children(node(Named::default()), &plain(3));
    let names = line(&[person(), node(Named::default())]);
    let column = with_children(node(Named::default()), &[names, line(&plain(2))]);
    let row = with_children(
        node(Named { group: Some("member-row-100000000000000001"), ..Default::default() }),
        &[avatar, column],
    );
    time("on, member row, beside the name", &mut || render(row));
    assert_eq!(host_in(names), Some(1));
    let time_layout = |what: &str, name: &str| {
        let started = Instant::now();
        for _ in 0..20_000 {
            lay_out(discord, name);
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
    let row = UiNode { id: 4, children: vec![1, 2, 3], ..Default::default() };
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
