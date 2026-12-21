use sunrise_abi::css::{Combinator, LayerOrder, ThemeImportDiagnostic};

use crate::error::CssError;
use crate::lexer::{Token, TokenType, tokenize};

#[derive(Debug, Clone, PartialEq)]
pub enum PredicateAst {
    Any,
    IdExact(String),
    IdPrefix(String),
    IdSuffix(String),
    IdContains(String),
    Class(String),
    Role(String),
    Label(String),
    ViewTag(String),
    LeylineTag(String),
    DataAttr { key: String, value: Option<String> },
    PseudoHover,
    PseudoActive,
    PseudoFocus,
    PseudoChecked,
    PseudoDisabled,
    PseudoFirstChild,
    PseudoLastChild,
    NthChild { a: i32, b: i32 },
    Not(Box<PredicateAst>),
    Has(Box<SelectorAst>),
    RawUnsupported(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct CompoundAst {
    pub predicates: Vec<PredicateAst>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectorAst {
    pub raw: String,
    pub line: usize,
    pub head: CompoundAst,
    pub chain: Vec<(Combinator, CompoundAst)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DeclarationAst {
    pub name: String,
    pub value: String,
    pub important: bool,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RuleAst {
    pub layer: Option<LayerOrder>,
    pub line: usize,
    pub selectors: Vec<SelectorAst>,
    pub declarations: Vec<DeclarationAst>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyframeStopAst {
    pub offset: f32,
    pub declarations: Vec<DeclarationAst>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct KeyframesAst {
    pub name: String,
    pub line: usize,
    pub stops: Vec<KeyframeStopAst>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct FontFaceAst {
    pub line: usize,
    pub declarations: Vec<DeclarationAst>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct WallpaperAst {
    pub line: usize,
    pub declarations: Vec<DeclarationAst>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AstItem {
    Rule(RuleAst),
    Keyframes(KeyframesAst),
    FontFace(FontFaceAst),
    Wallpaper(WallpaperAst),
}

#[derive(Debug, Clone, Default)]
pub struct StylesheetAst {
    pub declared_layers: Vec<LayerOrder>,
    pub items: Vec<AstItem>,
    pub diagnostics: Vec<ThemeImportDiagnostic>,
}

#[derive(Debug, Clone, Copy)]
pub struct ParseOptions {
    pub prefers_dark: bool,
    pub reduced_motion: bool,
}

impl Default for ParseOptions {
    fn default() -> Self {
        Self {
            prefers_dark: true,
            reduced_motion: false,
        }
    }
}

pub fn parse_stylesheet(input: &str) -> StylesheetAst {
    parse_stylesheet_with_options(input, ParseOptions::default())
}

pub fn parse_stylesheet_with_options(input: &str, options: ParseOptions) -> StylesheetAst {
    let tokens = tokenize(input);
    let mut parser = Parser {
        src: input,
        tokens: &tokens,
        pos: 0,
        options,
        ast: StylesheetAst::default(),
    };
    parser.parse_block(None, false);
    parser.ast
}

pub fn parse_selector_list(input: &str) -> Result<Vec<SelectorAst>, CssError> {
    let tokens = tokenize(input);
    let mut parser = Parser {
        src: input,
        tokens: &tokens,
        pos: 0,
        options: ParseOptions::default(),
        ast: StylesheetAst::default(),
    };
    let selectors = parser.parse_selectors_until(&[TokenType::Eof]);
    if selectors.is_empty() {
        return Err(CssError::Parse {
            line: 1,
            message: format!("invalid selector: '{input}'"),
        });
    }
    Ok(selectors)
}

pub fn parse_nth_child(raw: &str) -> Option<(i32, i32)> {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if compact.is_empty() {
        return None;
    }
    let expr = compact.split("of").next().unwrap_or(&compact);
    match expr {
        "odd" => return Some((2, 1)),
        "even" => return Some((2, 0)),
        _ => {}
    }
    if let Some(n_pos) = expr.find('n') {
        let a_str = &expr[..n_pos];
        let b_str = &expr[n_pos + 1..];
        let a = match a_str {
            "" | "+" => 1,
            "-" => -1,
            s => s.parse::<i32>().ok()?,
        };
        let b = if b_str.is_empty() {
            0
        } else {
            b_str.parse::<i32>().ok()?
        };
        Some((a, b))
    } else {
        let b = expr.parse::<i32>().ok()?;
        Some((0, b))
    }
}

struct Parser<'a> {
    src: &'a str,
    tokens: &'a [Token<'a>],
    pos: usize,
    options: ParseOptions,
    ast: StylesheetAst,
}

impl<'a> Parser<'a> {
    #[inline]
    fn peek(&self) -> &'a Token<'a> {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("eof token present"))
    }

    #[inline]
    fn bump(&mut self) -> &'a Token<'a> {
        let tok = self.peek();
        if !matches!(tok.token_type, TokenType::Eof) {
            self.pos += 1;
        }
        tok
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek().token_type, TokenType::Whitespace) {
            self.pos += 1;
        }
    }

    fn push_diag(&mut self, line: usize, severity: &str, message: impl Into<String>) {
        self.ast.diagnostics.push(ThemeImportDiagnostic {
            line,
            severity: severity.to_owned(),
            message: message.into(),
        });
    }

    fn parse_block(&mut self, active_layer: Option<LayerOrder>, stop_at_rbrace: bool) {
        loop {
            self.skip_ws();
            match self.peek().token_type {
                TokenType::Eof => break,
                TokenType::RBrace if stop_at_rbrace => {
                    self.bump();
                    break;
                }
                TokenType::RBrace => {
                    let line = self.peek().line;
                    self.bump();
                    self.push_diag(line, "warning", "unexpected closing brace");
                }
                TokenType::Semicolon => {
                    self.bump();
                }
                TokenType::AtKeyword(_) => {
                    self.parse_at_rule(active_layer);
                }
                _ => {
                    self.parse_qualified_rule(active_layer);
                }
            }
        }
    }

    fn parse_at_rule(&mut self, active_layer: Option<LayerOrder>) {
        let tok = self.bump();
        let line = tok.line;
        let name = match tok.token_type {
            TokenType::AtKeyword(s) => s.to_ascii_lowercase(),
            _ => return,
        };

        let prelude_start = self.peek().start;
        let mut prelude_end = prelude_start;
        let mut depth = 0usize;
        let prelude_tokens_start = self.pos;

        loop {
            match self.peek().token_type {
                TokenType::Eof => break,
                TokenType::Semicolon if depth == 0 => {
                    let sem = self.bump();
                    prelude_end = sem.start;
                    self.handle_statement_at_rule(&name, line, &self.src[prelude_start..prelude_end].trim());
                    return;
                }
                TokenType::LBrace if depth == 0 => {
                    let lb = self.bump();
                    prelude_end = lb.start;
                    break;
                }
                TokenType::LParen | TokenType::LBracket => {
                    depth += 1;
                    self.bump();
                }
                TokenType::RParen | TokenType::RBracket => {
                    depth = depth.saturating_sub(1);
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }

        let _ = prelude_tokens_start;
        let prelude = self.src.get(prelude_start..prelude_end).unwrap_or("").trim();

        match name.as_str() {
            "layer" => {
                let layer = parse_layer_name(prelude);
                if let Some(l) = layer {
                    if !self.ast.declared_layers.contains(&l) {
                        self.ast.declared_layers.push(l);
                    }
                    self.parse_block(Some(l), true);
                } else {
                    self.push_diag(line, "warning", format!("unknown @layer name '{prelude}', treating as user layer"));
                    self.parse_block(active_layer.or(Some(LayerOrder::User)), true);
                }
            }
            "media" => {
                if self.media_matches(prelude) {
                    self.parse_block(active_layer, true);
                } else {
                    self.skip_balanced_block();
                }
            }
            "keyframes" | "-webkit-keyframes" => {
                let kf_name = prelude.trim().to_owned();
                let stops = self.parse_keyframes_body();
                self.ast.items.push(AstItem::Keyframes(KeyframesAst {
                    name: kf_name,
                    line,
                    stops,
                }));
            }
            "font-face" => {
                let declarations = self.parse_declarations_block();
                self.ast.items.push(AstItem::FontFace(FontFaceAst {
                    line,
                    declarations,
                }));
            }
            "wallpaper" => {
                let declarations = self.parse_declarations_block();
                self.ast.items.push(AstItem::Wallpaper(WallpaperAst {
                    line,
                    declarations,
                }));
            }
            "supports" => {
                self.parse_block(active_layer, true);
            }
            _ => {
                self.push_diag(line, "info", format!("ignored unsupported @{name} rule"));
                self.skip_balanced_block();
            }
        }
    }

    fn handle_statement_at_rule(&mut self, name: &str, line: usize, prelude: &str) {
        if name == "layer" {
            for part in prelude.split(',') {
                let trimmed = part.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(layer) = parse_layer_name(trimmed) {
                    if !self.ast.declared_layers.contains(&layer) {
                        self.ast.declared_layers.push(layer);
                    }
                } else {
                    self.push_diag(line, "warning", format!("unknown @layer entry '{trimmed}'"));
                }
            }
        } else if name == "import" {
            self.push_diag(line, "info", format!("external @import skipped: {prelude}"));
        }
    }

    fn media_matches(&self, prelude: &str) -> bool {
        let lower = prelude.to_ascii_lowercase();
        if lower.contains("prefers-color-scheme") {
            if lower.contains("light") && self.options.prefers_dark {
                return false;
            }
            if lower.contains("dark") && !self.options.prefers_dark {
                return false;
            }
        }
        if lower.contains("prefers-reduced-motion") {
            if lower.contains("reduce") && !self.options.reduced_motion {
                return false;
            }
            if lower.contains("no-preference") && self.options.reduced_motion {
                return false;
            }
        }
        true
    }

    fn skip_balanced_block(&mut self) {
        let mut depth = 1usize;
        while depth > 0 {
            match self.bump().token_type {
                TokenType::Eof => break,
                TokenType::LBrace => depth += 1,
                TokenType::RBrace => depth -= 1,
                _ => {}
            }
        }
    }

    fn parse_qualified_rule(&mut self, active_layer: Option<LayerOrder>) {
        let start_line = self.peek().line;
        let selectors = self.parse_selectors_until(&[TokenType::LBrace, TokenType::Eof]);
        if !matches!(self.peek().token_type, TokenType::LBrace) {
            if !selectors.is_empty() {
                self.push_diag(start_line, "warning", "expected '{' after selector list");
            }
            return;
        }
        self.bump();
        let declarations = self.parse_declarations_block();
        if !selectors.is_empty() {
            self.ast.items.push(AstItem::Rule(RuleAst {
                layer: active_layer,
                line: start_line,
                selectors,
                declarations,
            }));
        }
    }

    fn parse_keyframes_body(&mut self) -> Vec<KeyframeStopAst> {
        let mut stops = Vec::new();
        loop {
            self.skip_ws();
            match self.peek().token_type {
                TokenType::Eof => break,
                TokenType::RBrace => {
                    self.bump();
                    break;
                }
                _ => {}
            }
            let prelude_start = self.peek().start;
            let mut prelude_end = prelude_start;
            while !matches!(self.peek().token_type, TokenType::LBrace | TokenType::RBrace | TokenType::Eof) {
                let tok = self.bump();
                prelude_end = tok.end;
            }
            if !matches!(self.peek().token_type, TokenType::LBrace) {
                break;
            }
            self.bump();
            let declarations = self.parse_declarations_block();
            let prelude = self.src.get(prelude_start..prelude_end).unwrap_or("");
            for part in prelude.split(',') {
                let label = part.trim().to_ascii_lowercase();
                let offset = if label == "from" {
                    Some(0.0)
                } else if label == "to" {
                    Some(1.0)
                } else if let Some(num) = label.strip_suffix('%') {
                    num.trim().parse::<f32>().ok().map(|p| (p / 100.0).clamp(0.0, 1.0))
                } else {
                    None
                };
                if let Some(off) = offset {
                    stops.push(KeyframeStopAst {
                        offset: off,
                        declarations: declarations.clone(),
                    });
                }
            }
        }
        stops
    }

    fn parse_declarations_block(&mut self) -> Vec<DeclarationAst> {
        let mut declarations = Vec::new();
        loop {
            self.skip_ws();
            match self.peek().token_type {
                TokenType::Eof => break,
                TokenType::RBrace => {
                    self.bump();
                    break;
                }
                TokenType::Semicolon => {
                    self.bump();
                    continue;
                }
                _ => {}
            }

            let line = self.peek().line;
            let name = match self.peek().token_type {
                TokenType::Ident(s) => {
                    let out = s.to_owned();
                    self.bump();
                    out
                }
                _ => {
                    self.skip_to_declaration_end();
                    self.push_diag(line, "warning", "malformed declaration property name");
                    continue;
                }
            };

            self.skip_ws();
            if !matches!(self.peek().token_type, TokenType::Colon) {
                self.skip_to_declaration_end();
                self.push_diag(line, "warning", format!("missing ':' after property '{name}'"));
                continue;
            }
            self.bump();
            self.skip_ws();

            let val_start = self.peek().start;
            let mut val_end = val_start;
            let mut depth = 0usize;
            while !matches!(self.peek().token_type, TokenType::Eof) {
                match self.peek().token_type {
                    TokenType::Semicolon if depth == 0 => {
                        self.bump();
                        break;
                    }
                    TokenType::RBrace if depth == 0 => break,
                    TokenType::LParen | TokenType::LBracket | TokenType::Function(_) => {
                        depth += 1;
                        val_end = self.bump().end;
                    }
                    TokenType::RParen | TokenType::RBracket => {
                        depth = depth.saturating_sub(1);
                        val_end = self.bump().end;
                    }
                    TokenType::LBrace => {
                        depth += 1;
                        val_end = self.bump().end;
                    }
                    _ => {
                        val_end = self.bump().end;
                    }
                }
            }

            let raw_value = self.src.get(val_start..val_end).unwrap_or("").trim();
            let (value, important) = strip_important(raw_value);
            declarations.push(DeclarationAst {
                name: if name.starts_with("--") {
                    name
                } else {
                    name.to_ascii_lowercase()
                },
                value: value.to_owned(),
                important,
                line,
            });
        }
        declarations
    }

    fn skip_to_declaration_end(&mut self) {
        let mut depth = 0usize;
        while !matches!(self.peek().token_type, TokenType::Eof) {
            match self.peek().token_type {
                TokenType::Semicolon if depth == 0 => {
                    self.bump();
                    return;
                }
                TokenType::RBrace if depth == 0 => return,
                TokenType::LParen | TokenType::LBracket | TokenType::LBrace | TokenType::Function(_) => {
                    depth += 1;
                    self.bump();
                }
                TokenType::RParen | TokenType::RBracket => {
                    depth = depth.saturating_sub(1);
                    self.bump();
                }
                _ => {
                    self.bump();
                }
            }
        }
    }

    fn parse_selectors_until(&mut self, stop_tokens: &[TokenType<'_>]) -> Vec<SelectorAst> {
        let mut selectors = Vec::new();
        loop {
            self.skip_ws();
            if self.is_stop_token(stop_tokens) || matches!(self.peek().token_type, TokenType::Eof) {
                break;
            }
            let sel_line = self.peek().line;
            let sel_start = self.peek().start;
            let mut sel_end = sel_start;
            let mut depth = 0usize;
            while !matches!(self.peek().token_type, TokenType::Eof) {
                if depth == 0 && (matches!(self.peek().token_type, TokenType::Comma) || self.is_stop_token(stop_tokens)) {
                    break;
                }
                match self.peek().token_type {
                    TokenType::LParen | TokenType::LBracket | TokenType::Function(_) => depth += 1,
                    TokenType::RParen | TokenType::RBracket => depth = depth.saturating_sub(1),
                    _ => {}
                }
                sel_end = self.bump().end;
            }
            let raw = self.src.get(sel_start..sel_end).unwrap_or("").trim();
            if !raw.is_empty() {
                if let Some(ast) = parse_single_selector(raw, sel_line) {
                    selectors.push(ast);
                } else {
                    self.push_diag(sel_line, "warning", format!("failed to parse selector '{raw}'"));
                }
            }
            if matches!(self.peek().token_type, TokenType::Comma) {
                self.bump();
            } else {
                break;
            }
        }
        selectors
    }

    fn is_stop_token(&self, stops: &[TokenType<'_>]) -> bool {
        let cur = &self.peek().token_type;
        stops.iter().any(|s| std::mem::discriminant(s) == std::mem::discriminant(cur))
    }
}

fn parse_layer_name(name: &str) -> Option<LayerOrder> {
    match name.trim().to_ascii_lowercase().as_str() {
        "theme" => Some(LayerOrder::Theme),
        "plugin" => Some(LayerOrder::Plugin),
        "user" => Some(LayerOrder::User),
        _ => None,
    }
}

fn strip_important(value: &str) -> (&str, bool) {
    let trimmed = value.trim();
    if let Some(idx) = trimmed.rfind('!') {
        let suffix = trimmed[idx + 1..].trim();
        if suffix.eq_ignore_ascii_case("important") {
            return (trimmed[..idx].trim(), true);
        }
    }
    (trimmed, false)
}

pub fn parse_single_selector(raw: &str, line: usize) -> Option<SelectorAst> {
    let tokens = tokenize(raw);
    let mut cursor = SelCursor {
        src: raw,
        tokens: &tokens,
        pos: 0,
    };
    let (head, chain) = cursor.parse_complex_selector(false)?;
    Some(SelectorAst {
        raw: raw.trim().to_owned(),
        line,
        head,
        chain,
    })
}

struct SelCursor<'a> {
    src: &'a str,
    tokens: &'a [Token<'a>],
    pos: usize,
}

impl<'a> SelCursor<'a> {
    #[inline]
    fn peek(&self) -> &'a Token<'a> {
        self.tokens
            .get(self.pos)
            .unwrap_or_else(|| self.tokens.last().expect("eof token present"))
    }

    #[inline]
    fn bump(&mut self) -> &'a Token<'a> {
        let tok = self.peek();
        if !matches!(tok.token_type, TokenType::Eof) {
            self.pos += 1;
        }
        tok
    }

    fn skip_ws(&mut self) -> bool {
        let mut saw = false;
        while matches!(self.peek().token_type, TokenType::Whitespace) {
            saw = true;
            self.pos += 1;
        }
        saw
    }

    fn parse_complex_selector(&mut self, allow_leading_combinator: bool) -> Option<(CompoundAst, Vec<(Combinator, CompoundAst)>)> {
        let mut compounds: Vec<CompoundAst> = Vec::new();
        let mut combinators: Vec<Combinator> = Vec::new();

        self.skip_ws();
        if allow_leading_combinator {
            match self.peek().token_type {
                TokenType::Gt => {
                    self.bump();
                    self.skip_ws();
                    compounds.push(CompoundAst {
                        predicates: vec![PredicateAst::Any],
                    });
                    combinators.push(Combinator::Child);
                }
                TokenType::Plus => {
                    self.bump();
                    self.skip_ws();
                    compounds.push(CompoundAst {
                        predicates: vec![PredicateAst::Any],
                    });
                    combinators.push(Combinator::Adjacent);
                }
                _ => {}
            }
        }

        let first = self.parse_compound()?;
        compounds.push(first);

        loop {
            let saw_ws = self.skip_ws();
            match self.peek().token_type {
                TokenType::Eof | TokenType::Comma | TokenType::RParen => break,
                TokenType::Gt => {
                    self.bump();
                    self.skip_ws();
                    let next = self.parse_compound()?;
                    combinators.push(Combinator::Child);
                    compounds.push(next);
                }
                TokenType::Plus => {
                    self.bump();
                    self.skip_ws();
                    let next = self.parse_compound()?;
                    combinators.push(Combinator::Adjacent);
                    compounds.push(next);
                }
                TokenType::Tilde => {
                    self.bump();
                    self.skip_ws();
                    let mut next = self.parse_compound()?;
                    next.predicates.push(PredicateAst::RawUnsupported("~".to_owned()));
                    combinators.push(Combinator::Adjacent);
                    compounds.push(next);
                }
                _ if saw_ws => {
                    let next = self.parse_compound()?;
                    combinators.push(Combinator::Descendant);
                    compounds.push(next);
                }
                _ => break,
            }
        }

        let head = compounds.pop()?;
        let mut chain = Vec::with_capacity(combinators.len());
        while let (Some(comb), Some(comp)) = (combinators.pop(), compounds.pop()) {
            chain.push((comb, comp));
        }
        Some((head, chain))
    }

    fn parse_compound(&mut self) -> Option<CompoundAst> {
        let mut predicates = Vec::new();
        loop {
            match self.peek().token_type.clone() {
                TokenType::Star => {
                    self.bump();
                    predicates.push(PredicateAst::Any);
                }
                TokenType::Hash(id) => {
                    self.bump();
                    if !id.is_empty() {
                        predicates.push(PredicateAst::IdExact(id.to_owned()));
                    }
                }
                TokenType::Dot => {
                    self.bump();
                    if let TokenType::Ident(cls) = self.peek().token_type {
                        self.bump();
                        predicates.push(PredicateAst::Class(cls.to_owned()));
                    } else {
                        return None;
                    }
                }
                TokenType::LBracket => {
                    self.bump();
                    let pred = self.parse_attr_predicate()?;
                    predicates.push(pred);
                }
                TokenType::Function(name) => {
                    self.bump();
                    let lower = name.to_ascii_lowercase();
                    let arg = self.read_balanced_paren_text();
                    match lower.as_str() {
                        "view" => {
                            let tag = unquote(arg.trim());
                            predicates.push(PredicateAst::ViewTag(tag));
                        }
                        "leyline" => {
                            let tag = unquote(arg.trim());
                            predicates.push(PredicateAst::LeylineTag(tag));
                        }
                        _ => {
                            predicates.push(PredicateAst::RawUnsupported(format!("{name}({arg})")));
                        }
                    }
                }
                TokenType::Colon => {
                    self.bump();
                    let is_double = matches!(self.peek().token_type, TokenType::Colon);
                    if is_double {
                        self.bump();
                        if let TokenType::Ident(name) = self.peek().token_type {
                            self.bump();
                            predicates.push(PredicateAst::RawUnsupported(format!("::{name}")));
                        } else if let TokenType::Function(name) = self.peek().token_type {
                            self.bump();
                            let arg = self.read_balanced_paren_text();
                            predicates.push(PredicateAst::RawUnsupported(format!("::{name}({arg})")));
                        }
                        continue;
                    }
                    match self.peek().token_type {
                        TokenType::Ident(name) => {
                            self.bump();
                            let lower = name.to_ascii_lowercase();
                            match lower.as_str() {
                                "root" => predicates.push(PredicateAst::Any),
                                "hover" => predicates.push(PredicateAst::PseudoHover),
                                "active" => predicates.push(PredicateAst::PseudoActive),
                                "focus" | "focus-visible" | "focus-within" => predicates.push(PredicateAst::PseudoFocus),
                                "checked" => predicates.push(PredicateAst::PseudoChecked),
                                "disabled" => predicates.push(PredicateAst::PseudoDisabled),
                                "first-child" => predicates.push(PredicateAst::PseudoFirstChild),
                                "last-child" => predicates.push(PredicateAst::PseudoLastChild),
                                _ => predicates.push(PredicateAst::RawUnsupported(format!(":{name}"))),
                            }
                        }
                        TokenType::Function(name) => {
                            self.bump();
                            let lower = name.to_ascii_lowercase();
                            let arg = self.read_balanced_paren_text();
                            match lower.as_str() {
                                "nth-child" => {
                                    if let Some((a, b)) = parse_nth_child(&arg) {
                                        predicates.push(PredicateAst::NthChild { a, b });
                                    } else {
                                        predicates.push(PredicateAst::RawUnsupported(format!(":nth-child({arg})")));
                                    }
                                }
                                "not" => {
                                    let parts = split_top_level_commas(&arg);
                                    for part in parts {
                                        let trimmed = part.trim();
                                        if trimmed.is_empty() {
                                            continue;
                                        }
                                        if let Some(sub) = parse_single_selector(trimmed, 1) {
                                            if sub.chain.is_empty() && sub.head.predicates.len() == 1 {
                                                predicates.push(PredicateAst::Not(Box::new(sub.head.predicates[0].clone())));
                                            } else if !sub.head.predicates.is_empty() {
                                                for p in sub.head.predicates {
                                                    predicates.push(PredicateAst::Not(Box::new(p)));
                                                }
                                            }
                                        } else {
                                            predicates.push(PredicateAst::RawUnsupported(format!(":not({trimmed})")));
                                        }
                                    }
                                }
                                "has" => {
                                    if let Some(sub) = parse_relative_selector(&arg, 1) {
                                        predicates.push(PredicateAst::Has(Box::new(sub)));
                                    } else {
                                        predicates.push(PredicateAst::RawUnsupported(format!(":has({arg})")));
                                    }
                                }
                                "is" | "where" => {
                                    if let Some(first_part) = split_top_level_commas(&arg).first() {
                                        if let Some(sub) = parse_single_selector(first_part.trim(), 1) {
                                            predicates.extend(sub.head.predicates);
                                        }
                                    }
                                }
                                _ => {
                                    predicates.push(PredicateAst::RawUnsupported(format!(":{name}({arg})")));
                                }
                            }
                        }
                        _ => break,
                    }
                }
                TokenType::Ident(tag) => {
                    self.bump();
                    predicates.push(PredicateAst::RawUnsupported(tag.to_owned()));
                }
                _ => break,
            }
        }
        if predicates.is_empty() {
            None
        } else {
            Some(CompoundAst { predicates })
        }
    }

    fn parse_attr_predicate(&mut self) -> Option<PredicateAst> {
        self.skip_ws();
        let attr_name = match self.peek().token_type {
            TokenType::Ident(s) => {
                let out = s.to_ascii_lowercase();
                self.bump();
                out
            }
            _ => return None,
        };
        self.skip_ws();

        enum Op {
            Presence,
            Eq,
            Prefix,
            Suffix,
            Contains,
        }

        let op = match self.peek().token_type {
            TokenType::RBracket => {
                self.bump();
                Op::Presence
            }
            TokenType::Equals => {
                self.bump();
                Op::Eq
            }
            TokenType::PrefixMatch => {
                self.bump();
                Op::Prefix
            }
            TokenType::SuffixMatch => {
                self.bump();
                Op::Suffix
            }
            TokenType::ContainsMatch => {
                self.bump();
                Op::Contains
            }
            _ => {
                while !matches!(self.peek().token_type, TokenType::RBracket | TokenType::Eof) {
                    self.bump();
                }
                if matches!(self.peek().token_type, TokenType::RBracket) {
                    self.bump();
                }
                return Some(PredicateAst::RawUnsupported(format!("[{attr_name}]")));
            }
        };

        let value = if matches!(op, Op::Presence) {
            None
        } else {
            self.skip_ws();
            let val = match self.peek().token_type.clone() {
                TokenType::String(s) => {
                    self.bump();
                    s
                }
                TokenType::Ident(s) => {
                    self.bump();
                    s.to_owned()
                }
                TokenType::Number { .. } => {
                    let tok = self.bump();
                    self.src[tok.start..tok.end].to_owned()
                }
                _ => {
                    let start = self.peek().start;
                    let mut end = start;
                    while !matches!(self.peek().token_type, TokenType::RBracket | TokenType::Eof) {
                        end = self.bump().end;
                    }
                    self.src.get(start..end).unwrap_or("").trim().to_owned()
                }
            };
            self.skip_ws();
            if matches!(self.peek().token_type, TokenType::Ident(_)) {
                self.bump();
                self.skip_ws();
            }
            while !matches!(self.peek().token_type, TokenType::RBracket | TokenType::Eof) {
                self.bump();
            }
            if matches!(self.peek().token_type, TokenType::RBracket) {
                self.bump();
            }
            Some(val)
        };

        if let Some(key) = attr_name.strip_prefix("data-") {
            return Some(PredicateAst::DataAttr {
                key: key.to_owned(),
                value,
            });
        }

        let pred = match (attr_name.as_str(), op, value) {
            ("id", Op::Eq, Some(v)) => PredicateAst::IdExact(v),
            ("id", Op::Prefix, Some(v)) => PredicateAst::IdPrefix(v),
            ("id", Op::Suffix, Some(v)) => PredicateAst::IdSuffix(v),
            ("id", Op::Contains, Some(v)) => PredicateAst::IdContains(v),
            ("role", Op::Eq, Some(v)) => PredicateAst::Role(v),
            ("label", Op::Eq, Some(v)) | ("aria-label", Op::Eq, Some(v)) => PredicateAst::Label(v),
            ("class", Op::Contains, Some(v)) => PredicateAst::RawUnsupported(format!("[class*=\"{v}\"]")),
            ("class", Op::Prefix, Some(v)) => PredicateAst::RawUnsupported(format!("[class^=\"{v}\"]")),
            ("class", Op::Suffix, Some(v)) => PredicateAst::RawUnsupported(format!("[class$=\"{v}\"]")),
            ("class", Op::Eq, Some(v)) => PredicateAst::Class(v),
            ("disabled", Op::Presence, _) => PredicateAst::PseudoDisabled,
            ("checked", Op::Presence, _) => PredicateAst::PseudoChecked,
            (_, Op::Presence, _) => PredicateAst::RawUnsupported(format!("[{attr_name}]")),
            (_, _, Some(v)) => PredicateAst::RawUnsupported(format!("[{attr_name}=\"{v}\"]")),
            (_, _, None) => PredicateAst::RawUnsupported(format!("[{attr_name}]")),
        };
        Some(pred)
    }

    fn read_balanced_paren_text(&mut self) -> String {
        let start = self.peek().start;
        let mut end = start;
        let mut depth = 1usize;
        while !matches!(self.peek().token_type, TokenType::Eof) {
            match self.peek().token_type {
                TokenType::LParen | TokenType::Function(_) => {
                    depth += 1;
                    end = self.bump().end;
                }
                TokenType::RParen => {
                    depth -= 1;
                    if depth == 0 {
                        self.bump();
                        break;
                    }
                    end = self.bump().end;
                }
                _ => {
                    end = self.bump().end;
                }
            }
        }
        self.src.get(start..end).unwrap_or("").trim().to_owned()
    }
}

fn parse_relative_selector(raw: &str, line: usize) -> Option<SelectorAst> {
    let tokens = tokenize(raw);
    let mut cursor = SelCursor {
        src: raw,
        tokens: &tokens,
        pos: 0,
    };
    let (head, chain) = cursor.parse_complex_selector(true)?;
    Some(SelectorAst {
        raw: raw.trim().to_owned(),
        line,
        head,
        chain,
    })
}

fn split_top_level_commas(input: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut in_quote: Option<u8> = None;
    let mut start = 0usize;
    for (i, b) in input.bytes().enumerate() {
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => in_quote = Some(b),
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                out.push(&input[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&input[start..]);
    out
}

pub fn unquote(s: &str) -> String {
    let trimmed = s.trim();
    if trimmed.len() >= 2 {
        let bytes = trimmed.as_bytes();
        if (bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"')
            || (bytes[0] == b'\'' && bytes[bytes.len() - 1] == b'\'')
        {
            return trimmed[1..trimmed.len() - 1].to_owned();
        }
    }
    trimmed.to_owned()
}
