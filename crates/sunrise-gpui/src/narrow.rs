use std::ffi::c_void;

use parking_lot::Mutex;
use sunrise_abi::{LengthValue, PositionValue, TaffyPatch, VisualStylePatch};

use crate::dom_mutations::{ElementSelector, GuiMutationRule};
use crate::redraw::{RedrawSurface, record_surface_view, redraw_surface};
use crate::seams::{ManaThemeTokens, StyleRefinementPatcher};
use crate::splicer::{
    PHOENIX_DIV_SIZE, PhoenixHostOps, patch_div_style_with, push_child_into_phoenix_div,
};
use crate::wndproc::{post_ui_thread_task, subclassed_hwnd};
use crate::zoom::{unzoomed, zoom};

const RULER_PREFIX: &str = "sunrise-ruler-";
const SLACK: f32 = 8.0;

struct Room {
    plugin_id: String,
    rule_id: String,
    window: usize,
    needed: f32,
    width: Option<f32>,
    is_hidden: bool,
    measured: u32,
}

static ROOMS: Mutex<Vec<Room>> = Mutex::new(Vec::new());

impl Room {
    fn new(plugin_id: &str, rule_id: &str, window: usize) -> Self {
        Self {
            plugin_id: plugin_id.to_owned(),
            rule_id: rule_id.to_owned(),
            window,
            needed: 0.0,
            width: None,
            is_hidden: false,
            measured: 0,
        }
    }

    fn update(&mut self, needed: f32, width: Option<f32>) -> bool {
        let slack = if self.is_hidden { SLACK } else { 0.0 };
        self.needed = needed;
        self.width = width;
        let is_hidden = width.is_some_and(|width| width < needed + slack);
        let has_changed = std::mem::replace(&mut self.is_hidden, is_hidden) != is_hidden;
        if has_changed {
            let rule = self.rule_id.as_str();
            tracing::info!(rule, is_hidden, ?width, needed, zoom = zoom(), "hides without room");
        }
        has_changed
    }
}

/// What is known about the room for each rule, for the diagnostics report.
pub fn overview() -> Vec<(String, String, String)> {
    let rooms = ROOMS.lock();
    let line = |room: &Room| {
        let Room { plugin_id, rule_id, needed, width, is_hidden, measured, .. } = room;
        let known = format!("hidden {is_hidden}, width {width:?}, needs {needed}, measured {measured} times");
        (plugin_id.clone(), rule_id.clone(), known)
    };
    rooms.iter().map(line).collect()
}

fn with_room<T>(
    plugin_id: &str,
    rule_id: &str,
    window: usize,
    run: impl FnOnce(&mut Room) -> T,
) -> T {
    let mut rooms = ROOMS.lock();
    let known = rooms.iter().position(|room| {
        room.window == window && room.rule_id == rule_id && room.plugin_id == plugin_id
    });
    let at = known.unwrap_or_else(|| {
        rooms.push(Room::new(plugin_id, rule_id, window));
        rooms.len() - 1
    });
    run(&mut rooms[at])
}

pub(crate) fn needed_width(rule: &GuiMutationRule) -> Option<f32> {
    let names_one = matches!(
        rule.selector,
        ElementSelector::Exact(_) | ElementSelector::Within { .. }
    );
    let (root, nodes, _) = rule.op.addition().filter(|_| names_one)?;
    let root = nodes.iter().find(|node| node.id == root)?;
    root.style.hide_below.filter(|needed| *needed > 0.0)
}

pub(crate) fn is_too_narrow(rule: &GuiMutationRule, window: *mut c_void) -> bool {
    needed_width(rule).is_some_and(|needed| {
        with_room(&rule.plugin_id, &rule.rule_id, window as usize, |room| {
            let width = room.width;
            room.update(needed, width);
            room.is_hidden
        })
    })
}

pub(crate) fn fill_ruler(
    host: &dyn PhoenixHostOps,
    div: &mut [u8; PHOENIX_DIV_SIZE],
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
    rule: &GuiMutationRule,
    window: *mut c_void,
) {
    record_surface_view(RedrawSurface::PluginSlots, window);
    lay_flat(host, div, patcher, tokens);
    let mut ruler = [0; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut ruler);
    let id = format!("{RULER_PREFIX}{}::{}", rule.plugin_id, rule.rule_id);
    host.gpui_div_set_id_str(&mut ruler, &id);
    lay_flat(host, &mut ruler, patcher, tokens);
    let ruler = host.gpui_div_into_any(&mut ruler);
    if push_child_into_phoenix_div(host, div, ruler).is_err() {
        host.release_any_element(ruler);
    }
}

pub(crate) fn lay_flat(
    host: &dyn PhoenixHostOps,
    div: &mut [u8; PHOENIX_DIV_SIZE],
    patcher: &StyleRefinementPatcher,
    tokens: &ManaThemeTokens,
) {
    let side = Some(LengthValue::Px(0.0));
    let taffy = TaffyPatch {
        position: Some(PositionValue::Absolute),
        inset: Some([side, side, None, side]),
        height: side,
        ..Default::default()
    };
    patch_div_style_with(host, div, patcher, tokens, &taffy, &VisualStylePatch::default(), None);
}

pub(crate) fn measure(element_id: &str, width: f32, window: *mut c_void) -> bool {
    let Some(id) = element_id.strip_prefix(RULER_PREFIX) else {
        return false;
    };
    let (plugin_id, rule_id) = id.split_once("::").unwrap_or(("", id));
    let width = unzoomed(width);
    let has_changed = width.is_finite()
        && with_room(plugin_id, rule_id, window as usize, |room| {
            let needed = room.needed;
            room.measured = room.measured.saturating_add(1);
            room.update(needed, Some(width))
        });
    if let Some(hwnd) = subclassed_hwnd().filter(|_| has_changed) {
        post_ui_thread_task(hwnd, |_| redraw_surface(RedrawSurface::PluginSlots));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dom_mutations::{GuiMutationEngine, GuiMutationOp, read_div_children};
    use crate::node_tree::{HostId, NodePlan};
    use crate::splicer::{SimulatedPhoenixHostOps, VNodeMaterializer};
    use crate::zoom::with_zoom_for_tests;
    use std::sync::Arc;
    use sunrise_abi::{StyleProps, UiNode};

    fn rule(selector: ElementSelector, hide_below: Option<f32>) -> GuiMutationRule {
        let style = StyleProps {
            hide_below,
            ..Default::default()
        };
        let root = UiNode {
            id: 1,
            style,
            ..Default::default()
        };
        GuiMutationRule {
            rule_id: "narrow-test".to_owned(),
            plugin_id: "test".to_owned(),
            selector,
            op: GuiMutationOp::Append {
                root: 1,
                nodes: vec![root],
            },
            priority: 0,
            enabled: true,
        }
    }

    #[test]
    fn it_hides_without_room_and_comes_back_a_little_later() {
        let rule = rule(ElementSelector::parse("#account-row"), Some(300.0));
        let window = 0x1000 as *mut c_void;
        let hidden_at = |width: f32| {
            assert!(measure("sunrise-ruler-test::narrow-test", width, window));
            is_too_narrow(&rule, window)
        };
        assert!(!is_too_narrow(&rule, window), "hidden before it was measured");
        assert!(!hidden_at(300.0), "enough room");
        assert!(hidden_at(299.0));
        for width in [300.0, 299.0, 307.0] {
            assert!(hidden_at(width), "back too early at {width}");
        }
        assert!(!hidden_at(308.0));
        assert!(!hidden_at(300.0));
        assert!(hidden_at(200.0));
        assert!(!is_too_narrow(&rule, 0x2000 as *mut c_void), "another window");
        assert!(!hidden_at(400.0));
    }

    #[test]
    fn rules_of_two_plugins_with_one_id_have_their_own_room() {
        let wide = rule(ElementSelector::parse("#account-row"), Some(300.0));
        let mut small = rule(ElementSelector::parse("#account-row"), Some(100.0));
        small.plugin_id = "other".to_owned();
        let window = 0x5000 as *mut c_void;
        let are_hidden = || [&wide, &small].map(|rule| is_too_narrow(rule, window));
        assert_eq!(are_hidden(), [false, false]);
        for id in ["sunrise-ruler-test::narrow-test", "sunrise-ruler-other::narrow-test"] {
            assert!(measure(id, 200.0, window));
        }
        assert_eq!(are_hidden(), [true, false]);
    }

    #[test]
    fn what_counts_is_the_room_at_this_zoom() {
        let rule = rule(ElementSelector::parse("#account-row"), Some(300.0));
        let window = 0x4000 as *mut c_void;
        let hidden_at = |width: f32, zoom: f32| {
            with_zoom_for_tests(zoom, || {
                assert!(measure("sunrise-ruler-test::narrow-test", width, window));
                is_too_narrow(&rule, window)
            })
        };
        assert!(!hidden_at(230.0, 0.75), "everything in the row is smaller too");
        assert!(hidden_at(230.0, 1.0));
        assert!(!hidden_at(470.0, 1.5));
        assert!(hidden_at(440.0, 1.5));
    }

    #[test]
    fn a_node_gets_a_ruler_along_with_what_is_added() {
        let engine = GuiMutationEngine::new();
        let planned = |hide_below: Option<f32>| {
            engine
                .register_rule(rule(ElementSelector::parse("#account-row"), hide_below))
                .unwrap();
            let mut plan = NodePlan::default();
            engine.plan_node(&[("account-row", true)], &mut plan);
            plan.hosts.iter().map(|(host, _)| *host).collect::<Vec<_>>()
        };
        assert!(matches!(planned(None)[..], [HostId::Rule(_)]));
        assert!(matches!(planned(Some(320.0))[..], [HostId::Ruler(_), HostId::Rule(_)]));
    }

    #[test]
    fn an_element_only_shows_the_ruler_until_there_is_room() {
        let engine = GuiMutationEngine::new();
        let mut row = rule(ElementSelector::parse("#inbox-body"), Some(320.0));
        row.rule_id = "narrow-div".to_owned();
        engine.register_rule(row).unwrap();
        let host = Arc::new(SimulatedPhoenixHostOps::new(64));
        let materializer =
            VNodeMaterializer::new(host.clone(), StyleRefinementPatcher::canonical());
        let children = |width: f32| {
            measure("sunrise-ruler-test::narrow-div", width, std::ptr::null_mut());
            let mut div = [0; PHOENIX_DIV_SIZE];
            host.gpui_div_new(&mut div);
            let (patcher, tokens) = (StyleRefinementPatcher::canonical(), ManaThemeTokens::default());
            engine.apply_rules_to_div(&mut div, "inbox-body", &materializer, &patcher, &tokens);
            read_div_children(host.as_ref(), &div).len()
        };
        assert_eq!([400.0, 200.0, 400.0].map(children), [2, 1, 2]);
    }

    #[test]
    fn only_a_rule_for_one_element_can_hide() {
        let window = 0x3000 as *mut c_void;
        for (selector, hide_below, needed) in [
            ("#account-row", Some(300.0), Some(300.0)),
            ("#user-panels #account-row", Some(300.0), Some(300.0)),
            ("#account-row", None, None),
            ("#account-row", Some(0.0), None),
            ("#member-row-*", Some(300.0), None),
        ] {
            let rule = rule(ElementSelector::parse(selector), hide_below);
            assert_eq!(needed_width(&rule), needed, "{selector}");
            measure("sunrise-ruler-test::narrow-test", 100.0, window);
            assert_eq!(is_too_narrow(&rule, window), needed.is_some());
        }
        assert!(!measure("account-row", 100.0, window));
    }
}
