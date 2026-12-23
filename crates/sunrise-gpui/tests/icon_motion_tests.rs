use rustc_hash::FxHashMap;
use sunrise_abi::{ColorValue, HoverMotion, NodeId, StyleProps, SunriseCaps, UiNode, WidgetType};
use sunrise_gpui::animations::{global_motion_engine, swing_angle_deg};
use sunrise_gpui::assets::register_plugin_svg_asset;
use sunrise_gpui::interaction::set_hovered_element;
use sunrise_gpui::theme_tokens::current_live_tokens;
use sunrise_gpui::ui_kit::{RetainedNode, UiContent, VnodeContext, resolve_node_tree, vnode_to_retained};

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M4 4h16v16H4z"/></svg>"#;
const REST: ColorValue = ColorValue::Rgba(1, 2, 3, 255);
const OVER: ColorValue = ColorValue::Rgba(250, 251, 252, 255);

fn button(icon: &str, hover_motion: Option<HoverMotion>) -> RetainedNode {
    let style = |fg| StyleProps {
        fg: Some(fg),
        ..Default::default()
    };
    let button = UiNode {
        id: 1,
        widget_type: WidgetType::Row,
        style: StyleProps {
            hover: Some(Box::new(style(OVER))),
            ..style(REST)
        },
        on_click: Some(7),
        key: Some("steer".to_owned()),
        children: vec![2],
        ..Default::default()
    };
    let icon = UiNode {
        id: 2,
        widget_type: WidgetType::Icon(icon.to_owned()),
        style: StyleProps {
            hover_motion,
            ..Default::default()
        },
        ..Default::default()
    };
    let nodes: FxHashMap<NodeId, &UiNode> = [(1, &button), (2, &icon)].into_iter().collect();
    vnode_to_retained(&nodes, 1, &VnodeContext::default(), &mut 0).expect("tree")
}

/// The degrees of the icon and its colour, as they are drawn now.
fn drawn(tree: &RetainedNode, surface: &str) -> (i16, ColorValue) {
    global_motion_engine().lock().begin_pass(surface);
    let tree = resolve_node_tree(&current_live_tokens(), tree.clone(), SunriseCaps::empty());
    global_motion_engine().lock().end_pass(true);
    let UiContent::Svg { path, color, .. } = &tree.children[0].content else {
        panic!("{:?}", tree.children[0].content);
    };
    let angle = path.split_once("#rot=").map_or(0, |(_, angle)| angle.parse().expect("angle"));
    (angle, color.clone().expect("colour"))
}

#[test]
fn an_icon_swings_once_when_the_pointer_gets_on_its_button() {
    sunrise_gpui::theme_tokens::set_reduced_motion_override_for_tests(Some(false));
    register_plugin_svg_asset("motion-test", "pad", SVG.as_bytes().to_vec());
    let moving = button("sunrise/icons/motion-test/pad.svg", Some(HoverMotion::Swing));
    let still = button("sunrise/icons/motion-test/pad.svg", None);
    let frame = || {
        global_motion_engine().lock().step_dt(0.016);
    };
    assert_eq!(drawn(&moving, "moving"), (0, REST));

    for _ in 0..2 {
        set_hovered_element(Some(&moving.id));
        let angles: Vec<i16> = (0..50)
            .map(|_| {
                let (angle, color) = drawn(&moving, "moving");
                assert_eq!(color, OVER, "the colour has to change at once");
                assert_eq!(drawn(&still, "still").0, 0);
                frame();
                angle
            })
            .collect();
        let right = angles.iter().position(|angle| *angle >= 5).expect("tips right");
        let left = angles.iter().position(|angle| *angle <= -4).expect("then left");
        assert!(right < left, "{angles:?}");
        assert!(angles[46..].iter().all(|angle| *angle == 0), "never settles: {angles:?}");

        // Leaving does not play it again.
        set_hovered_element(None);
        for _ in 0..10 {
            assert_eq!(drawn(&moving, "moving"), (0, REST));
            frame();
        }

        // It does not finish the swing without the pointer either.
        set_hovered_element(Some(&moving.id));
        let angles = [0; 12].map(|_| {
            let (angle, _) = drawn(&moving, "moving");
            frame();
            angle
        });
        assert_eq!((angles[0], angles[11]), (0, 5), "{angles:?}");
        set_hovered_element(None);
        assert_eq!(drawn(&moving, "moving"), (0, REST));
    }
    sunrise_gpui::theme_tokens::set_reduced_motion_override_for_tests(None);
}

#[test]
fn a_swing_starts_and_ends_upright() {
    assert_eq!(swing_angle_deg(0.0), 0.0);
    assert!(swing_angle_deg(1.0).abs() < 0.01);
    assert!((0..=100).all(|step| swing_angle_deg(step as f32 / 100.0).abs() <= 5.0));
}
