use parking_lot::{Mutex, MutexGuard};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::OnceLock;
use std::time::Instant;
use sunrise_abi::*;
use sunrise_gpui::avatar_dots::{
    AvatarCounts, avatar_counts, avatars_of_strangers, can_replace_dots,
    install_gpui_avatar_orig_ptr, install_native_avatar_orig_ptr, install_node_avatar_orig_ptr,
    install_panel_avatar_orig_ptr, install_person_picture, install_profile_avatar_orig_ptr,
    sunrise_gpui_avatar_detour, sunrise_native_avatar_detour, sunrise_node_avatar_detour,
    sunrise_panel_avatar_detour, sunrise_profile_avatar_detour,
};
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::dom_mutations::{
    ElementSelector, GuiMutationEngine, GuiMutationOp, GuiMutationRule, global_mutation_engine,
    install_div_request_layout_orig_ptr, register_global_mutation_engine,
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
use sunrise_gpui::test_support::{
    DrawableDivLayoutBuilder, PhoenixElementId, mock_div_request_layout_noop,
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
        install_nodes_from_locators(BASE, &locators, |va| Some(functions[va - BASE - 1].1));
        install_node_render_orig_ptr(mock_render as *mut c_void);
        install_node_render_plain_orig_ptr(mock_render_plain as *mut c_void);
        install_div_request_layout_orig_ptr(mock_div_request_layout_noop as *mut c_void);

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

fn lay_out(discord: &Discord, name: &str) -> usize {
    lay_out_as(discord, name, None)
}

fn lay_out_as(discord: &Discord, name: &str, number: Option<u64>) -> usize {
    let element_id = match number {
        Some(number) => PhoenixElementId::Numbered(name, number),
        None => PhoenixElementId::Named(name),
    };
    DrawableDivLayoutBuilder::new(discord.host.as_ref(), element_id)
        .passes(2)
        .run_layout()
}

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
    discord.engine.unregister_rule(PLUGIN, "add");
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
fn a_name_deeper_inside_can_be_the_place() {
    let (_guard, discord) = discord();
    let before = |name: &str| GuiMutationOp::InsertBeforeName {
        name: name.into(),
        root: 1,
        nodes: text_node("A"),
    };
    let place = |names: &[&str]| {
        names.iter().position(|name| name.starts_with("snr-r"))
    };
    discord.engine.register_rule(rule("add", "#account-row", before("settings")));
    let account = || {
        let row = node(Named { key: Some(ACCOUNT), children: 1, ..Default::default() });
        let buttons = node(Named { key: Some("buttons"), children: 2, ..Default::default() });
        let settings = node(Named { key: Some("settings"), ..Default::default() });
        unsafe {
            mock_push_child(inner(buttons), &[0, settings as u64, 0, 0]);
            mock_push_child(inner(row), &[0, buttons as u64, 0, 0]);
        }
        (row, buttons)
    };
    let inside = |row: *mut u64| unsafe {
        let [_, buttons, ..] = children_of(inner(row))[1];
        shown(inner(buttons as *mut u64))
    };

    let (row, _) = account();
    for _ in 0..2 {
        assert_eq!(draw(row).unwrap().len(), 2, "nothing is added to the row itself");
        let buttons = inside(row);
        let names: Vec<&str> = buttons.iter().map(String::as_str).collect();
        assert_eq!((names.len(), place(&names)), (4, Some(2)), "{names:?}");
    }
    assert_eq!(lay_out(discord, &inside(row)[2]), 1);

    let (row, shared) = account();
    unsafe { *shared += 1 };
    draw(row);
    assert_eq!(inside(row).len(), 4);
    assert_eq!(shown(inner(shared)).len(), 3, "somebody else still uses it");

    discord.engine.register_rule(rule("add", "#account-row", before("missing")));
    let (row, _) = account();
    let names = draw(row).unwrap();
    assert_eq!(names.len(), 3);
    assert!(names[2].starts_with("snr-r"), "{names:?}");
}

#[test]
fn an_addition_is_see_through_until_it_is_filled() {
    const OPACITY: usize = 256;
    let (_guard, discord) = discord();
    discord.engine.register_rule(rule("add", "#account-row", append("A")));
    let row = node(Named { id: Some(ACCOUNT), children: 1, ..Default::default() });
    draw(row).unwrap();
    let [_, slot, ..] = unsafe { children_of(inner(row)) }.pop().unwrap();
    let style = unsafe { *word(inner(slot as *mut u64), STYLE) } as *const u8;
    assert!(!style.is_null());
    let opacity = unsafe { style.add(16 + OPACITY).cast::<(u32, f32)>().read() };
    assert_eq!(opacity, (1, 0.0), "Discord leaves the id out of a box that has nothing special");
}

#[test]
fn an_element_that_was_a_node_gets_its_addition_once() {
    let (_guard, discord) = discord();
    discord.engine.register_rule(rule("add", "#account-row", append("A")));
    let named = || Named { key: Some(ACCOUNT), id: Some(ACCOUNT), ..Default::default() };
    assert_eq!(draw(node(named())).unwrap().len(), 1);
    assert_eq!(lay_out(discord, ACCOUNT), 0);
    next_frame(discord);
    assert_eq!(lay_out(discord, ACCOUNT), 1);

    let twice = node(named());
    assert_eq!(draw(twice).unwrap(), draw(twice).unwrap());
}

#[test]
fn hidden_nodes_are_not_drawn() {
    let (_guard, discord) = discord();
    discord.engine.register_rule(rule("hide", "#account-row", GuiMutationOp::Hide));
    let named = || Named { key: Some(ACCOUNT), ..Default::default() };
    assert_eq!(draw(node(named())), None);
    discord.engine.unregister_rule(PLUGIN, "hide");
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
fn a_button_goes_before_the_last_one_in_the_bar_of_a_message() {
    let (_guard, discord) = discord();
    const MESSAGE: Snowflake = 200_000_000_000_000_003;
    let name = format!("msg-bar-{MESSAGE}");
    let bar = |buttons: &[&str]| {
        let named = Named { key: Some("hover-bar-frame"), label: Some(&name), ..Default::default() };
        let bar = node(named);
        for key in buttons {
            let slot = node(Named { id: Some(key), ..Default::default() });
            let button = node(Named { key: Some(key), ..Default::default() });
            unsafe {
                mock_push_child(inner(slot), &[0, button as u64, 0, 0]);
                mock_push_child(inner(bar), &[0, slot as u64, 0, 0]);
            }
        }
        draw(bar).unwrap()
    };
    let place = |without: Option<&str>| DecorationPlace::Before {
        names: ["more", "delete"].map(str::to_owned).to_vec(),
        without: without.map(str::to_owned),
    };
    let normal = ["react", "reply", "forward", "more"];
    let with_shift = ["pin", "react", "reply", "forward", "delete"];
    let without_rights = ["react", "reply", "forward"];

    decorate_at("msg-bar-", place(None));
    assert_eq!(bar(&normal), normal);
    questions();
    answer(MESSAGE, Some("translate"));
    let buttons = bar(&normal);
    let button = buttons[3].clone();
    assert_eq!(lay_out(discord, &button), 1);
    let button = button.as_str();
    assert_eq!(buttons, ["react", "reply", "forward", button, "more"]);
    assert_eq!(bar(&with_shift), ["pin", "react", "reply", "forward", button, "delete"]);
    assert_eq!(bar(&without_rights), ["react", "reply", "forward", button]);

    decorate_at("msg-bar-", place(Some("more")));
    bar(&normal);
    questions();
    answer(MESSAGE, Some("translate"));
    assert_eq!(bar(&normal), normal);
    let buttons = bar(&with_shift);
    assert_eq!(buttons.len(), with_shift.len() + 1);
    assert_eq!(buttons[5], "delete");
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
    discord.engine.unregister_rule(PLUGIN, "fade");
    assert!(unsafe { !is_changed(styled(new_style(1))) });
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

struct Avatar {
    words: Box<[u64; 64]>,
    layout: AvatarLayout,
}

const IDLE: u8 = 1;
const OFFLINE: u8 = 3;
const AVATAR_COLOR: u32 = 0xF0B232FF;

impl Avatar {
    fn new(layout: AvatarLayout, picture: &str, name: &str) -> Self {
        let mut avatar = Self { words: Box::new([0; 64]), layout };
        let is_gpui = layout == GPUI_AVATAR;
        unsafe {
            if !is_gpui {
                write_text(avatar.at(layout.picture), picture);
            } else if let Some(shown) = picture.strip_prefix(PLAYER) {
                word(avatar.at(0), GPUI_AVATAR_PLAYER).write(player(shown) as u64);
            } else if let Some(person) = picture.strip_prefix(PERSON_PICTURE) {
                (avatar.at(layout.picture) as *mut [u64; 3]).write(person_picture(person));
            }
            match (is_gpui, name.strip_prefix("dm-avatar-")) {
                (true, Some(number)) => {
                    avatar.at(layout.name).write(5);
                    word(avatar.at(layout.name), 8).write(number.parse().unwrap());
                    write_text(avatar.at(layout.name + 16), "dm-avatar");
                }
                (true, None) if name == "user-panel-avatar" => {
                    avatar.at(layout.name).write(0xFF);
                    avatar.at(GPUI_AVATAR_OTHER_NAME).write(2);
                    write_text(avatar.at(GPUI_AVATAR_OTHER_NAME + 8), name);
                }
                (true, None) => {
                    avatar.at(layout.name).write(2);
                    write_text(avatar.at(layout.name + 8), name);
                }
                (false, _) => write_text(avatar.at(layout.name), name),
            }
        }
        avatar.set(layout.size, 3).set(layout.status, IDLE)
    }

    fn at(&mut self, offset: usize) -> *mut u8 {
        unsafe { (self.words.as_mut_ptr() as *mut u8).add(AVATAR_COLORS_SIZE + offset) }
    }

    fn set(mut self, offset: usize, value: u8) -> Self {
        unsafe { self.at(offset).write(value) };
        self
    }

    fn dot_color(&mut self) -> (u8, u32) {
        let layout = self.layout;
        unsafe {
            let color = self.at(layout.dot_color) as *const u32;
            (*self.at(layout.has_dot_color), color.read())
        }
    }
}

static DOT_SEEN: Mutex<Option<(u8, u32)>> = Mutex::new(None);
static IS_NATIVE: Mutex<bool> = Mutex::new(true);
const SEEN: (u8, u32) = (0, 0);
const HIDDEN: (u8, u32) = (1, 0);

unsafe fn draw_avatar(out: *mut PhoenixAnyElement, dot: (u8, u32)) -> *mut c_void {
    let host = DISCORDS_HOST.get().unwrap();
    *DOT_SEEN.lock() = Some(dot);
    let mut div = [0; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut div);
    unsafe { out.write(host.gpui_div_into_any(&mut div)) };
    out as *mut c_void
}

static DISCORDS_HOST: OnceLock<Arc<SimulatedPhoenixHostOps>> = OnceLock::new();

unsafe extern "C" fn mock_gpui_avatar(
    out: *mut PhoenixAnyElement,
    avatar: *mut u8,
    _: *mut c_void,
    _: *mut c_void,
) -> *mut c_void {
    unsafe {
        let color = (avatar.add(GPUI_AVATAR.dot_color) as *const u32).read();
        draw_avatar(out, (*avatar.add(GPUI_AVATAR.has_dot_color), color))
    }
}

unsafe extern "C" fn mock_native_avatar(
    out: *mut PhoenixAnyElement,
    component: *mut u8,
    _: *mut c_void,
    _: *mut c_void,
) -> *mut c_void {
    unsafe {
        if !*IS_NATIVE.lock() {
            (out as *mut u64).write(0);
            return out as *mut c_void;
        }
        let avatar = component.add(AVATAR_COLORS_SIZE);
        let color = (avatar.add(NODE_AVATAR.dot_color) as *const u32).read();
        draw_avatar(out, (*avatar.add(NODE_AVATAR.has_dot_color), color))
    }
}

unsafe extern "C" fn mock_node_avatar(_: *mut u8, colors: *mut u8, _: usize) -> *mut c_void {
    let color = unsafe { (colors.add(AVATAR_COLORS_DOT) as *const u32).read() };
    *DOT_SEEN.lock() = Some((0, color));
    node(Named { children: 2, ..Default::default() }) as *mut c_void
}

impl Discord {
    fn draws_avatars(&self) {
        let _ = DISCORDS_HOST.set(self.host.clone());
        install_gpui_avatar_orig_ptr(mock_gpui_avatar as *mut c_void);
        install_native_avatar_orig_ptr(mock_native_avatar as *mut c_void);
        install_node_avatar_orig_ptr(mock_node_avatar as *mut c_void);
        install_person_picture(DROP_PICTURE);
        *IS_NATIVE.lock() = true;
        self.host.clear_recorded_texts();
        self.host.clear_recorded_svgs();
    }

    fn avatar(&self, avatar: &mut Avatar) -> ((u8, u32), Vec<String>) {
        let null = std::ptr::null_mut();
        let mut out = PhoenixAnyElement::empty();
        self.host.clear_recorded_texts();
        unsafe {
            if avatar.layout == GPUI_AVATAR {
                sunrise_gpui_avatar_detour(&mut out, avatar.at(0), null, null);
            } else {
                let component = avatar.words.as_mut_ptr() as *mut u8;
                sunrise_native_avatar_detour(&mut out, component, null, null);
            }
        }
        self.host.release_any_element(out);
        global_decorations().flush();
        (DOT_SEEN.lock().take().unwrap(), self.host.recorded_texts())
    }
}

const PERSON: Snowflake = 200_000_000_000_000_002;
const PICTURE: &str = "https://cdn.example/avatars/200000000000000002/abc.webp?size=80";
const NO_PICTURE: &str = "https://cdn.example/embed/avatars/2.png";
const PERSON_PICTURE: &str = "person:";
const PLAYER: &str = "player:";
const DROP_PICTURE: usize = 0x7_0000;
const PICTURE_TABLE_SIZE: u64 = PERSON_PICTURE_SIZE as u64 - 0x10;
static PICTURE_TABLES: [[u64; 3]; 2] = [
    [DROP_PICTURE as u64, PICTURE_TABLE_SIZE, 8],
    [DROP_PICTURE as u64, PICTURE_TABLE_SIZE, 8],
];
static OTHER_TABLES: [[u64; 3]; 2] = [
    [DROP_PICTURE as u64 + 8, PICTURE_TABLE_SIZE, 8],
    [DROP_PICTURE as u64, PICTURE_TABLE_SIZE + 8, 8],
];

fn person_picture(person: &str) -> [u64; 3] {
    let (table, person) = match person.split_once('/') {
        Some(("moving", person)) => (&PICTURE_TABLES[1], person),
        Some(("other", person)) => (&OTHER_TABLES[0], person),
        Some((_, person)) => (&OTHER_TABLES[1], person),
        None => (&PICTURE_TABLES[0], person),
    };
    let loader = Box::leak(Box::new([0_u64; PERSON_PICTURE_SIZE / 8]));
    loader[PERSON_PICTURE_USER / 8] = person.parse().unwrap();
    [PICTURE_TO_LOAD as u64, loader.as_ptr() as u64, table as *const _ as u64]
}

fn player(shown: &str) -> *mut u64 {
    let player = Box::leak(Box::new([0_u64; 17])).as_mut_ptr();
    let content = unsafe { player.add(PLAYER_CONTENT / 8) };
    unsafe {
        if let Some(person) = shown.strip_prefix(PERSON_PICTURE) {
            (content as *mut [u64; 3]).write(person_picture(person));
        } else {
            content.write(PLAYER_HAS_ADDRESS as u64);
            write_text(content.add(1) as *mut u8, shown);
        }
    }
    player
}

fn picture_for(layout: AvatarLayout) -> String {
    if layout == GPUI_AVATAR { format!("{PERSON_PICTURE}{PERSON}") } else { PICTURE.to_owned() }
}

#[test]
fn dots_on_avatars_can_be_replaced() {
    let (_guard, discord) = discord();
    discord.draws_avatars();
    assert!(can_replace_dots());
    decorate("avatar-status-");
    global_decorations().flush();
    let online = || vec!["online".to_owned()];
    for layout in [NODE_AVATAR, GPUI_AVATAR] {
        let mut avatar = Avatar::new(layout, &picture_for(layout), "some-avatar");
        global_decorations().refresh(PLUGIN, 7, None);
        assert_eq!(discord.avatar(&mut avatar).0, SEEN, "Discord's dot, until there is an answer");
        assert_eq!(questions(), [format!("[\"{PERSON}\"]")]);
        answer(PERSON, Some("online"));
        assert_eq!(discord.avatar(&mut avatar), (HIDDEN, online()));
        if layout == NODE_AVATAR {
            assert_eq!(avatar.dot_color(), SEEN, "Discord can use this description again");
        }
        answer(PERSON, None);
        let mut avatar = Avatar::new(layout, &picture_for(layout), "some-avatar");
        assert_eq!(discord.avatar(&mut avatar), (SEEN, Vec::new()));
    }
}

#[test]
fn discord_keeps_its_other_signs_on_avatars() {
    let (_guard, discord) = discord();
    discord.draws_avatars();
    decorate("avatar-status-");
    for layout in [NODE_AVATAR, GPUI_AVATAR] {
        let avatar = || Avatar::new(layout, &picture_for(layout), "some-avatar");
        discord.avatar(&mut avatar());
        answer(PERSON, Some("online"));
        assert_eq!(discord.avatar(&mut avatar()).0, HIDDEN);
        const ONLINE: u8 = 0;
        const NOTHING: u8 = 0xFF;
        for (what, mut kept) in [
            ("offline", avatar().set(layout.status, OFFLINE)),
            ("no status", avatar().set(layout.status, NOTHING)),
            ("typing", avatar().set(layout.is_typing, 1)),
            ("phone", avatar().set(layout.status, ONLINE).set(layout.is_on_phone, 1)),
            ("headset", avatar().set(layout.status, ONLINE).set(layout.is_in_vr, 1)),
            ("other size", avatar().set(layout.size, 13)),
        ] {
            assert_eq!(discord.avatar(&mut kept), (SEEN, Vec::new()), "{what}");
        }
        let mut colored = avatar().set(layout.has_dot_color, 1);
        unsafe { (colored.at(layout.dot_color) as *mut u32).write(AVATAR_COLOR) };
        assert_eq!(discord.avatar(&mut colored), ((1, AVATAR_COLOR), Vec::new()));
    }
}

#[test]
fn people_without_a_picture_are_known_by_the_name_of_their_avatar() {
    let (_guard, discord) = discord();
    discord.draws_avatars();
    decorate("avatar-status-");
    global_decorations().set_own_user(|| Some(100_000_000_000_000_001));
    let asked = |layout, name: &str| {
        global_decorations().refresh(PLUGIN, 7, None);
        discord.avatar(&mut Avatar::new(layout, NO_PICTURE, name));
        questions()
    };
    let member = asked(NODE_AVATAR, "member-avatar-200000000000000002");
    assert_eq!(member, [format!("[\"{PERSON}\"]")]);
    assert_eq!(asked(GPUI_AVATAR, "dm-avatar-300000000000000003"), ["[\"300000000000000003\"]"]);
    for layout in [NODE_AVATAR, GPUI_AVATAR] {
        assert_eq!(asked(layout, "user-panel-avatar"), ["[\"100000000000000001\"]"]);
    }
    assert!(asked(NODE_AVATAR, "dm-header-avatar").is_empty());
    assert!(asked(GPUI_AVATAR, "friend-avatar").is_empty());
}

#[test]
fn people_are_known_by_every_kind_of_picture() {
    let (_guard, discord) = discord();
    discord.draws_avatars();
    decorate("avatar-status-");
    let asked = |picture: &str| {
        global_decorations().refresh(PLUGIN, 7, None);
        discord.avatar(&mut Avatar::new(GPUI_AVATAR, picture, "friend-avatar"));
        questions()
    };
    for known in [
        format!("{PERSON_PICTURE}{PERSON}"),
        format!("{PERSON_PICTURE}moving/{PERSON}"),
        format!("{PLAYER}{PICTURE}"),
        format!("{PLAYER}{PERSON_PICTURE}{PERSON}"),
    ] {
        assert_eq!(asked(&known), [format!("[\"{PERSON}\"]")], "{known}");
    }
    for unknown in [
        format!("{PERSON_PICTURE}other/{PERSON}"),
        format!("{PERSON_PICTURE}larger/{PERSON}"),
        format!("{PLAYER}{NO_PICTURE}"),
    ] {
        assert!(asked(&unknown).is_empty(), "{unknown}");
    }
}

static PANEL_PLAYER: Mutex<usize> = Mutex::new(0);

unsafe extern "C" fn mock_panel_avatar(
    out: *mut u8,
    _: Snowflake,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    last: usize,
) -> *mut c_void {
    sunrise_gpui::test_support::catch_ffi_mock_panic(out as *mut c_void, || {
        assert_eq!(last, 13, "Discord gets everything that it handed over");
        unsafe { word(out, GPUI_AVATAR_PLAYER).write(*PANEL_PLAYER.lock() as u64) };
        out as *mut c_void
    })
}

#[test]
fn the_profile_next_to_a_direct_message_knows_people_without_a_picture() {
    let (_guard, discord) = discord();
    let _mock_guard = sunrise_gpui::test_support::FfiMockPanicGuard::new();
    discord.draws_avatars();
    install_panel_avatar_orig_ptr(mock_panel_avatar as *mut c_void);
    decorate("avatar-status-");
    *PANEL_PLAYER.lock() = player(NO_PICTURE) as usize;
    let mut avatar = Avatar::new(GPUI_AVATAR, "", "profile-avatar-face");
    unsafe {
        let out = avatar.at(0);
        sunrise_panel_avatar_detour(out, PERSON, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13);
    }
    sunrise_gpui::test_support::assert_no_ffi_mock_panic();
    discord.avatar(&mut avatar);
    assert_eq!(questions(), [format!("[\"{PERSON}\"]")]);

    discord.engine.on_frame_end();
    global_decorations().refresh(PLUGIN, 7, None);
    discord.avatar(&mut avatar);
    assert!(questions().is_empty(), "something else can be there after the frame");
}

unsafe extern "C" fn mock_profile_avatar(
    _: *const u8,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    last: usize,
) -> *mut c_void {
    sunrise_gpui::test_support::catch_ffi_mock_panic(std::ptr::null_mut(), || {
        assert_eq!(last, 7, "Discord gets everything that it handed over");
        std::ptr::null_mut()
    })
}

#[test]
fn an_opened_profile_knows_people_without_a_picture() {
    let (_guard, discord) = discord();
    let _mock_guard = sunrise_gpui::test_support::FfiMockPanicGuard::new();
    discord.draws_avatars();
    install_profile_avatar_orig_ptr(0, mock_profile_avatar as *mut c_void);
    install_profile_avatar_orig_ptr(1, mock_profile_avatar as *mut c_void);
    decorate("avatar-status-");
    let open = |person: Snowflake| {
        let mut profile = [0_u64; PROFILE_USER / 8 + 1];
        profile[PROFILE_USER / 8] = person;
        let at = profile.as_ptr() as *const u8;
        unsafe {
            sunrise_profile_avatar_detour::<0>(at, 2, 3, 4, 5, 6, 7);
            sunrise_profile_avatar_detour::<1>(at, 2, 3, 4, 5, 6, 7);
        }
        sunrise_gpui::test_support::assert_no_ffi_mock_panic();
    };
    let asked = |picture: u64| {
        global_decorations().refresh(PLUGIN, 7, None);
        let address = format!("https://cdn.example/embed/avatars/{picture}.png");
        discord.avatar(&mut Avatar::new(NODE_AVATAR, &address, "profile-card-avatar-face"));
        questions()
    };
    let picture_of = |person: Snowflake| (person >> 22) % 6;
    let other = PERSON + (1 << 22);
    let third = PERSON + (2 << 22);
    open(PERSON);
    open(other);
    assert_eq!(asked(picture_of(other)), [format!("[\"{other}\"]")]);
    assert_eq!(asked(picture_of(PERSON)), [format!("[\"{PERSON}\"]")]);
    assert!(asked(picture_of(third)).is_empty(), "nobody with this picture was opened");
}

#[test]
fn the_status_says_how_far_avatars_get() {
    let (_guard, discord) = discord();
    discord.draws_avatars();
    let counts = || {
        let AvatarCounts { function, avatars, dots, people, drawn } = avatar_counts().remove(0);
        assert_eq!(function, "avatar_gpui");
        [avatars, dots, people, drawn]
    };
    let before = counts();
    let new = || {
        let now = counts();
        [0, 1, 2, 3].map(|at| now[at] - before[at])
    };
    let avatar = |picture: &str| Avatar::new(GPUI_AVATAR, picture, "some-avatar-300000000000003");
    discord.avatar(&mut avatar(""));
    assert_eq!(new(), [0; 4], "nothing is counted as long as no plugin replaces dots");
    decorate("avatar-status-");
    discord.avatar(&mut avatar(&picture_for(GPUI_AVATAR)).set(GPUI_AVATAR.status, OFFLINE));
    assert_eq!(new(), [1, 0, 0, 0]);
    discord.avatar(&mut Avatar::new(GPUI_AVATAR, "", "stranger-1234-avatar"));
    assert_eq!(new(), [2, 1, 0, 0]);
    assert_eq!(avatars_of_strangers().get("stranger-#-avatar"), Some(&1));
    discord.avatar(&mut avatar(&picture_for(GPUI_AVATAR)));
    answer(PERSON, Some("online"));
    discord.avatar(&mut avatar(&picture_for(GPUI_AVATAR)));
    assert_eq!(new(), [4, 3, 2, 1]);
}

#[test]
fn an_avatar_made_of_nodes_gets_its_drawing_as_a_node() {
    let (_guard, discord) = discord();
    discord.draws_avatars();
    decorate("avatar-status-");
    let mut avatar = Avatar::new(NODE_AVATAR, PICTURE, "some-avatar");
    discord.avatar(&mut avatar);
    let icon = UiNode {
        id: 1,
        widget_type: WidgetType::Icon("sunrise/test/phone.svg".to_owned()),
        ..Default::default()
    };
    let icon = Decoration { id: PERSON, root: Some(1), nodes: vec![icon], style: None };
    global_decorations().set_drawn(PLUGIN, 7, vec![icon]);
    global_decorations().flush();

    *IS_NATIVE.lock() = false;
    let null = std::ptr::null_mut();
    let mut out = PhoenixAnyElement::empty();
    let component = avatar.words.as_mut_ptr() as *mut u8;
    let node = unsafe {
        component.add(AVATAR_COLORS_HAS_DOT).write(1);
        (component.add(AVATAR_COLORS_DOT) as *mut u32).write(AVATAR_COLOR);
        sunrise_native_avatar_detour(&mut out, component, null, null);
        assert_eq!((&raw const out as *const u64).read(), 0, "Discord goes on with the nodes");
        sunrise_node_avatar_detour(avatar.at(0), component, 0)
    };
    assert_eq!(DOT_SEEN.lock().take(), Some((0, 0)));
    let restored = unsafe { (component.add(AVATAR_COLORS_DOT) as *const u32).read() };
    assert_eq!(restored, AVATAR_COLOR);

    let shown = shown(inner(node as *mut u64));
    assert_eq!(shown.len(), 3);
    assert!(shown[2].starts_with("snr-s"), "{shown:?}");
    discord.host.clear_recorded_svgs();
    assert_eq!(lay_out(discord, &shown[2]), 1);
    let widths: Vec<_> = discord.host.recorded_svgs().iter().map(|(_, width, _)| *width).collect();
    assert_eq!(widths, [LengthValue::Px(12.0)], "it fits an avatar of 32 pixels");
}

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

#[test]
fn the_profile_is_drawn_over_the_chat_while_it_is_wider_than_the_sidebar() {
    use sunrise_gpui::sidebar::{
        install_profile_width_orig_ptr, open_dm_list_for_tests, reset_name_offset_for_tests,
        sunrise_profile_width_detour,
    };
    const ELEMENT: u64 = 10;
    static GIVEN: Mutex<f32> = Mutex::new(0.0);
    unsafe extern "C" fn discords(_: usize, _: usize, _: *mut c_void, width: *const f32) -> usize {
        *GIVEN.lock() = unsafe { *width };
        0
    }
    let (_guard, discord) = discord();
    reset_name_offset_for_tests();
    let part = |name: &str| {
        let element = Box::leak(Box::new([0u64; 0x168 / 8]));
        unsafe { write_text(element.as_mut_ptr().add(6) as *mut u8, name) };
        [ELEMENT, element.as_ptr() as u64, 0, 0]
    };
    let [list, handle, panel, page] = ["list", "handle", "panel", "page"].map(part);
    let row = || {
        let (row, around) = (new_node(), new_node());
        unsafe {
            mock_push_child(inner(around), &panel);
            let around = [0, around as u64, 0, 0];
            for child in [&list, &handle, &around, &page] {
                mock_push_child(inner(row), child);
            }
            draw(row);
            let after = children_of(inner(row));
            after.iter().map(|child| [list, handle, around, page].iter().position(|it| it == child).unwrap()).collect::<Vec<_>>()
        }
    };
    let set_width = || unsafe { sunrise_profile_width_detour(1, 1, std::ptr::null_mut(), &318.0) };
    install_profile_width_orig_ptr(discords as *mut c_void);
    let style = StyleProps { width: Some(362.0), ..Default::default() };
    discord.engine.register_rule(rule("wider", "#dm-profile", GuiMutationOp::PatchStyle { style }));
    set_width();
    assert_eq!((*GIVEN.lock(), row()), (318.0, vec![0, 1, 2, 3]), "in a server");
    open_dm_list_for_tests(true);
    set_width();
    assert_eq!((*GIVEN.lock(), row()), (362.0, vec![0, 1, 3, 2]));
    // Re-running with the cached offset locked at word 6 must keep reordering unnamed containers.
    assert_eq!(row(), vec![0, 1, 3, 2], "cached offset pass");
    // Containers with more than MAX_PARTS (16) children are skipped before slicing.
    let oversized = new_node();
    unsafe {
        for _ in 0..15 {
            mock_push_child(inner(oversized), &list);
        }
        mock_push_child(inner(oversized), &panel);
        mock_push_child(inner(oversized), &page);
        draw(oversized);
        let after = children_of(inner(oversized));
        assert_eq!(after.len(), 17);
        assert_eq!(after[15], panel, "oversized container should not rotate");
        assert_eq!(after[16], page, "oversized container should not rotate");
    }
    discord.engine.unregister_rule(PLUGIN, "wider");
    set_width();
    assert_eq!((*GIVEN.lock(), row()), (318.0, vec![0, 1, 2, 3]));
    open_dm_list_for_tests(false);
}
