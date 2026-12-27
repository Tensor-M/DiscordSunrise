use sunrise_abi::{AlignValue, Edges};

use crate::splicer::{PhoenixAnyElement, PhoenixHostOps};
use crate::theme_tokens::{ColorToken, current_live_tokens_arc, mana};
use crate::ui_kit::{
    MONOSPACE_FONT, RetainedNode, code_block, col, divider, fill_col, materialize_retained_node,
    row, text, wrapped_text,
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
                let segment = &input[i + 2..i + 2 + end_rel];
                if !segment.is_empty() {
                    out.push(InlineSpan::Bold(strip_markdown_links(segment)));
                }
                i += end_rel + 4;
                continue;
            }
        }
        if bytes[i] == b'*' {
            if let Some(end_rel) = input[i + 1..].find('*') {
                if end_rel > 0 {
                    flush_plain(&mut plain, &mut out);
                    let segment = &input[i + 1..i + 1 + end_rel];
                    out.push(InlineSpan::Italic(strip_markdown_links(segment)));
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

/// Text styles of Discord's own markdown: size, line height, weight, colour token.
struct TextLook {
    size: f32,
    line: f32,
    weight: u16,
    color: &'static str,
}

const BODY: TextLook = TextLook {
    size: 14.0,
    line: 20.0,
    weight: 400,
    color: "text_subtle",
};

fn styled(node: RetainedNode, look: &TextLook, weight: u16, color: &str) -> RetainedNode {
    node.with_style(|s| {
        s.font_size(look.size)
            .line_height(look.line)
            .font_weight(weight)
            .fg(mana(color))
    })
}

/// Text that shares its line with other styles has to wrap word by word. Each word keeps the
/// space after it, so punctuation stays attached to what it follows.
fn push_words(out: &mut Vec<RetainedNode>, content: &str, look: &TextLook, weight: u16, color: &str) {
    for word in content.split_inclusive(' ') {
        out.push(styled(text(word), look, weight, color));
    }
}

fn build_inline_row(spans: &[InlineSpan], look: &TextLook) -> RetainedNode {
    if let [InlineSpan::Plain(content)] = spans {
        return styled(wrapped_text(content), look, look.weight, look.color);
    }
    let mut pieces = Vec::new();
    for span in spans {
        match span {
            InlineSpan::Plain(t) => push_words(&mut pieces, t, look, look.weight, look.color),
            InlineSpan::Bold(t) => {
                push_words(&mut pieces, t, look, look.weight.max(600), "text_strong");
            }
            InlineSpan::Italic(t) => push_words(&mut pieces, t, look, look.weight, "text_strong"),
            InlineSpan::Code(code) => pieces.push(
                row()
                    .with_style(|s| {
                        s.align(AlignValue::Center)
                            .bg(ColorToken::BgBase.to_color_value())
                            .border(1.0, ColorToken::BorderSubtle.to_color_value())
                            .radius(4.0)
                            .px(3.0)
                    })
                    .child(text(code).with_style(|s| {
                        s.font_family(MONOSPACE_FONT)
                            .font_size((look.size * 0.875).round())
                            .line_height(look.line - 2.0)
                    })),
            ),
        }
    }
    row()
        .with_style(|s| s.w_full().wrap().align(AlignValue::Center))
        .children(pieces)
}

fn build_block(block: &MarkdownBlock) -> RetainedNode {
    match block {
        MarkdownBlock::Heading { level, spans } => {
            let (size, line, top) = match level {
                1 => (20.0, 24.0, 8.0),
                2 => (16.0, 20.0, 8.0),
                _ => (14.0, 18.0, 4.0),
            };
            let look = TextLook {
                size,
                line,
                weight: 600,
                color: "text_strong",
            };
            col()
                .with_style(|s| {
                    s.w_full().pad(Edges {
                        top,
                        ..Default::default()
                    })
                })
                .child(build_inline_row(spans, &look))
        }
        MarkdownBlock::Paragraph(spans) => build_inline_row(spans, &BODY),
        MarkdownBlock::BulletItem { marker, spans } => row()
            .with_style(|s| s.w_full().align(AlignValue::Start).gap(8.0).pad(Edges {
                left: 8.0,
                ..Default::default()
            }))
            .child(styled(text(marker), &BODY, BODY.weight, "text_subtle"))
            .child(fill_col().child(build_inline_row(spans, &BODY))),
        MarkdownBlock::Blockquote(spans) => row()
            .with_style(|s| s.w_full().align(AlignValue::Stretch).gap(12.0))
            .child(RetainedNode::default().with_style(|s| {
                s.w(4.0)
                    .flex_shrink(0.0)
                    .radius(4.0)
                    .bg(ColorToken::BorderNormal.to_color_value())
            }))
            .child(fill_col().child(build_inline_row(spans, &BODY))),
        MarkdownBlock::CodeBlock { lines, .. } => code_block(lines.join("\n")),
        MarkdownBlock::HorizontalRule => divider(),
    }
}

pub fn build_markdown_nodes(markdown: &str) -> Vec<RetainedNode> {
    parse_markdown_blocks(markdown).iter().map(build_block).collect()
}

pub fn build_markdown_card_node(markdown: &str) -> RetainedNode {
    col()
        .with_id("sunrise-markdown-readme")
        .with_style(|s| s.w_full().gap(8.0))
        .children(build_markdown_nodes(markdown))
}

pub fn render_markdown_card(
    host: &dyn PhoenixHostOps,
    markdown: &str,
) -> Option<PhoenixAnyElement> {
    let card = build_markdown_card_node(markdown);
    let patcher = crate::seams::global_seam_coordinator()
        .map(|s| s.style_patcher.read().clone())
        .unwrap_or_else(crate::seams::StyleRefinementPatcher::canonical);
    let tokens = current_live_tokens_arc();
    materialize_retained_node(
        host,
        &patcher,
        &tokens,
        &card,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
    )
    .ok()
    .filter(|elem| elem.is_valid())
}
