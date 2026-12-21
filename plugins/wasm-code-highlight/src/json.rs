use crate::render::{ColorValue, ColoredSpan, Edges, FlexDir, StyleProps, UiNode, UiOp, WidgetType, token_class};

pub fn push_escaped_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_opt_f32(out: &mut String, key: &str, value: Option<f32>, first: &mut bool) {
    if let Some(v) = value {
        push_comma(out, first);
        push_escaped_str(out, key);
        out.push(':');
        out.push_str(&format!("{v}"));
    }
}

fn push_comma(out: &mut String, first: &mut bool) {
    if !*first {
        out.push(',');
    }
    *first = false;
}

fn push_color(out: &mut String, c: &ColorValue) {
    match c {
        ColorValue::Rgba(r, g, b, a) => {
            out.push_str(&format!("{{\"Rgba\":[{r},{g},{b},{a}]}}"));
        }
        ColorValue::Token(name) => {
            out.push_str("{\"Token\":");
            push_escaped_str(out, name);
            out.push('}');
        }
    }
}

fn push_edges(out: &mut String, e: Edges) {
    out.push_str(&format!(
        "{{\"top\":{},\"right\":{},\"bottom\":{},\"left\":{}}}",
        e.top, e.right, e.bottom, e.left
    ));
}

fn push_style(out: &mut String, s: &StyleProps) {
    out.push('{');
    let mut first = true;
    if let Some(dir) = s.direction {
        push_comma(out, &mut first);
        out.push_str("\"direction\":");
        push_escaped_str(
            out,
            match dir {
                FlexDir::Row => "Row",
                FlexDir::Column => "Column",
            },
        );
    }
    push_opt_f32(out, "gap", s.gap, &mut first);
    if let Some(p) = s.padding {
        push_comma(out, &mut first);
        out.push_str("\"padding\":");
        push_edges(out, p);
    }
    if let Some(m) = s.margin {
        push_comma(out, &mut first);
        out.push_str("\"margin\":");
        push_edges(out, m);
    }
    push_opt_f32(out, "width", s.width, &mut first);
    push_opt_f32(out, "height", s.height, &mut first);
    push_opt_f32(out, "radius", s.radius, &mut first);
    if let Some(bg) = &s.bg {
        push_comma(out, &mut first);
        out.push_str("\"bg\":");
        push_color(out, bg);
    }
    if let Some(fg) = &s.fg {
        push_comma(out, &mut first);
        out.push_str("\"fg\":");
        push_color(out, fg);
    }
    push_opt_f32(out, "border_width", s.border_width, &mut first);
    if let Some(bc) = &s.border_color {
        push_comma(out, &mut first);
        out.push_str("\"border_color\":");
        push_color(out, bc);
    }
    push_opt_f32(out, "opacity", s.opacity, &mut first);
    push_opt_f32(out, "font_size", s.font_size, &mut first);
    if let Some(w) = s.font_weight {
        push_comma(out, &mut first);
        out.push_str(&format!("\"font_weight\":{w}"));
    }
    if let Some(mono) = s.monospace {
        push_comma(out, &mut first);
        out.push_str(&format!("\"monospace\":{mono}"));
    }
    out.push('}');
}

fn push_widget(out: &mut String, w: &WidgetType) {
    match w {
        WidgetType::Box => out.push_str("\"Box\""),
        WidgetType::Row => out.push_str("\"Row\""),
        WidgetType::Column => out.push_str("\"Column\""),
        WidgetType::Text(text) => {
            out.push_str("{\"Text\":");
            push_escaped_str(out, text);
            out.push('}');
        }
        WidgetType::Badge(text) => {
            out.push_str("{\"Badge\":");
            push_escaped_str(out, text);
            out.push('}');
        }
        WidgetType::CodeBlock { language, code } => {
            out.push_str("{\"CodeBlock\":{\"language\":");
            push_escaped_str(out, language);
            out.push_str(",\"code\":");
            push_escaped_str(out, code);
            out.push_str("}}");
        }
    }
}

fn push_node(out: &mut String, node: &UiNode) {
    out.push_str(&format!("{{\"id\":{},\"widget_type\":", node.id));
    push_widget(out, &node.widget_type);
    out.push_str(",\"style\":");
    push_style(out, &node.style);
    out.push_str(",\"classes\":[");
    for (idx, cls) in node.classes.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        push_escaped_str(out, cls);
    }
    out.push_str("],\"on_click\":");
    match node.on_click {
        Some(h) => out.push_str(&h.to_string()),
        None => out.push_str("null"),
    }
    out.push_str(",\"on_change\":");
    match node.on_change {
        Some(h) => out.push_str(&h.to_string()),
        None => out.push_str("null"),
    }
    out.push_str(",\"children\":[");
    for (idx, cid) in node.children.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str(&cid.to_string());
    }
    out.push_str("]}");
}

pub fn ui_op_to_json(op: &UiOp) -> String {
    let mut out = String::new();
    match op {
        UiOp::ReplaceTree { root, nodes } => {
            out.push_str("{\"ReplaceTree\":{\"root\":");
            match root {
                Some(r) => out.push_str(&r.to_string()),
                None => out.push_str("null"),
            }
            out.push_str(",\"nodes\":[");
            for (idx, node) in nodes.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                push_node(&mut out, node);
            }
            out.push_str("]}}");
        }
    }
    out
}

pub fn spans_to_json(spans: &[ColoredSpan]) -> String {
    let mut out = String::from("[");
    for (idx, s) in spans.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"class\":");
        push_escaped_str(&mut out, token_class(s.token_type));
        out.push_str(",\"text\":");
        push_escaped_str(&mut out, &s.text);
        out.push_str(&format!(
            ",\"color\":[{},{},{},{}],\"line\":{}}}",
            s.color.0, s.color.1, s.color.2, s.color.3, s.line
        ));
    }
    out.push(']');
    out
}

pub fn transform_payload_json(language: &str, code: &str, spans: &[ColoredSpan], op: &UiOp) -> String {
    let mut out = String::from("{\"language\":");
    push_escaped_str(&mut out, language);
    out.push_str(",\"code\":");
    push_escaped_str(&mut out, code);
    out.push_str(",\"spans\":");
    out.push_str(&spans_to_json(spans));
    out.push_str(",\"ui_op\":");
    out.push_str(&ui_op_to_json(op));
    out.push('}');
    out
}
