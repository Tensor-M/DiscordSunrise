use crate::splicer::{
    ALIGN_ITEMS_CENTER, ALIGN_ITEMS_START, PHOENIX_DIV_SIZE, PhoenixAnyElement, PhoenixHostOps,
    build_styled_text_div, div_style_ptr, push_child_into_phoenix_div, style_set_bg_rgba,
    style_set_border, style_set_border_edges, style_set_flex, style_set_flex_grow_shrink_basis,
    style_set_flex_wrap, style_set_gap, style_set_margin, style_set_padding, style_set_radius,
    style_set_size_px, style_set_text, style_set_w_full,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineSpan {
    Plain(String),
    Bold(String),
    Italic(String),
    Code(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MarkdownBlock {
    Heading { level: u8, spans: Vec<InlineSpan> },
    Paragraph(Vec<InlineSpan>),
    BulletItem { marker: String, spans: Vec<InlineSpan> },
    Blockquote(Vec<InlineSpan>),
    CodeBlock { language: String, lines: Vec<String> },
    HorizontalRule,
}

pub fn parse_markdown_blocks(input: &str) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut in_fence = false;
    let mut fence_lang = String::new();
    let mut fence_lines: Vec<String> = Vec::new();
    let mut para_buf: Vec<String> = Vec::new();

    let flush_paragraph = |buf: &mut Vec<String>, out: &mut Vec<MarkdownBlock>| {
        if buf.is_empty() {
            return;
        }
        let joined = buf.join(" ");
        buf.clear();
        let trimmed = joined.trim();
        if !trimmed.is_empty() {
            out.push(MarkdownBlock::Paragraph(parse_inline_spans(trimmed)));
        }
    };

    for raw_line in input.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();

        if in_fence {
            if trimmed.starts_with("```") {
                blocks.push(MarkdownBlock::CodeBlock {
                    language: std::mem::take(&mut fence_lang),
                    lines: std::mem::take(&mut fence_lines),
                });
                in_fence = false;
            } else {
                fence_lines.push(line.to_owned());
            }
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("```") {
            flush_paragraph(&mut para_buf, &mut blocks);
            in_fence = true;
            fence_lang = rest.trim().to_owned();
            fence_lines.clear();
            continue;
        }

        if trimmed.is_empty() {
            flush_paragraph(&mut para_buf, &mut blocks);
            continue;
        }

        if is_horizontal_rule(trimmed) {
            flush_paragraph(&mut para_buf, &mut blocks);
            blocks.push(MarkdownBlock::HorizontalRule);
            continue;
        }

        if let Some((level, content)) = parse_heading_line(trimmed) {
            flush_paragraph(&mut para_buf, &mut blocks);
            blocks.push(MarkdownBlock::Heading {
                level,
                spans: parse_inline_spans(content),
            });
            continue;
        }

        if let Some(quote) = trimmed.strip_prefix('>') {
            flush_paragraph(&mut para_buf, &mut blocks);
            let content = quote.trim_start();
            blocks.push(MarkdownBlock::Blockquote(parse_inline_spans(content)));
            continue;
        }

        if let Some((marker, content)) = parse_list_line(trimmed) {
            flush_paragraph(&mut para_buf, &mut blocks);
            blocks.push(MarkdownBlock::BulletItem {
                marker,
                spans: parse_inline_spans(content),
            });
            continue;
        }

        para_buf.push(trimmed.to_owned());
    }

    if in_fence {
        blocks.push(MarkdownBlock::CodeBlock {
            language: fence_lang,
            lines: fence_lines,
        });
    } else {
        flush_paragraph(&mut para_buf, &mut blocks);
    }

    blocks
}

fn is_horizontal_rule(line: &str) -> bool {
    if line.len() < 3 {
        return false;
    }
    let ch = line.chars().next().unwrap_or(' ');
    if !matches!(ch, '-' | '*' | '_') {
        return false;
    }
    let mut count = 0usize;
    for c in line.chars() {
        if c == ch {
            count += 1;
        } else if !c.is_whitespace() {
            return false;
        }
    }
    count >= 3
}

fn parse_heading_line(line: &str) -> Option<(u8, &str)> {
    let hashes = line.bytes().take_while(|&b| b == b'#').count();
    if hashes == 0 || hashes > 3 {
        return None;
    }
    let rest = &line[hashes..];
    if !rest.starts_with(' ') && !rest.is_empty() {
        return None;
    }
    Some((hashes as u8, rest.trim()))
}

fn parse_list_line(line: &str) -> Option<(String, &str)> {
    if let Some(rest) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
        return Some(("\u{2022}".to_owned(), rest.trim()));
    }
    let digits_len = line.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits_len > 0 && digits_len <= 3 {
        let after_digits = &line[digits_len..];
        if let Some(rest) = after_digits.strip_prefix(". ") {
            return Some((format!("{}.", &line[..digits_len]), rest.trim()));
        }
    }
    None
}

pub fn parse_inline_spans(input: &str) -> Vec<InlineSpan> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;

    let flush_plain = |buf: &mut String, out: &mut Vec<InlineSpan>| {
        if !buf.is_empty() {
            out.push(InlineSpan::Plain(std::mem::take(buf)));
        }
    };

    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some((label, next_i)) = parse_markdown_link_label_only(input, i) {
                plain.push_str(&label);
                i = next_i;
                continue;
            }
        }
        if bytes[i] == b'`' {
            if let Some(end_rel) = input[i + 1..].find('`') {
                flush_plain(&mut plain, &mut out);
                let code = &input[i + 1..i + 1 + end_rel];
                if !code.is_empty() {
                    out.push(InlineSpan::Code(code.to_owned()));
                }
                i += end_rel + 2;
                continue;
            }
        }
        if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'*' {
            if let Some(end_rel) = input[i + 2..].find("**") {
                flush_plain(&mut plain, &mut out);
                let text = &input[i + 2..i + 2 + end_rel];
                if !text.is_empty() {
                    out.push(InlineSpan::Bold(strip_markdown_links(text)));
                }
                i += end_rel + 4;
                continue;
            }
        }
        if bytes[i] == b'*' {
            if let Some(end_rel) = input[i + 1..].find('*') {
                if end_rel > 0 {
                    flush_plain(&mut plain, &mut out);
                    let text = &input[i + 1..i + 1 + end_rel];
                    out.push(InlineSpan::Italic(strip_markdown_links(text)));
                    i += end_rel + 2;
                    continue;
                }
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            plain.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    flush_plain(&mut plain, &mut out);
    out
}

fn parse_markdown_link_label_only(input: &str, start: usize) -> Option<(String, usize)> {
    let rest = &input[start + 1..];
    let close_bracket = rest.find(']')?;
    let after_bracket = &rest[close_bracket + 1..];
    if !after_bracket.starts_with('(') {
        return None;
    }
    let close_paren = after_bracket[1..].find(')')?;
    let label = rest[..close_bracket].to_owned();
    let next_i = start + 1 + close_bracket + 1 + 1 + close_paren + 1;
    Some((label, next_i))
}

fn strip_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some((label, next_i)) = parse_markdown_link_label_only(input, i) {
                out.push_str(&label);
                i = next_i;
                continue;
            }
        }
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn render_inline_row(
    host: &dyn PhoenixHostOps,
    spans: &[InlineSpan],
    base_size: f32,
    base_weight: f32,
    base_color: [u8; 4],
) -> Option<PhoenixAnyElement> {
    if spans.len() == 1 {
        if let InlineSpan::Plain(text) = &spans[0] {
            return build_styled_text_div(
                host,
                text,
                base_size,
                base_weight,
                base_color,
                Some(base_size * 1.45),
            );
        }
    }

    let mut row = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut row);
    if let Some(sp) = unsafe { div_style_ptr(host, &mut row) } {
        unsafe {
            style_set_flex(sp, 0, Some(ALIGN_ITEMS_CENTER), None);
            style_set_flex_wrap(sp, true);
            style_set_gap(sp, 4.0, 2.0);
            style_set_w_full(sp);
        }
    }

    for span in spans {
        let elem = match span {
            InlineSpan::Plain(t) => build_styled_text_div(
                host,
                t,
                base_size,
                base_weight,
                base_color,
                Some(base_size * 1.45),
            ),
            InlineSpan::Bold(t) => build_styled_text_div(
                host,
                t,
                base_size,
                700.0,
                [0xF3, 0xF3, 0xF4, 0xFF],
                Some(base_size * 1.45),
            ),
            InlineSpan::Italic(t) => build_styled_text_div(
                host,
                t,
                base_size,
                500.0,
                [0xDB, 0xDE, 0xE1, 0xFF],
                Some(base_size * 1.45),
            ),
            InlineSpan::Code(code) => {
                let mut pill = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut pill);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut pill) } {
                    unsafe {
                        style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0x38]);
                        style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x1F]);
                        style_set_radius(sp, 4.0);
                        style_set_padding(sp, 1.0, 6.0, 1.0, 6.0);
                        style_set_text(sp, (base_size - 1.0).max(11.0), 500.0, [0xF3, 0xF3, 0xF4, 0xFF], None);
                    }
                }
                if let Some(txt) = host.gpui_shared_string_into_any(code) {
                    if push_child_into_phoenix_div(host, &mut pill, txt).is_err() {
                        host.release_any_element(txt);
                    }
                }
                let any = host.gpui_div_into_any(&mut pill);
                if any.is_valid() { Some(any) } else { None }
            }
        };
        if let Some(child) = elem {
            if push_child_into_phoenix_div(host, &mut row, child).is_err() {
                host.release_any_element(child);
            }
        }
    }

    let any = host.gpui_div_into_any(&mut row);
    if any.is_valid() { Some(any) } else { None }
}

pub fn render_markdown_card(
    host: &dyn PhoenixHostOps,
    markdown: &str,
) -> Option<PhoenixAnyElement> {
    let blocks = parse_markdown_blocks(markdown);
    let mut card = [0u8; PHOENIX_DIV_SIZE];
    host.gpui_div_new(&mut card);
    host.gpui_div_set_id_str(&mut card, "sunrise-markdown-readme");
    if let Some(sp) = unsafe { div_style_ptr(host, &mut card) } {
        unsafe {
            style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
            style_set_w_full(sp);
            style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x0D]);
            style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x1F]);
            style_set_radius(sp, 8.0);
            style_set_padding(sp, 16.0, 18.0, 16.0, 18.0);
            style_set_gap(sp, 0.0, 10.0);
        }
    }

    for block in &blocks {
        let child = match block {
            MarkdownBlock::Heading { level, spans } => {
                let (sz, wt, col, pb, rule) = match level {
                    1 => (20.0, 700.0, [0xF3, 0xF3, 0xF4, 0xFF], 8.0, true),
                    2 => (16.0, 600.0, [0xF3, 0xF3, 0xF4, 0xFF], 2.0, false),
                    _ => (14.0, 600.0, [0xE3, 0xE5, 0xE8, 0xFF], 0.0, false),
                };
                let mut hdr = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut hdr);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut hdr) } {
                    unsafe {
                        style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
                        style_set_w_full(sp);
                        if pb > 0.0 {
                            style_set_padding(sp, 2.0, 0.0, pb, 0.0);
                        }
                        if rule {
                            style_set_border_edges(sp, [0.0, 0.0, 1.0, 0.0], [0x97, 0x97, 0x9F, 0x1F]);
                        }
                    }
                }
                if let Some(inner) = render_inline_row(host, spans, sz, wt, col) {
                    if push_child_into_phoenix_div(host, &mut hdr, inner).is_err() {
                        host.release_any_element(inner);
                    }
                }
                let any = host.gpui_div_into_any(&mut hdr);
                if any.is_valid() { Some(any) } else { None }
            }
            MarkdownBlock::Paragraph(spans) => {
                render_inline_row(host, spans, 13.0, 400.0, [0xC5, 0xC6, 0xCA, 0xFF])
            }
            MarkdownBlock::BulletItem { marker, spans } => {
                let mut row = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut row);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut row) } {
                    unsafe {
                        style_set_flex(sp, 0, Some(ALIGN_ITEMS_START), None);
                        style_set_w_full(sp);
                        style_set_gap(sp, 8.0, 0.0);
                        style_set_padding(sp, 0.0, 0.0, 0.0, 6.0);
                    }
                }
                if let Some(m) =
                    build_styled_text_div(host, marker, 13.0, 600.0, [0x58, 0x65, 0xF2, 0xFF], Some(19.0))
                {
                    if push_child_into_phoenix_div(host, &mut row, m).is_err() {
                        host.release_any_element(m);
                    }
                }
                let mut body = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut body);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut body) } {
                    unsafe {
                        style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
                        style_set_flex_grow_shrink_basis(sp, Some(1.0), Some(1.0), Some(0.0));
                    }
                }
                if let Some(inner) =
                    render_inline_row(host, spans, 13.0, 400.0, [0xC5, 0xC6, 0xCA, 0xFF])
                {
                    if push_child_into_phoenix_div(host, &mut body, inner).is_err() {
                        host.release_any_element(inner);
                    }
                }
                let body_any = host.gpui_div_into_any(&mut body);
                if body_any.is_valid() {
                    if push_child_into_phoenix_div(host, &mut row, body_any).is_err() {
                        host.release_any_element(body_any);
                    }
                }
                let any = host.gpui_div_into_any(&mut row);
                if any.is_valid() { Some(any) } else { None }
            }
            MarkdownBlock::Blockquote(spans) => {
                let mut bq = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut bq);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut bq) } {
                    unsafe {
                        style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
                        style_set_w_full(sp);
                        style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x14]);
                        style_set_border_edges(sp, [0.0, 0.0, 0.0, 3.0], [0x58, 0x65, 0xF2, 0xFF]);
                        style_set_radius(sp, 4.0);
                        style_set_padding(sp, 8.0, 12.0, 8.0, 12.0);
                    }
                }
                if let Some(inner) =
                    render_inline_row(host, spans, 13.0, 400.0, [0xDB, 0xDE, 0xE1, 0xFF])
                {
                    if push_child_into_phoenix_div(host, &mut bq, inner).is_err() {
                        host.release_any_element(inner);
                    }
                }
                let any = host.gpui_div_into_any(&mut bq);
                if any.is_valid() { Some(any) } else { None }
            }
            MarkdownBlock::CodeBlock { language, lines } => {
                let mut cb = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut cb);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut cb) } {
                    unsafe {
                        style_set_flex(sp, 1, Some(ALIGN_ITEMS_START), None);
                        style_set_w_full(sp);
                        style_set_bg_rgba(sp, [0x00, 0x00, 0x00, 0x3D]);
                        style_set_border(sp, 1.0, [0x97, 0x97, 0x9F, 0x1F]);
                        style_set_radius(sp, 8.0);
                        style_set_padding(sp, 10.0, 12.0, 10.0, 12.0);
                        style_set_gap(sp, 0.0, 2.0);
                    }
                }
                if !language.is_empty() {
                    if let Some(lang_el) = build_styled_text_div(
                        host,
                        &language.to_ascii_uppercase(),
                        10.0,
                        600.0,
                        [0x80, 0x84, 0x8E, 0xFF],
                        Some(14.0),
                    ) {
                        if push_child_into_phoenix_div(host, &mut cb, lang_el).is_err() {
                            host.release_any_element(lang_el);
                        }
                    }
                }
                let joined = lines.join("\n");
                if let Some(code_el) = build_styled_text_div(
                    host,
                    &joined,
                    12.0,
                    400.0,
                    [0xDB, 0xDE, 0xE1, 0xFF],
                    Some(17.0),
                ) {
                    if push_child_into_phoenix_div(host, &mut cb, code_el).is_err() {
                        host.release_any_element(code_el);
                    }
                }
                let any = host.gpui_div_into_any(&mut cb);
                if any.is_valid() { Some(any) } else { None }
            }
            MarkdownBlock::HorizontalRule => {
                let mut hr = [0u8; PHOENIX_DIV_SIZE];
                host.gpui_div_new(&mut hr);
                if let Some(sp) = unsafe { div_style_ptr(host, &mut hr) } {
                    unsafe {
                        style_set_w_full(sp);
                        style_set_size_px(sp, None, Some(1.0));
                        style_set_bg_rgba(sp, [0x97, 0x97, 0x9F, 0x26]);
                        style_set_margin(sp, 4.0, 0.0, 4.0, 0.0);
                    }
                }
                let any = host.gpui_div_into_any(&mut hr);
                if any.is_valid() { Some(any) } else { None }
            }
        };
        if let Some(elem) = child {
            if push_child_into_phoenix_div(host, &mut card, elem).is_err() {
                host.release_any_element(elem);
            }
        }
    }

    let any = host.gpui_div_into_any(&mut card);
    if any.is_valid() { Some(any) } else { None }
}
