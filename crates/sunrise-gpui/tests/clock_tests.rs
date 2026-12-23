use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::sync::Arc;
use sunrise_abi::{ClockSpec, SunriseCaps, UiEvent, UiNode, WidgetType};
use sunrise_gpui::dcomp::ClipRectF;
use sunrise_gpui::interaction::{
    begin_slider_drag_at, end_active_slider_drag, register_owned_ui_event_sink,
    update_active_slider_drag,
};
use sunrise_gpui::theme_tokens::current_live_tokens;
use sunrise_gpui::ui_kit::{
    RetainedNode, UiContent, VnodeContext, resolve_node_tree, unix_ms, vnode_to_retained,
};

fn draw(node: UiNode) -> RetainedNode {
    let map = FxHashMap::from_iter([(node.id, &node)]);
    let ctx = VnodeContext {
        plugin_id: Some("clock-test".to_owned()),
        ..Default::default()
    };
    let tree = vnode_to_retained(&map, node.id, &ctx, &mut 0).unwrap();
    resolve_node_tree(&current_live_tokens(), tree, SunriseCaps::empty())
}

fn clock(from_ms: f64, started_ms_ago: f64, running: bool) -> ClockSpec {
    ClockSpec {
        from_ms,
        to_ms: Some(200_000.0),
        at_ms: unix_ms() - started_ms_ago,
        rate: 1.0,
        running,
    }
}

fn time_bar(clock: ClockSpec, on_change: Option<u32>) -> UiNode {
    UiNode {
        id: 2,
        key: Some("bar".to_owned()),
        widget_type: WidgetType::TimeBar {
            clock,
            length_ms: 200_000.0,
        },
        on_change,
        ..Default::default()
    }
}

#[test]
fn a_clock_shows_the_time_that_has_passed() {
    let shown = |clock| {
        let node = UiNode {
            id: 1,
            widget_type: WidgetType::Clock(clock),
            ..Default::default()
        };
        match draw(node).content {
            UiContent::Text(text) => text,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(shown(clock(60_000.0, 7_500.0, true)), "1:07");
    assert_eq!(shown(clock(60_000.0, 7_500.0, false)), "1:00");
}

#[test]
fn a_time_bar_only_reports_where_it_was_let_go_of() {
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sink = heard.clone();
    register_owned_ui_event_sink(move |event| sink.lock().push(event));

    let still = draw(time_bar(clock(50_000.0, 0.0, false), None));
    assert!(!still.is_clickable());

    let bar = draw(time_bar(clock(50_000.0, 0.0, false), Some(88_001)));
    let rect = ClipRectF::new(0.0, 0.0, 210.0, 12.0);
    assert!(begin_slider_drag_at(&bar.id, rect, 105.0));
    assert!(update_active_slider_drag(140.0));
    assert!(update_active_slider_drag(155.0));
    assert!(heard.lock().is_empty());
    assert!(end_active_slider_drag());

    let heard = heard.lock();
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert_eq!(heard[0].handler_id, 88_001);
    assert_eq!(heard[0].plugin_id, "clock-test");
    assert_eq!(heard[0].event, UiEvent::Slider(150_000.0));
}
