use rustc_hash::FxHashMap;
use sunrise_abi::{StyleProps, SunriseCaps, UiNode, WidgetType};
use sunrise_gpui::dcomp::ClipRectF;
use sunrise_gpui::interaction::{
    begin_slider_drag_at, end_active_slider_drag, is_inert, set_hovered_element,
};
use sunrise_gpui::theme_tokens::current_live_tokens;
use sunrise_gpui::ui_kit::{
    RetainedNode, UiContent, VnodeContext, resolve_node_tree, vnode_to_retained,
};

fn node(id: u32, widget_type: WidgetType, style: StyleProps, children: &[u32]) -> UiNode {
    UiNode {
        id,
        key: Some(format!("part-{id}")),
        widget_type,
        style,
        on_change: (id == 5).then_some(77),
        children: children.to_vec(),
        ..Default::default()
    }
}

/// A card with a line that turns into a slider while the pointer is on the card.
fn draw() -> RetainedNode {
    let only = |show_on_hover| StyleProps {
        show_on_hover: Some(show_on_hover),
        ..Default::default()
    };
    let hover = StyleProps {
        hover: Some(Box::default()),
        ..Default::default()
    };
    let slider = WidgetType::Slider {
        value: 0.5,
        min: 0.0,
        max: 1.0,
        step: 0.01,
    };
    let thin = StyleProps {
        height: Some(4.0),
        ..only(true)
    };
    let nodes = [
        node(1, WidgetType::Column, hover, &[2, 3]),
        node(2, WidgetType::Text("Title".to_owned()), StyleProps::default(), &[]),
        node(3, WidgetType::Row, StyleProps::default(), &[4, 5]),
        node(4, WidgetType::Text("Artist".to_owned()), only(false), &[]),
        node(5, slider, thin, &[]),
    ];
    let map: FxHashMap<_, _> = nodes.iter().map(|n| (n.id, n)).collect();
    let tree = vnode_to_retained(&map, 1, &VnodeContext::default(), &mut 0).unwrap();
    resolve_node_tree(&current_live_tokens(), tree, SunriseCaps::empty())
}

#[test]
fn parts_come_and_go_with_the_pointer() {
    let line = |card: &RetainedNode| -> Vec<String> {
        card.children[1].children.iter().map(|part| part.id.clone()).collect()
    };
    let (card, artist, slider) = (
        "sunrise-vnode-key-part-1",
        "sunrise-vnode-key-part-4",
        "sunrise-vnode-key-part-5",
    );
    set_hovered_element(None);
    let resting = draw();
    assert_eq!(resting.id, card);
    assert_eq!(line(&resting), [artist]);
    assert!(!is_inert(card), "the gaps between the parts count as the card");
    assert!(matches!(resting.children[0].content, UiContent::Text(_)));

    set_hovered_element(Some(card));
    let hovered = draw();
    assert_eq!(line(&hovered), [slider]);
    let height = hovered.children[1].children[0].style.taffy.height.clone();
    assert_eq!(height, Some(sunrise_abi::LengthValue::Px(12.0)), "taller than the bar one sees");

    set_hovered_element(Some(slider));
    assert_eq!(line(&draw()), [slider]);
    assert!(begin_slider_drag_at(slider, ClipRectF::new(0.0, 0.0, 100.0, 12.0), 90.0));
    set_hovered_element(None);
    assert_eq!(line(&draw()), [slider], "it stays while it is dragged");
    assert!(end_active_slider_drag());
    assert_eq!(line(&draw()), [artist]);
}
