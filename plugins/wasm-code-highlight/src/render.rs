use crate::lexer::{tokenize, Language, Token, TokenType};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaletteName {
    Midnight,
    Gruvbox,
    Monokai,
}

impl PaletteName {
    pub fn from_name(name: &str) -> Self {
        match name.trim().to_ascii_lowercase().as_str() {
            "gruvbox" => Self::Gruvbox,
            "monokai" => Self::Monokai,
            _ => Self::Midnight,
        }
    }
}

pub fn token_rgba(token_type: TokenType, palette: PaletteName) -> (u8, u8, u8, u8) {
    match palette {
        PaletteName::Midnight => match token_type {
            TokenType::Plain => (220, 224, 236, 255),
            TokenType::Keyword => (198, 120, 221, 255),
            TokenType::TypeName => (229, 192, 123, 255),
            TokenType::StringLit => (152, 195, 121, 255),
            TokenType::NumberLit => (209, 154, 102, 255),
            TokenType::Comment => (116, 124, 145, 255),
            TokenType::Function => (97, 175, 239, 255),
            TokenType::Macro => (86, 182, 194, 255),
            TokenType::Property => (122, 162, 247, 255),
            TokenType::Operator => (137, 221, 255, 255),
            TokenType::Punctuation => (171, 178, 191, 255),
            TokenType::Flag => (125, 207, 255, 255),
            TokenType::Attribute => (224, 175, 104, 255),
            TokenType::Boolean => (247, 118, 142, 255),
            TokenType::Variable => (224, 108, 117, 255),
            TokenType::Selector => (255, 158, 100, 255),
        },
        PaletteName::Gruvbox => match token_type {
            TokenType::Plain => (235, 219, 178, 255),
            TokenType::Keyword => (251, 73, 52, 255),
            TokenType::TypeName => (250, 189, 47, 255),
            TokenType::StringLit => (184, 187, 38, 255),
            TokenType::NumberLit => (211, 134, 155, 255),
            TokenType::Comment => (146, 131, 116, 255),
            TokenType::Function => (142, 192, 124, 255),
            TokenType::Macro => (254, 128, 25, 255),
            TokenType::Property => (131, 165, 152, 255),
            TokenType::Operator => (254, 128, 25, 255),
            TokenType::Punctuation => (168, 153, 132, 255),
            TokenType::Flag => (131, 165, 152, 255),
            TokenType::Attribute => (250, 189, 47, 255),
            TokenType::Boolean => (211, 134, 155, 255),
            TokenType::Variable => (131, 165, 152, 255),
            TokenType::Selector => (254, 128, 25, 255),
        },
        PaletteName::Monokai => match token_type {
            TokenType::Plain => (248, 248, 242, 255),
            TokenType::Keyword => (249, 38, 114, 255),
            TokenType::TypeName => (102, 217, 239, 255),
            TokenType::StringLit => (230, 219, 116, 255),
            TokenType::NumberLit => (174, 129, 255, 255),
            TokenType::Comment => (117, 113, 94, 255),
            TokenType::Function => (166, 226, 46, 255),
            TokenType::Macro => (253, 151, 31, 255),
            TokenType::Property => (102, 217, 239, 255),
            TokenType::Operator => (249, 38, 114, 255),
            TokenType::Punctuation => (200, 200, 192, 255),
            TokenType::Flag => (253, 151, 31, 255),
            TokenType::Attribute => (166, 226, 46, 255),
            TokenType::Boolean => (174, 129, 255, 255),
            TokenType::Variable => (253, 151, 31, 255),
            TokenType::Selector => (166, 226, 46, 255),
        },
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColorValue {
    Rgba(u8, u8, u8, u8),
    Token(String),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlexDir {
    Row,
    Column,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct StyleProps {
    pub direction: Option<FlexDir>,
    pub gap: Option<f32>,
    pub padding: Option<Edges>,
    pub margin: Option<Edges>,
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub radius: Option<f32>,
    pub bg: Option<ColorValue>,
    pub fg: Option<ColorValue>,
    pub border_width: Option<f32>,
    pub border_color: Option<ColorValue>,
    pub opacity: Option<f32>,
    pub font_size: Option<f32>,
    pub font_weight: Option<u16>,
    pub monospace: Option<bool>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum WidgetType {
    Box,
    Row,
    Column,
    Text(String),
    Badge(String),
    CodeBlock { language: String, code: String },
}

#[derive(Debug, Clone, PartialEq)]
pub struct UiNode {
    pub id: u32,
    pub widget_type: WidgetType,
    pub style: StyleProps,
    pub classes: Vec<String>,
    pub on_click: Option<u32>,
    pub on_change: Option<u32>,
    pub children: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiOp {
    ReplaceTree { root: Option<u32>, nodes: Vec<UiNode> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColoredSpan {
    pub token_type: TokenType,
    pub text: String,
    pub color: (u8, u8, u8, u8),
    pub line: u32,
}

pub fn token_class(token_type: TokenType) -> &'static str {
    match token_type {
        TokenType::Plain => "tok-plain",
        TokenType::Keyword => "tok-keyword",
        TokenType::TypeName => "tok-type",
        TokenType::StringLit => "tok-string",
        TokenType::NumberLit => "tok-number",
        TokenType::Comment => "tok-comment",
        TokenType::Function => "tok-fn",
        TokenType::Macro => "tok-macro",
        TokenType::Property => "tok-prop",
        TokenType::Operator => "tok-op",
        TokenType::Punctuation => "tok-punct",
        TokenType::Flag => "tok-flag",
        TokenType::Attribute => "tok-attr",
        TokenType::Boolean => "tok-bool",
        TokenType::Variable => "tok-var",
        TokenType::Selector => "tok-selector",
    }
}

pub fn highlight_spans(language_tag: &str, code: &str, palette: PaletteName) -> Vec<ColoredSpan> {
    let lang = Language::from_tag(language_tag);
    tokenize(lang, code)
        .into_iter()
        .map(|tok| ColoredSpan {
            color: token_rgba(tok.token_type, palette),
            token_type: tok.token_type,
            text: tok.text,
            line: tok.line,
        })
        .collect()
}

pub fn build_highlight_tree(
    language_tag: &str,
    code: &str,
    palette: PaletteName,
    show_line_numbers: bool,
    start_id: u32,
) -> UiOp {
    let lang = Language::from_tag(language_tag);
    let tokens = tokenize(lang, code);
    let mut next_id = start_id;
    let mut alloc_id = || {
        let id = next_id;
        next_id += 1;
        id
    };

    let root_id = alloc_id();
    let header_id = alloc_id();
    let badge_id = alloc_id();
    let lines_count = code.split('\n').count().max(1);
    let meta_id = alloc_id();
    let code_block_id = alloc_id();
    let lines_container_id = alloc_id();

    let mut nodes = Vec::new();
    let root_children = vec![header_id, lines_container_id, code_block_id];

    let (bg_rgba, border_rgba, muted_rgba) = match palette {
        PaletteName::Midnight => ((22, 24, 34, 240), (48, 54, 72, 255), (140, 148, 170, 255)),
        PaletteName::Gruvbox => ((40, 40, 40, 245), (80, 73, 69, 255), (168, 153, 132, 255)),
        PaletteName::Monokai => ((39, 40, 34, 245), (73, 72, 62, 255), (160, 158, 144, 255)),
    };

    nodes.push(UiNode {
        id: badge_id,
        widget_type: WidgetType::Badge(lang.display_name().to_owned()),
        style: StyleProps {
            font_size: Some(11.0),
            font_weight: Some(600),
            fg: Some(ColorValue::Token("--text-normal".to_owned())),
            ..StyleProps::default()
        },
        classes: vec!["code-lang-badge".to_owned()],
        on_click: None,
        on_change: None,
        children: Vec::new(),
    });

    nodes.push(UiNode {
        id: meta_id,
        widget_type: WidgetType::Text(format!("{lines_count} lines")),
        style: StyleProps {
            font_size: Some(11.0),
            fg: Some(ColorValue::Rgba(
                muted_rgba.0,
                muted_rgba.1,
                muted_rgba.2,
                muted_rgba.3,
            )),
            ..StyleProps::default()
        },
        classes: vec!["code-line-count".to_owned()],
        on_click: None,
        on_change: None,
        children: Vec::new(),
    });

    nodes.push(UiNode {
        id: header_id,
        widget_type: WidgetType::Row,
        style: StyleProps {
            direction: Some(FlexDir::Row),
            gap: Some(8.0),
            padding: Some(Edges {
                top: 4.0,
                right: 10.0,
                bottom: 4.0,
                left: 10.0,
            }),
            border_color: Some(ColorValue::Rgba(
                border_rgba.0,
                border_rgba.1,
                border_rgba.2,
                border_rgba.3,
            )),
            border_width: Some(1.0),
            ..StyleProps::default()
        },
        classes: vec!["code-block-header".to_owned()],
        on_click: None,
        on_change: None,
        children: vec![badge_id, meta_id],
    });

    let mut line_buckets: Vec<Vec<Token>> = vec![Vec::new()];
    for tok in tokens {
        let mut parts = tok.text.split('\n').peekable();
        while let Some(part) = parts.next() {
            if !part.is_empty() {
                line_buckets.last_mut().unwrap().push(Token {
                    token_type: tok.token_type,
                    text: part.to_owned(),
                    line: tok.line,
                    col: tok.col,
                });
            }
            if parts.peek().is_some() {
                line_buckets.push(Vec::new());
            }
        }
    }

    let mut line_ids = Vec::with_capacity(line_buckets.len());
    for (idx, bucket) in line_buckets.into_iter().enumerate() {
        let row_id = alloc_id();
        let mut row_children = Vec::with_capacity(bucket.len() + 1);
        if show_line_numbers {
            let gutter_id = alloc_id();
            nodes.push(UiNode {
                id: gutter_id,
                widget_type: WidgetType::Text(format!("{:>3} ", idx + 1)),
                style: StyleProps {
                    font_size: Some(12.0),
                    monospace: Some(true),
                    fg: Some(ColorValue::Rgba(
                        muted_rgba.0,
                        muted_rgba.1,
                        muted_rgba.2,
                        180,
                    )),
                    ..StyleProps::default()
                },
                classes: vec!["code-line-number".to_owned()],
                on_click: None,
                on_change: None,
                children: Vec::new(),
            });
            row_children.push(gutter_id);
        }
        for tok in bucket {
            let (r, g, b, a) = token_rgba(tok.token_type, palette);
            let span_id = alloc_id();
            nodes.push(UiNode {
                id: span_id,
                widget_type: WidgetType::Text(tok.text),
                style: StyleProps {
                    font_size: Some(12.5),
                    monospace: Some(true),
                    fg: Some(ColorValue::Rgba(r, g, b, a)),
                    font_weight: if tok.token_type == TokenType::Keyword {
                        Some(600)
                    } else {
                        Some(400)
                    },
                    ..StyleProps::default()
                },
                classes: vec!["code-span".to_owned(), token_class(tok.token_type).to_owned()],
                on_click: None,
                on_change: None,
                children: Vec::new(),
            });
            row_children.push(span_id);
        }
        nodes.push(UiNode {
            id: row_id,
            widget_type: WidgetType::Row,
            style: StyleProps {
                direction: Some(FlexDir::Row),
                gap: Some(0.0),
                monospace: Some(true),
                ..StyleProps::default()
            },
            classes: vec!["code-line".to_owned()],
            on_click: None,
            on_change: None,
            children: row_children,
        });
        line_ids.push(row_id);
    }

    nodes.push(UiNode {
        id: lines_container_id,
        widget_type: WidgetType::Column,
        style: StyleProps {
            direction: Some(FlexDir::Column),
            gap: Some(2.0),
            padding: Some(Edges {
                top: 8.0,
                right: 10.0,
                bottom: 8.0,
                left: 10.0,
            }),
            monospace: Some(true),
            ..StyleProps::default()
        },
        classes: vec!["code-lines".to_owned()],
        on_click: None,
        on_change: None,
        children: line_ids,
    });

    nodes.push(UiNode {
        id: code_block_id,
        widget_type: WidgetType::CodeBlock {
            language: language_tag.to_owned(),
            code: code.to_owned(),
        },
        style: StyleProps {
            font_size: Some(12.5),
            monospace: Some(true),
            opacity: Some(0.0),
            height: Some(0.0),
            ..StyleProps::default()
        },
        classes: vec!["code-raw-fallback".to_owned()],
        on_click: None,
        on_change: None,
        children: Vec::new(),
    });

    nodes.push(UiNode {
        id: root_id,
        widget_type: WidgetType::Column,
        style: StyleProps {
            direction: Some(FlexDir::Column),
            gap: Some(0.0),
            radius: Some(8.0),
            bg: Some(ColorValue::Rgba(
                bg_rgba.0, bg_rgba.1, bg_rgba.2, bg_rgba.3,
            )),
            border_width: Some(1.0),
            border_color: Some(ColorValue::Rgba(
                border_rgba.0,
                border_rgba.1,
                border_rgba.2,
                border_rgba.3,
            )),
            monospace: Some(true),
            ..StyleProps::default()
        },
        classes: vec![
            "sunrise-code-block".to_owned(),
            format!("lang-{}", lang.display_name().to_ascii_lowercase()),
        ],
        on_click: None,
        on_change: None,
        children: root_children,
    });

    UiOp::ReplaceTree {
        root: Some(root_id),
        nodes,
    }
}
