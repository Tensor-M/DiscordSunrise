use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sunrise_abi::css::{CompiledStylesheet, LayerOrder, ThemeImportDiagnostic, ThemeMetadata};

use crate::compiler::{CompileOptions, compile_ast, is_var_scope_rule};
use crate::error::CssError;
use crate::parser::{
    AstItem, ParseOptions, PredicateAst, SelectorAst, parse_single_selector,
    parse_stylesheet_with_options,
};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AliasMap {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub tokens: BTreeMap<String, String>,
    #[serde(default)]
    pub selectors: BTreeMap<String, String>,
}

impl AliasMap {
    pub fn from_json(json: &str) -> Result<Self, CssError> {
        serde_json::from_str(json).map_err(|e| CssError::InvalidAliasMap(e.to_string()))
    }
}

pub fn extract_theme_metadata(css: &str) -> ThemeMetadata {
    let mut meta = ThemeMetadata::default();
    let bytes = css.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i + 2 >= bytes.len() || bytes[i] != b'/' || bytes[i + 1] != b'*' {
        return meta;
    }
    let start = i + 2;
    let mut end = bytes.len();
    let mut j = start;
    while j + 1 < bytes.len() {
        if bytes[j] == b'*' && bytes[j + 1] == b'/' {
            end = j;
            break;
        }
        j += 1;
    }
    let block = &css[start..end];
    for raw_line in block.lines() {
        let line = raw_line.trim().trim_start_matches('*').trim();
        if let Some(rest) = line.strip_prefix('@') {
            let mut parts = rest.splitn(2, char::is_whitespace);
            let key = parts.next().unwrap_or("").trim().to_ascii_lowercase();
            let value = parts.next().unwrap_or("").trim();
            if value.is_empty() {
                continue;
            }
            match key.as_str() {
                "name" => meta.name = Some(value.to_owned()),
                "author" => meta.author = Some(value.to_owned()),
                "version" => meta.version = Some(value.to_owned()),
                "description" => meta.description = Some(value.to_owned()),
                "source" | "website" | "invite" => {
                    if meta.source.is_none() {
                        meta.source = Some(value.to_owned());
                    }
                }
                _ => {}
            }
        }
    }
    meta
}

pub fn map_legacy_token(name: &str) -> Option<&'static str> {
    match name {
        "--background-primary" | "--bg-base-primary" | "--bg-surface-base" => Some("bg.primary"),
        "--background-secondary" | "--bg-base-secondary" | "--bg-surface-raised" => {
            Some("bg.secondary")
        }
        "--background-secondary-alt" => Some("bg.secondary_alt"),
        "--background-tertiary" | "--bg-base-tertiary" => Some("bg.tertiary"),
        "--background-floating" | "--bg-surface-overlay" => Some("bg.floating"),
        "--background-accent" | "--bg-overlay-1" => Some("bg.accent"),
        "--background-modifier-hover" | "--bg-overlay-hover" => Some("bg.modifier_hover"),
        "--background-modifier-active" | "--bg-overlay-active" => Some("bg.modifier_active"),
        "--background-modifier-selected" | "--bg-overlay-selected" => Some("bg.modifier_selected"),
        "--background-modifier-accent" => Some("bg.modifier_accent"),
        "--input-background" => Some("bg.input"),
        "--channeltextarea-background" => Some("bg.channel_textarea"),
        "--modal-background" => Some("bg.modal"),
        "--bg-backdrop" | "--backdrop-background" => Some("bg.backdrop"),
        "--text-normal" => Some("text.primary"),
        "--text-muted" => Some("text.muted"),
        "--text-link" => Some("text.link"),
        "--header-primary" => Some("text.header_primary"),
        "--header-secondary" => Some("text.header_secondary"),
        "--channels-default" => Some("text.channels_default"),
        "--text-positive" => Some("text.positive"),
        "--text-warning" => Some("text.warning"),
        "--text-danger" => Some("text.danger"),
        "--brand-experiment" | "--brand-500" | "--brand-experiment-500" => Some("brand.primary"),
        "--brand-560" | "--brand-experiment-560" => Some("brand.hover"),
        "--brand-600" | "--brand-experiment-600" => Some("brand.active"),
        "--interactive-normal" => Some("interactive.normal"),
        "--interactive-hover" => Some("interactive.hover"),
        "--interactive-active" => Some("interactive.active"),
        "--interactive-muted" => Some("interactive.muted"),
        "--status-positive" | "--green-360" => Some("status.positive"),
        "--status-warning" | "--yellow-300" => Some("status.warning"),
        "--status-danger" | "--red-400" => Some("status.danger"),
        "--scrollbar-auto-thumb" | "--scrollbar-thin-thumb" => Some("scrollbar.thumb"),
        "--scrollbar-auto-track" | "--scrollbar-thin-track" => Some("scrollbar.track"),
        "--font-primary" => Some("font.primary"),
        "--font-display" | "--font-headline" => Some("font.display"),
        "--font-code" => Some("font.code"),
        _ => None,
    }
}

pub fn import_legacy_theme(
    css: &str,
    id: &str,
    alias_map: Option<&AliasMap>,
    base_dir: Option<&Path>,
) -> CompiledStylesheet {
    let metadata = extract_theme_metadata(css);
    let mut ast = parse_stylesheet_with_options(css, ParseOptions::default());
    let mut diagnostics = Vec::new();
    let mut kept_items = Vec::with_capacity(ast.items.len());

    for item in ast.items.drain(..) {
        match item {
            AstItem::Rule(mut rule) => {
                if is_var_scope_rule(&rule) {
                    kept_items.push(AstItem::Rule(rule));
                    continue;
                }

                let mut translated_selectors = Vec::new();
                for sel in rule.selectors.drain(..) {
                    if let Some(alias) = alias_map {
                        if let Some(mapped) = lookup_selector_alias(alias, &sel.raw) {
                            if let Some(parsed) = parse_single_selector(mapped, sel.line) {
                                diagnostics.push(ThemeImportDiagnostic {
                                    line: sel.line,
                                    severity: "info".to_owned(),
                                    message: format!(
                                        "alias '{}' translated legacy selector '{}' -> '{}'",
                                        alias.name, sel.raw, mapped
                                    ),
                                });
                                translated_selectors.push(parsed);
                                continue;
                            }
                        }
                    }

                    if is_legacy_chromium_selector(&sel) {
                        diagnostics.push(ThemeImportDiagnostic {
                            line: sel.line,
                            severity: "warning".to_owned(),
                            message: format!(
                                "unsupported legacy Chromium selector '{}' skipped",
                                sel.raw
                            ),
                        });
                    } else {
                        translated_selectors.push(sel);
                    }
                }

                if !translated_selectors.is_empty() {
                    rule.selectors = translated_selectors;
                    kept_items.push(AstItem::Rule(rule));
                }
            }
            other => kept_items.push(other),
        }
    }

    ast.items = kept_items;
    let mut sheet = compile_ast(
        &ast,
        &CompileOptions {
            id,
            default_layer: LayerOrder::Theme,
            base_dir,
            initial_vars: None,
            parse_options: ParseOptions::default(),
            load_fonts: true,
            metadata: Some(metadata),
        },
    );

    add_semantic_tokens(&mut sheet.tokens, alias_map);
    if let Some(light) = &mut sheet.light_tokens {
        add_semantic_tokens(light, alias_map);
    }
    sheet.diagnostics.extend(diagnostics);
    sheet
}

fn add_semantic_tokens(tokens: &mut BTreeMap<String, String>, alias_map: Option<&AliasMap>) {
    let mut semantic = BTreeMap::new();
    for (name, value) in tokens.iter().filter(|(name, _)| name.starts_with("--")) {
        if let Some(mapped) = alias_map.and_then(|alias| alias.tokens.get(name)) {
            semantic.insert(mapped.clone(), value.clone());
        }
        if let Some(key) = map_legacy_token(name) {
            semantic.insert(key.to_owned(), value.clone());
        } else if let Some(key) = map_legacy_prefix(name) {
            semantic.entry(key).or_insert_with(|| value.clone());
        }
    }
    tokens.extend(semantic);
}

pub fn discord_colors_for(name: &str) -> &'static [&'static str] {
    match name {
        "bg-primary" | "background-primary" | "bg-base-primary" | "primary-600" => {
            &["background-base-lower"]
        }
        "bg-secondary" | "background-secondary" | "bg-base-secondary" | "primary-630" => {
            &["background-base-low"]
        }
        "bg-secondary-alt" => &["background-secondary-alt"],
        "bg-tertiary" | "background-tertiary" | "bg-base-tertiary" | "primary-700" => {
            &["background-base-lowest"]
        }
        "bg-floating" | "background-floating" | "bg-surface-overlay" | "primary-800" => {
            &["background-surface-high"]
        }
        "bg-accent" => &["background-accent"],
        "bg-modifier-hover" | "background-modifier-hover" => {
            &["interactive-background-hover", "message-background-hover"]
        }
        "bg-modifier-active" | "background-modifier-active" => &["interactive-background-active"],
        "bg-modifier-selected" | "background-modifier-selected" => {
            &["interactive-background-selected"]
        }
        "bg-modifier-accent" | "background-modifier-accent" => &["border-subtle"],
        "bg-input" | "input-background" => &["input-background-default"],
        "bg-channel-textarea" => &["channeltextarea-background"],
        "bg-modal" => &["modal-background", "modal-footer-background"],
        "bg-backdrop" | "backdrop-background" => &["background-scrim"],
        "text-primary" | "text-normal" => &["text-default"],
        "text-header-primary" | "header-primary" => &["text-strong"],
        "text-header-secondary" | "header-secondary" => &["text-subtle"],
        "text-channels-default" => &["channels-default", "channel-icon"],
        "text-positive" => &["text-feedback-positive"],
        "text-warning" => &["text-feedback-warning"],
        "text-danger" => &["text-feedback-critical"],
        "brand-primary" | "brand-experiment" | "brand-500" | "brand-experiment-500" => {
            &["control-primary-background-default", "background-brand"]
        }
        "brand-hover" | "brand-560" | "brand-experiment-560" => {
            &["control-primary-background-hover"]
        }
        "brand-active" | "brand-600" | "brand-experiment-600" => {
            &["control-primary-background-active"]
        }
        "interactive-normal" => &["interactive-text-default", "interactive-icon-default"],
        "interactive-hover" => &["interactive-text-hover", "interactive-icon-hover"],
        "interactive-active" => &["interactive-text-active", "interactive-icon-active"],
        "green-360" => &["status-positive"],
        "yellow-300" => &["status-warning"],
        "red-400" => &["status-danger"],
        "scrollbar-thumb" => &["scrollbar-auto-thumb", "scrollbar-thin-thumb"],
        "scrollbar-track" => &["scrollbar-auto-track", "scrollbar-thin-track"],
        _ => &[],
    }
}

fn map_legacy_prefix(name: &str) -> Option<String> {
    if let Some(rest) = name.strip_prefix("--background-") {
        return Some(format!("bg.{}", rest.replace('-', "_")));
    }
    if let Some(rest) = name.strip_prefix("--text-") {
        return Some(format!("text.{}", rest.replace('-', "_")));
    }
    if let Some(rest) = name.strip_prefix("--brand-") {
        return Some(format!("brand.{}", rest.replace('-', "_")));
    }
    if let Some(rest) = name.strip_prefix("--interactive-") {
        return Some(format!("interactive.{}", rest.replace('-', "_")));
    }
    if let Some(rest) = name.strip_prefix("--channeltextarea-") {
        return Some(format!("bg.channel_textarea_{}", rest.replace('-', "_")));
    }
    if let Some(rest) = name.strip_prefix("--font-") {
        return Some(format!("font.{}", rest.replace('-', "_")));
    }
    None
}

fn lookup_selector_alias<'a>(alias: &'a AliasMap, raw: &str) -> Option<&'a str> {
    let normalized = normalize_ws(raw);
    if let Some(v) = alias.selectors.get(raw.trim()) {
        return Some(v.as_str());
    }
    alias
        .selectors
        .iter()
        .find(|(k, _)| normalize_ws(k) == normalized)
        .map(|(_, v)| v.as_str())
}

fn normalize_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_legacy_chromium_selector(sel: &SelectorAst) -> bool {
    if compound_looks_legacy(&sel.head) {
        return true;
    }
    sel.chain.iter().any(|(_, c)| compound_looks_legacy(c))
}

fn compound_looks_legacy(comp: &crate::parser::CompoundAst) -> bool {
    for pred in &comp.predicates {
        if pred_looks_legacy(pred) {
            return true;
        }
    }
    false
}

fn pred_looks_legacy(pred: &PredicateAst) -> bool {
    match pred {
        PredicateAst::RawUnsupported(_) => true,
        PredicateAst::Class(name) => {
            if name.starts_with("sunrise-") {
                return false;
            }
            if name.starts_with("da-") || name == "theme-dark" || name == "theme-light" {
                return true;
            }
            if name.contains("__") || has_hashed_suffix(name) {
                return true;
            }
            let lower = name.to_ascii_lowercase();
            matches!(
                lower.as_str(),
                "appmount"
                    | "app"
                    | "chat"
                    | "chatcontent"
                    | "sidebar"
                    | "members"
                    | "memberswrap"
                    | "guilds"
                    | "panels"
                    | "container"
                    | "title"
                    | "scroller"
                    | "markup"
                    | "message"
                    | "messagecontent"
                    | "header"
                    | "timestamp"
                    | "avatar"
                    | "username"
                    | "channeltextarea"
                    | "scrollablecontainer"
            )
        }
        PredicateAst::Not(inner) => pred_looks_legacy(inner),
        PredicateAst::Has(inner) => is_legacy_chromium_selector(inner),
        _ => false,
    }
}

fn has_hashed_suffix(name: &str) -> bool {
    let Some((_, suffix)) = name.rsplit_once('_') else {
        return false;
    };
    suffix.len() >= 5
        && suffix.len() <= 10
        && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
        && suffix.bytes().any(|b| b.is_ascii_digit())
}
