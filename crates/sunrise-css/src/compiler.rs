use std::borrow::Cow;
#[cfg(test)]
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU64, Ordering};

use rustc_hash::{FxHashMap, FxHashSet};

use sunrise_abi::css::{
    AlignValue, CompiledRule, CompiledSelector, CompiledStylesheet, DisplayValue, EffectPatch,
    FontFaceSpec, JustifyValue, KeyframeDef, KeyframeStop, LayerOrder, LengthValue, OverflowValue,
    PositionValue, SelectorCompound, SelectorPredicate, ShadowSpec, SymbolInterner, TaffyPatch,
    ThemeImportDiagnostic, ThemeMetadata, TransitionSpec, VisualStylePatch, WallpaperSpec,
};
use sunrise_abi::ui::{ColorValue, Edges, FlexDir};

use crate::error::CssError;
use crate::fonts::load_font_src;
use crate::parser::{
    AstItem, CompoundAst, DeclarationAst, FontFaceAst, KeyframesAst, ParseOptions, PredicateAst,
    RuleAst, SelectorAst, StylesheetAst, WallpaperAst, parse_stylesheet_with_options, unquote,
};

pub const ID_CONTAINS_ATTR_KEY: &str = "__id_contains__";
pub const INFINITE_ITERATIONS: f32 = f32::MAX;

impl Default for CompileOptions<'_> {
    fn default() -> Self {
        Self {
            id: "stylesheet",
            default_layer: LayerOrder::User,
            base_dir: None,
            initial_vars: None,
            parse_options: ParseOptions::default(),
            load_fonts: true,
            metadata: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CompileOptions<'a> {
    pub id: &'a str,
    pub default_layer: LayerOrder,
    pub base_dir: Option<&'a Path>,
    pub initial_vars: Option<&'a BTreeMap<String, String>>,
    pub parse_options: ParseOptions,
    pub load_fonts: bool,
    pub metadata: Option<ThemeMetadata>,
}

pub fn compile_stylesheet(input: &str) -> CompiledStylesheet {
    compile_stylesheet_with_options(
        input,
        &CompileOptions {
            id: "stylesheet",
            default_layer: LayerOrder::User,
            base_dir: None,
            initial_vars: None,
            parse_options: ParseOptions::default(),
            load_fonts: true,
            metadata: None,
        },
    )
}

static COMPILE_STYLESHEET_CALL_COUNT: AtomicU64 = AtomicU64::new(0);

pub fn compile_stylesheet_call_count() -> u64 {
    COMPILE_STYLESHEET_CALL_COUNT.load(Ordering::Relaxed)
}

pub fn compile_stylesheet_with_options(
    input: &str,
    options: &CompileOptions<'_>,
) -> CompiledStylesheet {
    COMPILE_STYLESHEET_CALL_COUNT.fetch_add(1, Ordering::Relaxed);
    let ast = parse_stylesheet_with_options(input, options.parse_options);
    compile_ast(&ast, options)
}

#[cfg(test)]
thread_local! {
    static VAR_RESOLUTION_HOPS: Cell<usize> = const { Cell::new(0) };
}

#[cfg(test)]
#[inline]
fn record_var_resolution_hop() {
    VAR_RESOLUTION_HOPS.with(|hops| hops.set(hops.get() + 1));
}

#[cfg(not(test))]
#[inline]
fn record_var_resolution_hop() {}

const MAX_VAR_CHAIN: usize = 64;
const MIN_EXPANDED_LEN: usize = 1024 * 1024;

enum ResolvedRootEntry<'a> {
    Resolved(Cow<'a, str>),
    Cycle { cycle_var: String, raw: &'a str },
}

struct ResolvedRootVars<'a> {
    entries: FxHashMap<&'a str, ResolvedRootEntry<'a>>,
}

impl<'a> ResolvedRootVars<'a> {
    fn build(
        vars: &'a BTreeMap<String, String>,
        diagnostics: &mut Vec<ThemeImportDiagnostic>,
    ) -> (Self, BTreeMap<String, String>) {
        let mut entries: FxHashMap<&'a str, ResolvedRootEntry<'a>> =
            FxHashMap::with_capacity_and_hasher(vars.len(), Default::default());
        let mut visiting: FxHashSet<&'a str> = FxHashSet::default();
        let mut room = vars.values().map(String::len).sum::<usize>() * 16 + MIN_EXPANDED_LEN;
        let mut tokens = BTreeMap::new();

        for (key, raw_val) in vars {
            resolve_root_entry(key.as_str(), vars, &mut entries, &mut visiting, &mut room);
            let token_key = key.strip_prefix("--sunrise-").unwrap_or(key).to_owned();
            match entries.get(key.as_str()) {
                Some(ResolvedRootEntry::Resolved(val)) => {
                    tokens.insert(token_key, val.as_ref().to_owned());
                }
                Some(ResolvedRootEntry::Cycle { cycle_var, raw }) => {
                    diagnostics.push(ThemeImportDiagnostic {
                        line: 0,
                        severity: "warning".to_owned(),
                        message: format!("custom property cycle on {cycle_var}"),
                    });
                    tokens.insert(token_key, (*raw).to_owned());
                }
                None => {
                    tokens.insert(token_key, raw_val.clone());
                }
            }
        }

        (Self { entries }, tokens)
    }

    fn get(&self, key: &str) -> Option<&ResolvedRootEntry<'a>> {
        self.entries.get(key)
    }

    fn resolve_key(
        &self,
        key: &str,
        diagnostics: &mut Vec<ThemeImportDiagnostic>,
        line: usize,
    ) -> Option<&str> {
        match self.entries.get(key)? {
            ResolvedRootEntry::Resolved(val) => Some(val.as_ref()),
            ResolvedRootEntry::Cycle { cycle_var, raw } => {
                diagnostics.push(ThemeImportDiagnostic {
                    line,
                    severity: "warning".to_owned(),
                    message: format!("custom property cycle on {cycle_var}"),
                });
                Some(*raw)
            }
        }
    }
}

fn resolve_root_entry<'a>(
    key: &'a str,
    vars: &'a BTreeMap<String, String>,
    entries: &mut FxHashMap<&'a str, ResolvedRootEntry<'a>>,
    visiting: &mut FxHashSet<&'a str>,
    room: &mut usize,
) {
    if entries.contains_key(key) {
        return;
    }
    let Some((stored_key, raw_val)) = vars.get_key_value(key) else {
        return;
    };
    let stored_key = stored_key.as_str();
    let raw_str = raw_val.as_str();

    visiting.insert(stored_key);
    let result = resolve_root_expr(raw_str, vars, entries, visiting, room, 0);
    visiting.remove(stored_key);

    let entry = match result {
        Ok(val) => ResolvedRootEntry::Resolved(val),
        Err(CssError::Cycle(cycle_var)) => ResolvedRootEntry::Cycle {
            cycle_var,
            raw: raw_str,
        },
        Err(_) => ResolvedRootEntry::Resolved(Cow::Borrowed(raw_str)),
    };
    entries.insert(stored_key, entry);
}

fn resolve_root_expr<'a>(
    input: &'a str,
    vars: &'a BTreeMap<String, String>,
    entries: &mut FxHashMap<&'a str, ResolvedRootEntry<'a>>,
    visiting: &mut FxHashSet<&'a str>,
    room: &mut usize,
    fallback_depth: usize,
) -> Result<Cow<'a, str>, CssError> {
    if fallback_depth > 16 || visiting.len() > MAX_VAR_CHAIN {
        return Ok(Cow::Borrowed(input));
    }
    let Some(first_idx) = find_ascii_ci(input, "var(") else {
        return Ok(Cow::Borrowed(input));
    };

    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut next_idx = Some(first_idx);

    while let Some(idx) = next_idx {
        out.push_str(&rest[..idx]);
        let after_fn = &rest[idx + 4..];
        let Some(end_offset) = find_matching_paren(after_fn) else {
            out.push_str(&rest[idx..]);
            return Ok(Cow::Owned(out));
        };
        let inner = &after_fn[..end_offset];
        let (var_name, fallback) = split_first_top_level_comma(inner);
        let key = var_name.trim();
        record_var_resolution_hop();

        if visiting.contains(key) {
            return Err(CssError::Cycle(key.to_owned()));
        }
        if let Some((stored_key, _)) = vars.get_key_value(key) {
            let stored_key = stored_key.as_str();
            resolve_root_entry(stored_key, vars, entries, visiting, room);
            match entries.get(stored_key) {
                Some(ResolvedRootEntry::Resolved(val)) => {
                    let Some(left) = room.checked_sub(val.len()) else {
                        return Ok(Cow::Borrowed(input));
                    };
                    *room = left;
                    out.push_str(val.as_ref());
                }
                Some(ResolvedRootEntry::Cycle { cycle_var, .. }) => {
                    return Err(CssError::Cycle(cycle_var.clone()));
                }
                None => {}
            }
        } else if let Some(fb) = fallback {
            let resolved =
                resolve_root_expr(fb.trim(), vars, entries, visiting, room, fallback_depth + 1)?;
            out.push_str(resolved.as_ref());
        } else {
            out.push_str("var(");
            out.push_str(inner);
            out.push(')');
        }
        rest = &after_fn[end_offset + 1..];
        next_idx = find_ascii_ci(rest, "var(");
    }

    out.push_str(rest);
    Ok(Cow::Owned(out))
}

struct VarScope<'a> {
    base: &'a BTreeMap<String, String>,
    resolved_base: Option<&'a ResolvedRootVars<'a>>,
    local: Option<BTreeMap<&'a str, &'a str>>,
}

impl<'a> VarScope<'a> {
    fn get(&self, key: &str) -> Option<&'a str> {
        self.local
            .as_ref()
            .and_then(|local| local.get(key).copied())
            .or_else(|| self.base.get(key).map(String::as_str))
    }
}

pub fn compile_ast(ast: &StylesheetAst, options: &CompileOptions<'_>) -> CompiledStylesheet {
    let mut sheet = CompiledStylesheet {
        id: options.id.to_owned(),
        layer_order: options.default_layer,
        metadata: options.metadata.clone().unwrap_or_default(),
        interner: SymbolInterner::default(),
        tokens: BTreeMap::new(),
        light_tokens: None,
        root_font: None,
        wallpaper: None,
        fonts: Vec::new(),
        keyframes: BTreeMap::new(),
        rules: Vec::new(),
        diagnostics: ast.diagnostics.clone(),
    };

    let mut vars: BTreeMap<String, String> = options
        .initial_vars
        .cloned()
        .unwrap_or_default();

    let mut ordered_rules: Vec<(&RuleAst, LayerOrder, u32)> = Vec::new();
    let mut seq = 0u32;
    for item in &ast.items {
        if let AstItem::Rule(rule) = item {
            let layer = rule.layer.unwrap_or(options.default_layer);
            ordered_rules.push((rule, layer, seq));
            seq += 1;
        }
    }
    ordered_rules.sort_by_key(|&(_, layer, idx)| (layer, idx));

    let mut light_vars = vars.clone();
    let mut has_modes = false;
    let mut root_font = None;
    for &(rule, _layer, _idx) in &ordered_rules {
        if is_var_scope_rule(rule) {
            let mode = color_mode(rule);
            has_modes |= mode.is_some();
            if let Some(font) = rule.declarations.iter().rfind(|decl| decl.name == "font-family") {
                root_font = Some(font);
            }
            for decl in rule.declarations.iter().filter(|decl| decl.name.starts_with("--")) {
                if mode != Some(ColorMode::Light) {
                    vars.insert(decl.name.clone(), decl.value.clone());
                }
                if mode != Some(ColorMode::Dark) {
                    light_vars.insert(decl.name.clone(), decl.value.clone());
                }
            }
        }
    }

    let (resolved_root, tokens) = ResolvedRootVars::build(&vars, &mut sheet.diagnostics);
    sheet.tokens = tokens;
    sheet.root_font = root_font.map(|font| {
        resolve_vars_from_resolved_root(
            &font.value,
            &resolved_root,
            &mut sheet.diagnostics,
            font.line,
        )
        .into_owned()
    });
    if has_modes {
        let (_, light_tokens) = ResolvedRootVars::build(&light_vars, &mut Vec::new());
        sheet.light_tokens = Some(light_tokens);
    }

    apply_wallpaper_from_vars(
        &resolved_root,
        options.base_dir,
        &mut sheet.wallpaper,
        &mut sheet.diagnostics,
    );

    for item in &ast.items {
        match item {
            AstItem::Wallpaper(wp) => {
                if let Some(spec) = compile_wallpaper_block(
                    wp,
                    &resolved_root,
                    options.base_dir,
                    &mut sheet.diagnostics,
                ) {
                    sheet.wallpaper = Some(spec);
                }
            }
            AstItem::FontFace(ff) => {
                if options.load_fonts {
                    if let Some(spec) = compile_font_face(
                        ff,
                        &resolved_root,
                        options.base_dir,
                        &mut sheet.diagnostics,
                    ) {
                        sheet.fonts.push(spec);
                    }
                }
            }
            AstItem::Keyframes(kf) => {
                let def = compile_keyframes(kf, &vars, &resolved_root, &mut sheet.diagnostics);
                sheet.keyframes.insert(def.name.clone(), def);
            }
            AstItem::Rule(_) => {}
        }
    }

    let mut rule_id = 0u32;
    let mut order_index = 0u32;
    for (rule, layer, _seq) in ordered_rules {
        let mut has_var_decl = false;
        let mut has_non_var_decl = false;
        let mut has_bg_url = false;
        for decl in &rule.declarations {
            if decl.name.starts_with("--") {
                has_var_decl = true;
            } else {
                has_non_var_decl = true;
                if (decl.name == "background" || decl.name == "background-image")
                    && find_ascii_ci(&decl.value, "url(").is_some()
                {
                    has_bg_url = true;
                }
            }
        }

        if !has_non_var_decl {
            continue;
        }

        let local = if has_var_decl {
            let mut map = BTreeMap::new();
            for decl in &rule.declarations {
                if decl.name.starts_with("--") {
                    map.insert(decl.name.as_str(), decl.value.as_str());
                }
            }
            Some(map)
        } else {
            None
        };
        let scope = VarScope {
            base: &vars,
            resolved_base: Some(&resolved_root),
            local,
        };

        if is_var_scope_rule(rule) && has_bg_url {
            for decl in &rule.declarations {
                if decl.name == "background" || decl.name == "background-image" {
                    let resolved =
                        resolve_vars_in_scope(&decl.value, &scope, &mut sheet.diagnostics, decl.line);
                    if let Some(url) = extract_url_arg(&resolved) {
                        match resolve_wallpaper_path(&url, options.base_dir) {
                            Ok(validated_path) => {
                                let animated = is_animated_url(&validated_path);
                                let existing = sheet.wallpaper.take().unwrap_or(WallpaperSpec {
                                    url_or_path: String::new(),
                                    opacity: 1.0,
                                    blur_px: 0.0,
                                    animated: false,
                                });
                                sheet.wallpaper = Some(WallpaperSpec {
                                    url_or_path: validated_path,
                                    opacity: existing.opacity,
                                    blur_px: existing.blur_px,
                                    animated: existing.animated || animated,
                                });
                            }
                            Err(err) => {
                                sheet.diagnostics.push(ThemeImportDiagnostic {
                                    line: decl.line,
                                    severity: "warning".to_owned(),
                                    message: format!("wallpaper path rejected: {err}"),
                                });
                            }
                        }
                    }
                }
            }
        }

        let (taffy, visual, effect) =
            compile_declarations_in_scope(&rule.declarations, &scope, &mut sheet.diagnostics);

        if taffy.is_empty() && visual.is_empty() && effect.is_empty() {
            continue;
        }

        for sel_ast in &rule.selectors {
            if is_root_selector(sel_ast) && !has_non_var_decl {
                continue;
            }
            let Some(compiled_sel) =
                compile_selector(sel_ast, &mut sheet.interner, &mut sheet.diagnostics)
            else {
                continue;
            };
            sheet.rules.push(CompiledRule {
                id: rule_id,
                layer,
                order_index,
                selector: compiled_sel,
                taffy: taffy.clone(),
                visual: visual.clone(),
                effect: effect.clone(),
            });
            rule_id += 1;
            order_index += 1;
        }
    }

    sheet
}

fn merge_tokens<'a>(
    sheets: impl Iterator<Item = &'a BTreeMap<String, String>>,
) -> BTreeMap<String, String> {
    let mut merged: HashMap<String, (&str, &str)> = HashMap::new();
    for (key, val) in sheets.flatten() {
        merged.insert(canonical_token_alias_key(key), (key, val));
    }
    merged.into_values().map(|(key, val)| (key.to_owned(), val.to_owned())).collect()
}

pub fn merge_stylesheets(sheets: &[CompiledStylesheet], merged_id: &str) -> CompiledStylesheet {
    let mut out = CompiledStylesheet {
        id: merged_id.to_owned(),
        layer_order: LayerOrder::User,
        metadata: ThemeMetadata::default(),
        interner: SymbolInterner::default(),
        tokens: BTreeMap::new(),
        light_tokens: None,
        root_font: None,
        wallpaper: None,
        fonts: Vec::new(),
        keyframes: BTreeMap::new(),
        rules: Vec::new(),
        diagnostics: Vec::new(),
    };

    let mut indices: Vec<usize> = (0..sheets.len()).collect();
    indices.sort_by_key(|&i| (sheets[i].layer_order, i));

    let mut next_rule_id = 0u32;
    let mut next_order = 0u32;
    out.tokens = merge_tokens(indices.iter().map(|&i| &sheets[i].tokens));
    if sheets.iter().any(|sheet| sheet.light_tokens.is_some()) {
        let light = |&i: &usize| sheets[i].light_tokens.as_ref().unwrap_or(&sheets[i].tokens);
        out.light_tokens = Some(merge_tokens(indices.iter().map(light)));
    }

    for idx in indices {
        let src = &sheets[idx];
        if src.metadata.name.is_some() {
            out.metadata = src.metadata.clone();
        }
        if src.root_font.is_some() {
            out.root_font = src.root_font.clone();
        }
        if let Some(wp) = &src.wallpaper {
            out.wallpaper = Some(wp.clone());
        }
        for font in &src.fonts {
            out.fonts.push(font.clone());
        }
        for (k, v) in &src.keyframes {
            out.keyframes.insert(k.clone(), v.clone());
        }
        for diag in &src.diagnostics {
            out.diagnostics.push(diag.clone());
        }

        let mut rules_sorted: Vec<&CompiledRule> = src.rules.iter().collect();
        rules_sorted.sort_by_key(|r| (r.layer, r.order_index));

        for rule in rules_sorted {
            let selector = remap_selector(&rule.selector, &src.interner, &mut out.interner);
            out.rules.push(CompiledRule {
                id: next_rule_id,
                layer: rule.layer,
                order_index: next_order,
                selector,
                taffy: rule.taffy.clone(),
                visual: rule.visual.clone(),
                effect: rule.effect.clone(),
            });
            next_rule_id += 1;
            next_order += 1;
        }
    }

    out.rules
        .sort_by_key(|r| (r.layer, r.selector.specificity, r.order_index));
    out
}

fn canonical_token_alias_key(raw: &str) -> String {
    let norm = raw
        .trim_start_matches("--")
        .replace(['-', '.'], "_")
        .to_ascii_lowercase();
    match norm.as_str() {
        "background_primary" | "bg_primary" => "bg_primary".to_owned(),
        "background_secondary" | "bg_secondary" => "bg_secondary".to_owned(),
        "background_secondary_alt" | "bg_secondary_alt" => "bg_secondary_alt".to_owned(),
        "background_tertiary" | "bg_tertiary" => "bg_tertiary".to_owned(),
        "background_floating" | "bg_floating" => "bg_floating".to_owned(),
        "text_normal" | "text_primary" => "text_primary".to_owned(),
        "brand_experiment" | "brand_500" | "brand_primary" => "brand_primary".to_owned(),
        "channeltextarea_background" | "bg_channel_textarea" | "bg_input" => {
            "bg_channel_textarea".to_owned()
        }
        _ => norm,
    }
}

fn remap_selector(
    sel: &CompiledSelector,
    from: &SymbolInterner,
    to: &mut SymbolInterner,
) -> CompiledSelector {
    CompiledSelector {
        head: remap_compound(&sel.head, from, to),
        chain: sel
            .chain
            .iter()
            .map(|(comb, comp)| (*comb, remap_compound(comp, from, to)))
            .collect(),
        specificity: sel.specificity,
    }
}

fn remap_compound(
    comp: &SelectorCompound,
    from: &SymbolInterner,
    to: &mut SymbolInterner,
) -> SelectorCompound {
    SelectorCompound {
        predicates: comp
            .predicates
            .iter()
            .map(|p| remap_predicate(p, from, to))
            .collect(),
    }
}

fn remap_predicate(
    pred: &SelectorPredicate,
    from: &SymbolInterner,
    to: &mut SymbolInterner,
) -> SelectorPredicate {
    let sym = |id: u32, to: &mut SymbolInterner| -> u32 {
        from.resolve(id).map_or(id, |s| to.intern(s))
    };
    match pred {
        SelectorPredicate::Any => SelectorPredicate::Any,
        SelectorPredicate::IdExact(id) => SelectorPredicate::IdExact(sym(*id, to)),
        SelectorPredicate::IdPrefix(id) => SelectorPredicate::IdPrefix(sym(*id, to)),
        SelectorPredicate::IdSuffix(id) => SelectorPredicate::IdSuffix(sym(*id, to)),
        SelectorPredicate::Class(id) => SelectorPredicate::Class(sym(*id, to)),
        SelectorPredicate::Role(id) => SelectorPredicate::Role(sym(*id, to)),
        SelectorPredicate::Label(id) => SelectorPredicate::Label(sym(*id, to)),
        SelectorPredicate::ViewTag(id) => SelectorPredicate::ViewTag(sym(*id, to)),
        SelectorPredicate::LeylineTag(id) => SelectorPredicate::LeylineTag(sym(*id, to)),
        SelectorPredicate::DataAttr { key, value } => SelectorPredicate::DataAttr {
            key: sym(*key, to),
            value: value.map(|v| sym(v, to)),
        },
        SelectorPredicate::PseudoHover => SelectorPredicate::PseudoHover,
        SelectorPredicate::PseudoActive => SelectorPredicate::PseudoActive,
        SelectorPredicate::PseudoFocus => SelectorPredicate::PseudoFocus,
        SelectorPredicate::PseudoChecked => SelectorPredicate::PseudoChecked,
        SelectorPredicate::PseudoDisabled => SelectorPredicate::PseudoDisabled,
        SelectorPredicate::PseudoFirstChild => SelectorPredicate::PseudoFirstChild,
        SelectorPredicate::PseudoLastChild => SelectorPredicate::PseudoLastChild,
        SelectorPredicate::NthChild { a, b } => SelectorPredicate::NthChild { a: *a, b: *b },
        SelectorPredicate::Not(inner) => {
            SelectorPredicate::Not(Box::new(remap_predicate(inner, from, to)))
        }
        SelectorPredicate::Has(inner) => {
            SelectorPredicate::Has(Box::new(remap_selector(inner, from, to)))
        }
    }
}

pub fn is_var_scope_rule(rule: &RuleAst) -> bool {
    rule.selectors.iter().any(is_root_selector)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorMode {
    Dark,
    Light,
}

fn color_mode(rule: &RuleAst) -> Option<ColorMode> {
    let mode = |sel: &SelectorAst| match sel.raw.trim().to_ascii_lowercase().as_str() {
        ".theme-dark" => Some(ColorMode::Dark),
        ".theme-light" => Some(ColorMode::Light),
        _ => None,
    };
    let mut modes = rule.selectors.iter().filter(|sel| is_root_selector(sel)).map(mode);
    let first = modes.next()??;
    modes.all(|other| other == Some(first)).then_some(first)
}

pub(crate) fn is_root_selector(sel: &SelectorAst) -> bool {
    if !sel.chain.is_empty() {
        return false;
    }
    let raw = sel.raw.trim().to_ascii_lowercase();
    raw == ":root" || raw == ".theme-dark" || raw == ".theme-light" || raw == "html" || raw == "body"
}

fn compile_selector(
    ast: &SelectorAst,
    interner: &mut SymbolInterner,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
) -> Option<CompiledSelector> {
    let mut id_count = 0u32;
    let mut class_count = 0u32;
    let mut tag_count = 0u32;

    let head = compile_compound(
        &ast.head,
        interner,
        diagnostics,
        ast.line,
        &mut id_count,
        &mut class_count,
        &mut tag_count,
    )?;

    let mut chain = Vec::with_capacity(ast.chain.len());
    for (comb, comp_ast) in &ast.chain {
        let comp = compile_compound(
            comp_ast,
            interner,
            diagnostics,
            ast.line,
            &mut id_count,
            &mut class_count,
            &mut tag_count,
        )?;
        chain.push((*comb, comp));
    }

    let specificity = (id_count.min(255) << 16) | (class_count.min(255) << 8) | tag_count.min(255);
    Some(CompiledSelector {
        head,
        chain,
        specificity,
    })
}

fn compile_compound(
    ast: &CompoundAst,
    interner: &mut SymbolInterner,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
    line: usize,
    id_count: &mut u32,
    class_count: &mut u32,
    tag_count: &mut u32,
) -> Option<SelectorCompound> {
    let mut predicates = Vec::with_capacity(ast.predicates.len());
    for p in &ast.predicates {
        let compiled = compile_predicate(p, interner, diagnostics, line, id_count, class_count, tag_count)?;
        predicates.push(compiled);
    }
    if predicates.is_empty() {
        None
    } else {
        Some(SelectorCompound { predicates })
    }
}

fn compile_predicate(
    pred: &PredicateAst,
    interner: &mut SymbolInterner,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
    line: usize,
    id_count: &mut u32,
    class_count: &mut u32,
    tag_count: &mut u32,
) -> Option<SelectorPredicate> {
    Some(match pred {
        PredicateAst::Any => SelectorPredicate::Any,
        PredicateAst::IdExact(s) => {
            *id_count += 1;
            SelectorPredicate::IdExact(interner.intern(s))
        }
        PredicateAst::IdPrefix(s) => {
            *class_count += 1;
            SelectorPredicate::IdPrefix(interner.intern(s))
        }
        PredicateAst::IdSuffix(s) => {
            *class_count += 1;
            SelectorPredicate::IdSuffix(interner.intern(s))
        }
        PredicateAst::IdContains(s) => {
            *class_count += 1;
            let key = interner.intern(ID_CONTAINS_ATTR_KEY);
            let value = Some(interner.intern(s));
            SelectorPredicate::DataAttr { key, value }
        }
        PredicateAst::Class(s) => {
            *class_count += 1;
            SelectorPredicate::Class(interner.intern(s))
        }
        PredicateAst::Role(s) => {
            *class_count += 1;
            SelectorPredicate::Role(interner.intern(s))
        }
        PredicateAst::Label(s) => {
            *class_count += 1;
            SelectorPredicate::Label(interner.intern(s))
        }
        PredicateAst::ViewTag(s) => {
            *tag_count += 1;
            SelectorPredicate::ViewTag(interner.intern(s))
        }
        PredicateAst::LeylineTag(s) => {
            *tag_count += 1;
            SelectorPredicate::LeylineTag(interner.intern(s))
        }
        PredicateAst::DataAttr { key, value } => {
            *class_count += 1;
            SelectorPredicate::DataAttr {
                key: interner.intern(key),
                value: value.as_deref().map(|v| interner.intern(v)),
            }
        }
        PredicateAst::PseudoHover => {
            *class_count += 1;
            SelectorPredicate::PseudoHover
        }
        PredicateAst::PseudoActive => {
            *class_count += 1;
            SelectorPredicate::PseudoActive
        }
        PredicateAst::PseudoFocus => {
            *class_count += 1;
            SelectorPredicate::PseudoFocus
        }
        PredicateAst::PseudoChecked => {
            *class_count += 1;
            SelectorPredicate::PseudoChecked
        }
        PredicateAst::PseudoDisabled => {
            *class_count += 1;
            SelectorPredicate::PseudoDisabled
        }
        PredicateAst::PseudoFirstChild => {
            *class_count += 1;
            SelectorPredicate::PseudoFirstChild
        }
        PredicateAst::PseudoLastChild => {
            *class_count += 1;
            SelectorPredicate::PseudoLastChild
        }
        PredicateAst::NthChild { a, b } => {
            *class_count += 1;
            SelectorPredicate::NthChild { a: *a, b: *b }
        }
        PredicateAst::Not(inner) => {
            let compiled = compile_predicate(inner, interner, diagnostics, line, id_count, class_count, tag_count)?;
            SelectorPredicate::Not(Box::new(compiled))
        }
        PredicateAst::Has(inner) => {
            let compiled = compile_selector(inner, interner, diagnostics)?;
            SelectorPredicate::Has(Box::new(compiled))
        }
        PredicateAst::RawUnsupported(raw) => {
            diagnostics.push(ThemeImportDiagnostic {
                line,
                severity: "warning".to_owned(),
                message: format!("unsupported selector predicate '{raw}'"),
            });
            return None;
        }
    })
}

fn validate_relative_wallpaper_path(trimmed: &str) -> Result<&Path, CssError> {
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || (trimmed.contains('/') && trimmed.contains('\\'))
        || trimmed.contains(':')
        || trimmed.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err(CssError::Io("invalid wallpaper path".to_owned()));
    }

    let rel = Path::new(trimmed);
    if rel.is_absolute() {
        return Err(CssError::Io("invalid wallpaper path".to_owned()));
    }

    let mut has_normal = false;
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => has_normal = true,
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(CssError::Io("invalid wallpaper path".to_owned()));
            }
        }
    }

    if !has_normal {
        return Err(CssError::Io("invalid wallpaper path".to_owned()));
    }

    Ok(rel)
}

fn normalize_local_wallpaper_path(path: &Path) -> Result<String, CssError> {
    let raw = path
        .to_str()
        .ok_or_else(|| CssError::Io("wallpaper path is not valid UTF-8".to_owned()))?;
    if raw
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(r"\\?\UNC\"))
    {
        return Err(CssError::Io(
            "UNC wallpaper paths are not allowed".to_owned(),
        ));
    }
    if let Some(stripped) = raw.strip_prefix(r"\\?\") {
        let bytes = stripped.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'\\' || bytes[2] == b'/')
        {
            return Ok(stripped.to_owned());
        }
        return Err(CssError::Io(
            "device wallpaper paths are not allowed".to_owned(),
        ));
    }
    if raw.starts_with(r"\\") || raw.starts_with(r"\??\") || raw.starts_with("//") {
        return Err(CssError::Io(
            "UNC or device wallpaper paths are not allowed".to_owned(),
        ));
    }
    Ok(raw.to_owned())
}

fn local_drive_path(trimmed: &str) -> Option<String> {
    let bytes = trimmed.as_bytes();
    (bytes.len() > 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/')
        && !trimmed[2..].contains([':', '\0'])
        && !trimmed.split(['/', '\\']).any(|seg| seg == ".."))
    .then(|| trimmed.replace('/', "\\"))
}

pub fn resolve_wallpaper_path(raw: &str, base_dir: Option<&Path>) -> Result<String, CssError> {
    let dir = base_dir.ok_or_else(|| {
        CssError::Io("local wallpaper path requires a theme base directory".to_owned())
    })?;
    let trimmed = raw.trim();
    if let Some(path) = local_drive_path(trimmed) {
        return Ok(path);
    }
    let rel_path = validate_relative_wallpaper_path(trimmed)?;

    let canonical_base = fs::canonicalize(dir)
        .map_err(|_| CssError::Io("failed to resolve wallpaper base directory".to_owned()))?;
    // Reject UNC/device base directories as well.
    let _ = normalize_local_wallpaper_path(&canonical_base)?;

    let candidate = canonical_base.join(rel_path);
    match fs::symlink_metadata(&candidate) {
        Ok(_) => {
            let canonical_candidate = fs::canonicalize(&candidate)
                .map_err(|_| CssError::Io("failed to resolve wallpaper path".to_owned()))?;
            if !canonical_candidate.starts_with(&canonical_base)
                || canonical_candidate == canonical_base
            {
                return Err(CssError::Io(
                    "wallpaper path escapes base directory".to_owned(),
                ));
            }
            let meta = fs::metadata(&canonical_candidate)
                .map_err(|_| CssError::Io("failed to read wallpaper metadata".to_owned()))?;
            if !meta.is_file() {
                return Err(CssError::Io(
                    "wallpaper path is not a regular file".to_owned(),
                ));
            }
            normalize_local_wallpaper_path(&canonical_candidate)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            let mut existing = candidate.as_path();
            while let Some(parent) = existing.parent() {
                match fs::symlink_metadata(parent) {
                    Ok(_) => {
                        let canonical_ancestor = fs::canonicalize(parent).map_err(|_| {
                            CssError::Io("failed to resolve wallpaper ancestor directory".to_owned())
                        })?;
                        if !canonical_ancestor.starts_with(&canonical_base) {
                            return Err(CssError::Io(
                                "wallpaper path escapes base directory".to_owned(),
                            ));
                        }
                        let ancestor_meta = fs::metadata(&canonical_ancestor).map_err(|_| {
                            CssError::Io("failed to read wallpaper ancestor metadata".to_owned())
                        })?;
                        if !ancestor_meta.is_dir() {
                            return Err(CssError::Io(
                                "wallpaper ancestor is not a directory".to_owned(),
                            ));
                        }
                        let tail = candidate
                            .strip_prefix(parent)
                            .map_err(|_| CssError::Io("invalid wallpaper path".to_owned()))?;
                        let confined = canonical_ancestor.join(tail);
                        return normalize_local_wallpaper_path(&confined);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        existing = parent;
                    }
                    Err(_) => {
                        return Err(CssError::Io("failed to inspect wallpaper path".to_owned()));
                    }
                }
            }
            Err(CssError::Io(
                "wallpaper path escapes base directory".to_owned(),
            ))
        }
        Err(_) => Err(CssError::Io("failed to inspect wallpaper path".to_owned())),
    }
}

fn compile_wallpaper_block(
    wp: &WallpaperAst,
    resolved_root: &ResolvedRootVars<'_>,
    base_dir: Option<&Path>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
) -> Option<WallpaperSpec> {
    let mut url_or_path = String::new();
    let mut opacity = 1.0f32;
    let mut blur_px = 0.0f32;
    let mut animated: Option<bool> = None;

    for decl in &wp.declarations {
        let resolved =
            resolve_vars_from_resolved_root(&decl.value, resolved_root, diagnostics, decl.line);
        match decl.name.as_str() {
            "url" | "src" | "image" | "background-image" => {
                if let Some(extracted) = extract_url_arg(&resolved) {
                    url_or_path = extracted;
                } else {
                    url_or_path = unquote(&resolved);
                }
            }
            "opacity" => {
                if let Some(v) = parse_f32(&resolved) {
                    opacity = v.clamp(0.0, 1.0);
                }
            }
            "blur" | "blur-px" => {
                if let Some(px) = parse_px(&resolved) {
                    blur_px = px.max(0.0);
                }
            }
            "animated" => {
                animated = match resolved.trim().to_ascii_lowercase().as_str() {
                    "true" | "1" | "yes" => Some(true),
                    "false" | "0" | "no" => Some(false),
                    _ => animated,
                };
            }
            _ => {}
        }
    }

    if url_or_path.is_empty() {
        return None;
    }
    let validated_path = match resolve_wallpaper_path(&url_or_path, base_dir) {
        Ok(path) => path,
        Err(err) => {
            diagnostics.push(ThemeImportDiagnostic {
                line: wp.line,
                severity: "warning".to_owned(),
                message: format!("@wallpaper rejected: {err}"),
            });
            return None;
        }
    };
    let is_animated = animated.unwrap_or_else(|| is_animated_url(&validated_path));
    Some(WallpaperSpec {
        url_or_path: validated_path,
        opacity,
        blur_px,
        animated: is_animated,
    })
}

fn apply_wallpaper_from_vars(
    resolved_root: &ResolvedRootVars<'_>,
    base_dir: Option<&Path>,
    wallpaper: &mut Option<WallpaperSpec>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
) {
    let url_keys = ["--app-bg", "--wallpaper-url", "--background-image", "--bg-image"];
    let mut url: Option<String> = None;
    for key in url_keys {
        if let Some(resolved) = resolved_root.resolve_key(key, diagnostics, 0) {
            if resolved.eq_ignore_ascii_case("none") || resolved.is_empty() {
                continue;
            }
            let candidate = extract_url_arg(resolved).unwrap_or_else(|| unquote(resolved));
            if !candidate.is_empty() && !candidate.starts_with('#') && !candidate.starts_with("rgb") {
                url = Some(candidate);
                break;
            }
        }
    }
    let Some(raw_url_or_path) = url else {
        return;
    };
    let url_or_path = match resolve_wallpaper_path(&raw_url_or_path, base_dir) {
        Ok(path) => path,
        Err(err) => {
            diagnostics.push(ThemeImportDiagnostic {
                line: 0,
                severity: "warning".to_owned(),
                message: format!("wallpaper path rejected: {err}"),
            });
            return;
        }
    };
    let opacity = resolved_root
        .resolve_key("--wallpaper-opacity", diagnostics, 0)
        .or_else(|| resolved_root.resolve_key("--background-opacity", diagnostics, 0))
        .and_then(parse_f32)
        .unwrap_or(1.0)
        .clamp(0.0, 1.0);
    let blur_px = resolved_root
        .resolve_key("--wallpaper-blur", diagnostics, 0)
        .or_else(|| resolved_root.resolve_key("--backdrop-blur", diagnostics, 0))
        .or_else(|| resolved_root.resolve_key("--background-blur", diagnostics, 0))
        .and_then(parse_px)
        .unwrap_or(0.0)
        .max(0.0);
    let animated = resolved_root
        .resolve_key("--wallpaper-animated", diagnostics, 0)
        .map(|r| matches!(r.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
        .unwrap_or_else(|| is_animated_url(&url_or_path));

    *wallpaper = Some(WallpaperSpec {
        url_or_path,
        opacity,
        blur_px,
        animated,
    });
}

fn compile_font_face(
    ff: &FontFaceAst,
    resolved_root: &ResolvedRootVars<'_>,
    base_dir: Option<&Path>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
) -> Option<FontFaceSpec> {
    let mut family: Option<String> = None;
    let mut src: Option<String> = None;
    let mut weight: Option<u16> = None;
    let mut italic: Option<bool> = None;

    for decl in &ff.declarations {
        let resolved =
            resolve_vars_from_resolved_root(&decl.value, resolved_root, diagnostics, decl.line);
        match decl.name.as_str() {
            "font-family" => family = Some(unquote(&resolved)),
            "src" => src = extract_url_arg(&resolved),
            "font-weight" => weight = parse_font_weight(&resolved),
            "font-style" => {
                let lower = resolved.to_ascii_lowercase();
                italic = Some(lower.contains("italic") || lower.contains("oblique"));
            }
            _ => {}
        }
    }

    let Some(src_uri) = src else {
        diagnostics.push(ThemeImportDiagnostic {
            line: ff.line,
            severity: "warning".to_owned(),
            message: "@font-face missing src url(...)".to_owned(),
        });
        return None;
    };

    match load_font_src(&src_uri, base_dir, family.as_deref(), weight, italic) {
        Ok(spec) => Some(spec),
        Err(err) => {
            diagnostics.push(ThemeImportDiagnostic {
                line: ff.line,
                severity: "warning".to_owned(),
                message: format!("@font-face decode skipped: {err}"),
            });
            None
        }
    }
}

fn compile_keyframes(
    kf: &KeyframesAst,
    vars: &BTreeMap<String, String>,
    resolved_root: &ResolvedRootVars<'_>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
) -> KeyframeDef {
    let scope = VarScope {
        base: vars,
        resolved_base: Some(resolved_root),
        local: None,
    };
    let mut stops: Vec<KeyframeStop> = kf
        .stops
        .iter()
        .map(|s| {
            let (taffy, visual, _effect) =
                compile_declarations_in_scope(&s.declarations, &scope, diagnostics);
            KeyframeStop {
                offset: s.offset,
                visual,
                taffy,
            }
        })
        .collect();
    stops.sort_by(|a, b| a.offset.total_cmp(&b.offset));
    KeyframeDef {
        name: kf.name.clone(),
        stops,
    }
}

pub fn compile_declarations(
    declarations: &[DeclarationAst],
    vars: &BTreeMap<String, String>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
) -> (TaffyPatch, VisualStylePatch, EffectPatch) {
    let scope = VarScope {
        base: vars,
        resolved_base: None,
        local: None,
    };
    compile_declarations_in_scope(declarations, &scope, diagnostics)
}

fn compile_declarations_in_scope(
    declarations: &[DeclarationAst],
    scope: &VarScope<'_>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
) -> (TaffyPatch, VisualStylePatch, EffectPatch) {
    let mut taffy = TaffyPatch::default();
    let mut visual = VisualStylePatch::default();
    let mut effect = EffectPatch::default();

    for decl in declarations {
        if decl.name.starts_with("--") {
            continue;
        }
        let val = resolve_vars_in_scope(&decl.value, scope, diagnostics, decl.line);
        let lower = val.trim().to_ascii_lowercase();

        match decl.name.as_str() {
            "display" => {
                taffy.display = match lower.as_str() {
                    "block" => Some(DisplayValue::Block),
                    "flex" => Some(DisplayValue::Flex),
                    "grid" => Some(DisplayValue::Grid),
                    "none" => Some(DisplayValue::None),
                    _ => taffy.display,
                };
            }
            "position" => {
                taffy.position = match lower.as_str() {
                    "relative" => Some(PositionValue::Relative),
                    "absolute" => Some(PositionValue::Absolute),
                    _ => taffy.position,
                };
            }
            "overflow" => {
                if let Some(ov) = parse_overflow(&lower) {
                    taffy.overflow_x = Some(ov);
                    taffy.overflow_y = Some(ov);
                }
            }
            "overflow-x" => {
                if let Some(ov) = parse_overflow(&lower) {
                    taffy.overflow_x = Some(ov);
                }
            }
            "overflow-y" => {
                if let Some(ov) = parse_overflow(&lower) {
                    taffy.overflow_y = Some(ov);
                }
            }
            "flex-direction" => {
                taffy.flex_direction = match lower.as_str() {
                    "row" | "row-reverse" => Some(FlexDir::Row),
                    "column" | "column-reverse" => Some(FlexDir::Column),
                    _ => taffy.flex_direction,
                };
            }
            "flex-grow" => taffy.flex_grow = parse_f32(&val),
            "flex-shrink" => taffy.flex_shrink = parse_f32(&val),
            "flex" => {
                let parts: Vec<&str> = lower.split_whitespace().collect();
                match parts.as_slice() {
                    ["none"] => {
                        taffy.flex_grow = Some(0.0);
                        taffy.flex_shrink = Some(0.0);
                    }
                    ["auto"] => {
                        taffy.flex_grow = Some(1.0);
                        taffy.flex_shrink = Some(1.0);
                    }
                    [g] => {
                        if let Some(gv) = parse_f32(g) {
                            taffy.flex_grow = Some(gv);
                            taffy.flex_shrink = Some(1.0);
                        }
                    }
                    [g, s, ..] => {
                        if let Some(gv) = parse_f32(g) {
                            taffy.flex_grow = Some(gv);
                        }
                        if let Some(sv) = parse_f32(s) {
                            taffy.flex_shrink = Some(sv);
                        }
                    }
                    _ => {}
                }
            }
            "order" => taffy.order = val.trim().parse::<i32>().ok(),
            "align-items" => {
                taffy.align_items = match lower.as_str() {
                    "start" | "flex-start" => Some(AlignValue::Start),
                    "end" | "flex-end" => Some(AlignValue::End),
                    "center" => Some(AlignValue::Center),
                    "stretch" => Some(AlignValue::Stretch),
                    "baseline" => Some(AlignValue::Baseline),
                    _ => taffy.align_items,
                };
            }
            "justify-content" => {
                taffy.justify_content = match lower.as_str() {
                    "start" | "flex-start" => Some(JustifyValue::Start),
                    "end" | "flex-end" => Some(JustifyValue::End),
                    "center" => Some(JustifyValue::Center),
                    "space-between" => Some(JustifyValue::SpaceBetween),
                    "space-around" => Some(JustifyValue::SpaceAround),
                    "space-evenly" => Some(JustifyValue::SpaceEvenly),
                    _ => taffy.justify_content,
                };
            }
            "gap" => {
                let parts = split_css_values(&val);
                if parts.len() >= 2 {
                    taffy.gap_y = parse_length(parts[0]);
                    taffy.gap_x = parse_length(parts[1]);
                } else if let Some(first) = parts.first() {
                    let len = parse_length(first);
                    taffy.gap_x = len;
                    taffy.gap_y = len;
                }
            }
            "column-gap" => taffy.gap_x = parse_length(&val),
            "row-gap" => taffy.gap_y = parse_length(&val),
            "width" => taffy.width = parse_length(&val),
            "height" => taffy.height = parse_length(&val),
            "min-width" => taffy.min_width = parse_length(&val),
            "min-height" => taffy.min_height = parse_length(&val),
            "max-width" => taffy.max_width = parse_length(&val),
            "max-height" => taffy.max_height = parse_length(&val),
            "padding" => taffy.padding = Some(parse_box_lengths(&val)),
            "padding-top" => set_box_side(&mut taffy.padding, 0, parse_length(&val)),
            "padding-right" => set_box_side(&mut taffy.padding, 1, parse_length(&val)),
            "padding-bottom" => set_box_side(&mut taffy.padding, 2, parse_length(&val)),
            "padding-left" => set_box_side(&mut taffy.padding, 3, parse_length(&val)),
            "margin" => taffy.margin = Some(parse_box_lengths(&val)),
            "margin-top" => set_box_side(&mut taffy.margin, 0, parse_length(&val)),
            "margin-right" => set_box_side(&mut taffy.margin, 1, parse_length(&val)),
            "margin-bottom" => set_box_side(&mut taffy.margin, 2, parse_length(&val)),
            "margin-left" => set_box_side(&mut taffy.margin, 3, parse_length(&val)),
            "inset" => taffy.inset = Some(parse_box_lengths(&val)),
            "top" => set_box_side(&mut taffy.inset, 0, parse_length(&val)),
            "right" => set_box_side(&mut taffy.inset, 1, parse_length(&val)),
            "bottom" => set_box_side(&mut taffy.inset, 2, parse_length(&val)),
            "left" => set_box_side(&mut taffy.inset, 3, parse_length(&val)),
            "aspect-ratio" => taffy.aspect_ratio = parse_aspect_ratio(&val),
            "scrollbar-width" => {
                taffy.scrollbar_width = match lower.as_str() {
                    "none" => Some(0.0),
                    "thin" => Some(6.0),
                    "auto" => None,
                    _ => parse_px(&val),
                };
            }
            "background" | "background-color" => {
                if let Some(color) = parse_color_value(&val, scope.base) {
                    visual.background = Some(color);
                } else {
                    for part in split_css_values(&val) {
                        if let Some(color) = parse_color_value(part, scope.base) {
                            visual.background = Some(color);
                            break;
                        }
                    }
                }
            }
            "color" => {
                if let Some(color) = parse_color_value(&val, scope.base) {
                    visual.text_color = Some(color);
                }
            }
            "border-color" => {
                if let Some(color) = parse_color_value(&val, scope.base) {
                    visual.border_color = Some(color);
                }
            }
            "border-width" => {
                if let Some(edges) = parse_edges_px(&val) {
                    visual.border_widths = Some(edges);
                }
            }
            "border-top-width" => set_edge_side(&mut visual.border_widths, 0, parse_px(&val)),
            "border-right-width" => set_edge_side(&mut visual.border_widths, 1, parse_px(&val)),
            "border-bottom-width" => set_edge_side(&mut visual.border_widths, 2, parse_px(&val)),
            "border-left-width" => set_edge_side(&mut visual.border_widths, 3, parse_px(&val)),
            "border" => {
                for part in split_css_values(&val) {
                    if part.eq_ignore_ascii_case("none") {
                        visual.border_widths = Some(Edges::all(0.0));
                        continue;
                    }
                    if let Some(px) = parse_px(part) {
                        visual.border_widths = Some(Edges::all(px));
                    } else if let Some(color) = parse_color_value(part, scope.base) {
                        visual.border_color = Some(color);
                    }
                }
            }
            "border-top" | "border-right" | "border-bottom" | "border-left" => {
                let side = match decl.name.as_str() {
                    "border-top" => 0,
                    "border-right" => 1,
                    "border-bottom" => 2,
                    _ => 3,
                };
                for part in split_css_values(&val) {
                    if let Some(px) = parse_px(part) {
                        set_edge_side(&mut visual.border_widths, side, Some(px));
                    } else if let Some(color) = parse_color_value(part, scope.base) {
                        visual.border_color = Some(color);
                    }
                }
            }
            "border-radius" => {
                if let Some(edges) = parse_edges_px(&val) {
                    visual.corner_radii = Some(edges);
                }
            }
            "border-top-left-radius" => set_edge_side(&mut visual.corner_radii, 0, parse_px(&val)),
            "border-top-right-radius" => set_edge_side(&mut visual.corner_radii, 1, parse_px(&val)),
            "border-bottom-right-radius" => set_edge_side(&mut visual.corner_radii, 2, parse_px(&val)),
            "border-bottom-left-radius" => set_edge_side(&mut visual.corner_radii, 3, parse_px(&val)),
            "opacity" => {
                if let Some(op) = parse_f32(&val) {
                    visual.opacity = Some(op.clamp(0.0, 1.0));
                }
            }
            "visibility" => {
                visual.visibility_hidden = match lower.as_str() {
                    "hidden" | "collapse" => Some(true),
                    "visible" => Some(false),
                    _ => visual.visibility_hidden,
                };
            }
            "font-family" => {
                let first = val.split(',').next().unwrap_or(&val);
                visual.font_family = Some(unquote(first));
            }
            "font-size" => visual.font_size = parse_px(&val),
            "font-weight" => visual.font_weight = parse_font_weight(&val),
            "line-height" => {
                if let Some(px) = parse_px(&val) {
                    visual.line_height = Some(px);
                } else if let Some(mult) = parse_f32(&val) {
                    let base = visual.font_size.unwrap_or(16.0);
                    visual.line_height = Some(mult * base);
                }
            }
            "box-shadow" => {
                visual.box_shadow = Some(parse_box_shadows(&val, scope.base));
            }
            "backdrop-filter" | "-webkit-backdrop-filter" => {
                if let Some(px) = parse_backdrop_blur(&val) {
                    effect.backdrop_blur_px = Some(px);
                }
            }
            "transition" => {
                effect.transitions = parse_transitions(&val);
            }
            "animation-name" => {
                if !lower.eq_ignore_ascii_case("none") {
                    effect.animation_name = Some(val.trim().to_owned());
                }
            }
            "animation-duration" => {
                effect.animation_duration_ms = parse_duration_ms(&val);
            }
            "animation-iteration-count" => {
                effect.animation_iterations = parse_iteration_count(&val);
            }
            "animation" => {
                parse_animation_shorthand(&val, &mut effect);
            }
            _ => {}
        }
    }

    (taffy, visual, effect)
}

pub fn merge_taffy_patch(dst: &mut TaffyPatch, src: &TaffyPatch) {
    if src.display.is_some() { dst.display = src.display; }
    if src.position.is_some() { dst.position = src.position; }
    if src.overflow_x.is_some() { dst.overflow_x = src.overflow_x; }
    if src.overflow_y.is_some() { dst.overflow_y = src.overflow_y; }
    if src.flex_direction.is_some() { dst.flex_direction = src.flex_direction; }
    if src.flex_grow.is_some() { dst.flex_grow = src.flex_grow; }
    if src.flex_shrink.is_some() { dst.flex_shrink = src.flex_shrink; }
    if src.order.is_some() { dst.order = src.order; }
    if src.align_items.is_some() { dst.align_items = src.align_items; }
    if src.justify_content.is_some() { dst.justify_content = src.justify_content; }
    if src.gap_x.is_some() { dst.gap_x = src.gap_x; }
    if src.gap_y.is_some() { dst.gap_y = src.gap_y; }
    if src.width.is_some() { dst.width = src.width; }
    if src.height.is_some() { dst.height = src.height; }
    if src.min_width.is_some() { dst.min_width = src.min_width; }
    if src.min_height.is_some() { dst.min_height = src.min_height; }
    if src.max_width.is_some() { dst.max_width = src.max_width; }
    if src.max_height.is_some() { dst.max_height = src.max_height; }
    if let Some(sides) = src.padding {
        let target = dst.padding.get_or_insert([None; 4]);
        for i in 0..4 {
            if sides[i].is_some() { target[i] = sides[i]; }
        }
    }
    if let Some(sides) = src.margin {
        let target = dst.margin.get_or_insert([None; 4]);
        for i in 0..4 {
            if sides[i].is_some() { target[i] = sides[i]; }
        }
    }
    if let Some(sides) = src.inset {
        let target = dst.inset.get_or_insert([None; 4]);
        for i in 0..4 {
            if sides[i].is_some() { target[i] = sides[i]; }
        }
    }
    if src.aspect_ratio.is_some() { dst.aspect_ratio = src.aspect_ratio; }
    if src.scrollbar_width.is_some() { dst.scrollbar_width = src.scrollbar_width; }
}

pub fn merge_visual_patch(dst: &mut VisualStylePatch, src: &VisualStylePatch) {
    if src.background.is_some() { dst.background = src.background.clone(); }
    if src.text_color.is_some() { dst.text_color = src.text_color.clone(); }
    if src.border_color.is_some() { dst.border_color = src.border_color.clone(); }
    if src.border_widths.is_some() { dst.border_widths = src.border_widths; }
    if src.corner_radii.is_some() { dst.corner_radii = src.corner_radii; }
    if src.opacity.is_some() { dst.opacity = src.opacity; }
    if src.visibility_hidden.is_some() { dst.visibility_hidden = src.visibility_hidden; }
    if src.font_family.is_some() { dst.font_family = src.font_family.clone(); }
    if src.font_size.is_some() { dst.font_size = src.font_size; }
    if src.font_weight.is_some() { dst.font_weight = src.font_weight; }
    if src.line_height.is_some() { dst.line_height = src.line_height; }
    if src.box_shadow.is_some() { dst.box_shadow = src.box_shadow.clone(); }
}

pub fn merge_effect_patch(dst: &mut EffectPatch, src: &EffectPatch) {
    if src.backdrop_blur_px.is_some() { dst.backdrop_blur_px = src.backdrop_blur_px; }
    if !src.transitions.is_empty() { dst.transitions = src.transitions.clone(); }
    if src.animation_name.is_some() { dst.animation_name = src.animation_name.clone(); }
    if src.animation_duration_ms.is_some() { dst.animation_duration_ms = src.animation_duration_ms; }
    if src.animation_iterations.is_some() { dst.animation_iterations = src.animation_iterations; }
}

pub fn resolve_vars(
    input: &str,
    vars: &BTreeMap<String, String>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
    line: usize,
) -> String {
    let scope = VarScope {
        base: vars,
        resolved_base: None,
        local: None,
    };
    resolve_vars_in_scope(input, &scope, diagnostics, line).into_owned()
}

fn resolve_vars_from_resolved_root<'a>(
    input: &'a str,
    resolved_root: &'a ResolvedRootVars<'a>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
    line: usize,
) -> Cow<'a, str> {
    match resolve_vars_from_resolved_root_inner(input, resolved_root, 0) {
        Ok(val) => val,
        Err(CssError::Cycle(name)) => {
            diagnostics.push(ThemeImportDiagnostic {
                line,
                severity: "warning".to_owned(),
                message: format!("custom property cycle on {name}"),
            });
            Cow::Borrowed(input)
        }
        Err(_) => Cow::Borrowed(input),
    }
}

fn resolve_vars_from_resolved_root_inner<'a>(
    input: &'a str,
    resolved_root: &'a ResolvedRootVars<'a>,
    depth: usize,
) -> Result<Cow<'a, str>, CssError> {
    if depth > 16 {
        return Ok(Cow::Borrowed(input));
    }
    let Some(first_idx) = find_ascii_ci(input, "var(") else {
        return Ok(Cow::Borrowed(input));
    };

    // Fast path: the entire value is a single `var(...)` expression.
    if first_idx == 0 {
        let after_fn = &input[4..];
        if let Some(end_offset) = find_matching_paren(after_fn) {
            if end_offset + 1 == after_fn.len() {
                let inner = &after_fn[..end_offset];
                let (var_name, fallback) = split_first_top_level_comma(inner);
                let key = var_name.trim();
                record_var_resolution_hop();
                return match resolved_root.get(key) {
                    Some(ResolvedRootEntry::Resolved(val)) => Ok(Cow::Borrowed(val.as_ref())),
                    Some(ResolvedRootEntry::Cycle { cycle_var, .. }) => {
                        Err(CssError::Cycle(cycle_var.clone()))
                    }
                    None => {
                        if let Some(fb) = fallback {
                            resolve_vars_from_resolved_root_inner(
                                fb.trim(),
                                resolved_root,
                                depth + 1,
                            )
                        } else {
                            Ok(Cow::Borrowed(input))
                        }
                    }
                };
            }
        }
    }

    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut next_idx = Some(first_idx);

    while let Some(idx) = next_idx {
        out.push_str(&rest[..idx]);
        let after_fn = &rest[idx + 4..];
        let Some(end_offset) = find_matching_paren(after_fn) else {
            out.push_str(&rest[idx..]);
            return Ok(Cow::Owned(out));
        };
        let inner = &after_fn[..end_offset];
        let (var_name, fallback) = split_first_top_level_comma(inner);
        let key = var_name.trim();
        record_var_resolution_hop();
        match resolved_root.get(key) {
            Some(ResolvedRootEntry::Resolved(val)) => {
                out.push_str(val.as_ref());
            }
            Some(ResolvedRootEntry::Cycle { cycle_var, .. }) => {
                return Err(CssError::Cycle(cycle_var.clone()));
            }
            None => {
                if let Some(fb) = fallback {
                    let resolved = resolve_vars_from_resolved_root_inner(
                        fb.trim(),
                        resolved_root,
                        depth + 1,
                    )?;
                    out.push_str(resolved.as_ref());
                } else {
                    out.push_str("var(");
                    out.push_str(inner);
                    out.push(')');
                }
            }
        }
        rest = &after_fn[end_offset + 1..];
        next_idx = find_ascii_ci(rest, "var(");
    }

    out.push_str(rest);
    Ok(Cow::Owned(out))
}

fn resolve_vars_in_scope<'a>(
    input: &'a str,
    scope: &VarScope<'a>,
    diagnostics: &mut Vec<ThemeImportDiagnostic>,
    line: usize,
) -> Cow<'a, str> {
    if scope.local.is_none() {
        if let Some(resolved_root) = scope.resolved_base {
            return resolve_vars_from_resolved_root(input, resolved_root, diagnostics, line);
        }
    }
    if find_ascii_ci(input, "var(").is_none() {
        return Cow::Borrowed(input);
    }
    let mut visited: FxHashSet<&'a str> = FxHashSet::default();
    match resolve_vars_inner(input, scope, &mut visited, 0) {
        Ok(val) => val,
        Err(CssError::Cycle(name)) => {
            diagnostics.push(ThemeImportDiagnostic {
                line,
                severity: "warning".to_owned(),
                message: format!("custom property cycle on {name}"),
            });
            Cow::Borrowed(input)
        }
        Err(_) => Cow::Borrowed(input),
    }
}

fn resolve_vars_inner<'a>(
    input: &'a str,
    scope: &VarScope<'a>,
    visited: &mut FxHashSet<&'a str>,
    depth: usize,
) -> Result<Cow<'a, str>, CssError> {
    if depth > 16 {
        return Ok(Cow::Borrowed(input));
    }
    let Some(first_idx) = find_ascii_ci(input, "var(") else {
        return Ok(Cow::Borrowed(input));
    };

    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    let mut next_idx = Some(first_idx);

    while let Some(idx) = next_idx {
        out.push_str(&rest[..idx]);
        let after_fn = &rest[idx + 4..];
        let Some(end_offset) = find_matching_paren(after_fn) else {
            out.push_str(&rest[idx..]);
            return Ok(Cow::Owned(out));
        };
        let inner = &after_fn[..end_offset];
        let (var_name, fallback) = split_first_top_level_comma(inner);
        let key = var_name.trim();
        record_var_resolution_hop();
        if visited.contains(key) {
            return Err(CssError::Cycle(key.to_owned()));
        }
        if let Some(raw_val) = scope.get(key) {
            visited.insert(key);
            let resolved = resolve_vars_inner(raw_val, scope, visited, depth + 1)?;
            visited.remove(key);
            out.push_str(resolved.as_ref());
        } else if let Some(fb) = fallback {
            let resolved = resolve_vars_inner(fb.trim(), scope, visited, depth + 1)?;
            out.push_str(resolved.as_ref());
        } else {
            out.push_str("var(");
            out.push_str(inner);
            out.push(')');
        }
        rest = &after_fn[end_offset + 1..];
        next_idx = find_ascii_ci(rest, "var(");
    }

    out.push_str(rest);
    Ok(Cow::Owned(out))
}

pub fn parse_length(input: &str) -> Option<LengthValue> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "auto" {
        return Some(LengthValue::Auto);
    }
    if lower.starts_with("calc(") && trimmed.ends_with(')') {
        let inner = &trimmed[5..trimmed.len() - 1];
        return eval_calc(inner);
    }
    if lower == "0" {
        return Some(LengthValue::Px(0.0));
    }
    if let Some(pct) = lower.strip_suffix('%') {
        return pct.trim().parse::<f32>().ok().map(LengthValue::Percent);
    }
    if let Some(px) = parse_px(&lower) {
        return Some(LengthValue::Px(px));
    }
    None
}

#[derive(Debug, Clone, Copy)]
struct LinearExpr {
    percent: f32,
    px: f32,
}

impl LinearExpr {
    fn into_length(self) -> LengthValue {
        if self.percent.abs() < 1e-6 {
            LengthValue::Px(self.px)
        } else if self.px.abs() < 1e-6 {
            LengthValue::Percent(self.percent)
        } else {
            LengthValue::Calc {
                percent: self.percent,
                px: self.px,
            }
        }
    }
}

pub fn eval_calc(expr: &str) -> Option<LengthValue> {
    let mut parser = CalcParser {
        bytes: expr.as_bytes(),
        src: expr,
        pos: 0,
    };
    let val = parser.parse_additive()?;
    parser.skip_ws();
    if parser.pos < parser.bytes.len() {
        return None;
    }
    Some(val.into_length())
}

struct CalcParser<'a> {
    bytes: &'a [u8],
    src: &'a str,
    pos: usize,
}

impl<'a> CalcParser<'a> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn parse_additive(&mut self) -> Option<LinearExpr> {
        let mut lhs = self.parse_multiplicative()?;
        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                break;
            }
            match self.bytes[self.pos] {
                b'+' => {
                    self.pos += 1;
                    let rhs = self.parse_multiplicative()?;
                    lhs.percent += rhs.percent;
                    lhs.px += rhs.px;
                }
                b'-' => {
                    self.pos += 1;
                    let rhs = self.parse_multiplicative()?;
                    lhs.percent -= rhs.percent;
                    lhs.px -= rhs.px;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_multiplicative(&mut self) -> Option<LinearExpr> {
        let mut lhs = self.parse_primary()?;
        loop {
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                break;
            }
            match self.bytes[self.pos] {
                b'*' => {
                    self.pos += 1;
                    let rhs = self.parse_primary()?;
                    if lhs.percent.abs() < 1e-6 {
                        let scale = lhs.px;
                        lhs.percent = rhs.percent * scale;
                        lhs.px = rhs.px * scale;
                    } else if rhs.percent.abs() < 1e-6 {
                        lhs.percent *= rhs.px;
                        lhs.px *= rhs.px;
                    } else {
                        return None;
                    }
                }
                b'/' => {
                    self.pos += 1;
                    let rhs = self.parse_primary()?;
                    if rhs.percent.abs() > 1e-6 || rhs.px.abs() < 1e-6 {
                        return None;
                    }
                    lhs.percent /= rhs.px;
                    lhs.px /= rhs.px;
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_primary(&mut self) -> Option<LinearExpr> {
        self.skip_ws();
        if self.pos >= self.bytes.len() {
            return None;
        }
        if self.bytes[self.pos] == b'(' {
            self.pos += 1;
            let val = self.parse_additive()?;
            self.skip_ws();
            if self.pos < self.bytes.len() && self.bytes[self.pos] == b')' {
                self.pos += 1;
            }
            return Some(val);
        }
        if self.src[self.pos..].len() >= 5 && self.src[self.pos..self.pos + 5].eq_ignore_ascii_case("calc(") {
            self.pos += 5;
            let val = self.parse_additive()?;
            self.skip_ws();
            if self.pos < self.bytes.len() && self.bytes[self.pos] == b')' {
                self.pos += 1;
            }
            return Some(val);
        }

        let start = self.pos;
        if self.bytes[self.pos] == b'+' || self.bytes[self.pos] == b'-' {
            self.pos += 1;
        }
        let num_start = self.pos;
        while self.pos < self.bytes.len()
            && (self.bytes[self.pos].is_ascii_digit() || self.bytes[self.pos] == b'.')
        {
            self.pos += 1;
        }
        if self.pos == num_start {
            return None;
        }
        let num = self.src[start..self.pos].parse::<f32>().ok()?;
        let unit_start = self.pos;
        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'%' {
            self.pos += 1;
        } else {
            while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_alphabetic() {
                self.pos += 1;
            }
        }
        let unit = self.src[unit_start..self.pos].to_ascii_lowercase();
        match unit.as_str() {
            "%" => Some(LinearExpr { percent: num, px: 0.0 }),
            "px" | "" => Some(LinearExpr { percent: 0.0, px: num }),
            "rem" | "em" => Some(LinearExpr { percent: 0.0, px: num * 16.0 }),
            _ => None,
        }
    }
}

pub fn parse_color_value(input: &str, vars: &BTreeMap<String, String>) -> Option<ColorValue> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("var(") && trimmed.ends_with(')') {
        let inner = &trimmed[4..trimmed.len() - 1];
        let (var_name, _fallback) = split_first_top_level_comma(inner);
        return Some(ColorValue::Token(var_name.trim().to_owned()));
    }
    let rgba = parse_rgba(trimmed, vars)?;
    Some(ColorValue::Rgba(rgba[0], rgba[1], rgba[2], rgba[3]))
}

pub fn parse_rgba(input: &str, vars: &BTreeMap<String, String>) -> Option<[u8; 4]> {
    let trimmed = input.trim();
    let lower = trimmed.to_ascii_lowercase();

    if lower.starts_with("var(") && trimmed.ends_with(')') {
        return None;
    }

    if lower.starts_with("color-mix(") && trimmed.ends_with(')') {
        return eval_color_mix(&trimmed[10..trimmed.len() - 1], vars);
    }

    if let Some(hex) = lower.strip_prefix('#') {
        return parse_hex_color(hex);
    }

    if (lower.starts_with("rgba(") || lower.starts_with("rgb(")) && trimmed.ends_with(')') {
        let open = trimmed.find('(')?;
        return parse_rgb_fn(&trimmed[open + 1..trimmed.len() - 1]);
    }

    if (lower.starts_with("hsla(") || lower.starts_with("hsl(")) && trimmed.ends_with(')') {
        let open = trimmed.find('(')?;
        return parse_hsl_fn(&trimmed[open + 1..trimmed.len() - 1]);
    }

    match lower.as_str() {
        "transparent" => Some([0, 0, 0, 0]),
        "black" => Some([0, 0, 0, 255]),
        "white" => Some([255, 255, 255, 255]),
        "red" => Some([255, 0, 0, 255]),
        "green" => Some([0, 128, 0, 255]),
        "lime" => Some([0, 255, 0, 255]),
        "blue" => Some([0, 0, 255, 255]),
        "yellow" => Some([255, 255, 0, 255]),
        "cyan" | "aqua" => Some([0, 255, 255, 255]),
        "magenta" | "fuchsia" => Some([255, 0, 255, 255]),
        "gray" | "grey" => Some([128, 128, 128, 255]),
        "silver" => Some([192, 192, 192, 255]),
        "orange" => Some([255, 165, 0, 255]),
        "purple" => Some([128, 0, 128, 255]),
        "pink" => Some([255, 192, 203, 255]),
        "rebeccapurple" => Some([102, 51, 153, 255]),
        _ => None,
    }
}

pub fn eval_color_mix(args: &str, vars: &BTreeMap<String, String>) -> Option<[u8; 4]> {
    let parts = split_top_level_commas(args);
    if parts.len() < 3 {
        return None;
    }
    let space = parts[0].trim().to_ascii_lowercase();
    let linear_space = space.contains("srgb-linear");
    if !space.contains("srgb") {
        return None;
    }

    let (c1_str, p1) = split_color_and_weight(parts[1].trim());
    let (c2_str, p2) = split_color_and_weight(parts[2].trim());
    let c1 = parse_rgba(c1_str, vars)?;
    let c2 = parse_rgba(c2_str, vars)?;

    let (mut w1, mut w2) = match (p1, p2) {
        (Some(a), Some(b)) => (a, b),
        (Some(a), None) => (a, (100.0 - a).max(0.0)),
        (None, Some(b)) => ((100.0 - b).max(0.0), b),
        (None, None) => (50.0, 50.0),
    };

    let sum = w1 + w2;
    if sum <= 0.0 {
        return Some([0, 0, 0, 0]);
    }
    let alpha_mult = if sum < 100.0 { sum / 100.0 } else { 1.0 };
    w1 /= sum;
    w2 /= sum;

    let a1 = c1[3] as f32 / 255.0;
    let a2 = c2[3] as f32 / 255.0;
    let interp_a = a1 * w1 + a2 * w2;
    if interp_a <= 1e-6 {
        return Some([0, 0, 0, 0]);
    }

    let ch = |v1: u8, v2: u8| -> u8 {
        let f1 = v1 as f32 / 255.0;
        let f2 = v2 as f32 / 255.0;
        let (x1, x2) = if linear_space {
            (srgb_to_linear(f1), srgb_to_linear(f2))
        } else {
            (f1, f2)
        };
        let premul = (x1 * a1 * w1 + x2 * a2 * w2) / interp_a;
        let final_c = if linear_space {
            linear_to_srgb(premul)
        } else {
            premul
        };
        (final_c.clamp(0.0, 1.0) * 255.0).round() as u8
    };

    let out_a = ((interp_a * alpha_mult).clamp(0.0, 1.0) * 255.0).round() as u8;
    Some([ch(c1[0], c2[0]), ch(c1[1], c2[1]), ch(c1[2], c2[2]), out_a])
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

fn split_color_and_weight(spec: &str) -> (&str, Option<f32>) {
    let trimmed = spec.trim();
    if let Some(pos) = rfind_top_level_ws(trimmed) {
        let tail = trimmed[pos..].trim();
        if let Some(pct_str) = tail.strip_suffix('%') {
            if let Ok(pct) = pct_str.trim().parse::<f32>() {
                return (trimmed[..pos].trim(), Some(pct.clamp(0.0, 100.0)));
            }
        }
    }
    (trimmed, None)
}

fn parse_hex_color(hex: &str) -> Option<[u8; 4]> {
    let bytes = hex.as_bytes();
    let hex_val = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let pair = |i: usize| -> Option<u8> {
        Some((hex_val(bytes[i])? << 4) | hex_val(bytes[i + 1])?)
    };
    let dup = |i: usize| -> Option<u8> {
        let v = hex_val(bytes[i])?;
        Some((v << 4) | v)
    };
    match bytes.len() {
        3 => Some([dup(0)?, dup(1)?, dup(2)?, 255]),
        4 => Some([dup(0)?, dup(1)?, dup(2)?, dup(3)?]),
        6 => Some([pair(0)?, pair(2)?, pair(4)?, 255]),
        8 => Some([pair(0)?, pair(2)?, pair(4)?, pair(6)?]),
        _ => None,
    }
}

fn parse_rgb_fn(args: &str) -> Option<[u8; 4]> {
    let (body, alpha_part) = if let Some((l, r)) = args.split_once('/') {
        (l.trim(), Some(r.trim()))
    } else {
        (args.trim(), None)
    };
    let parts: Vec<&str> = if body.contains(',') {
        body.split(',').map(str::trim).filter(|s| !s.is_empty()).collect()
    } else {
        body.split_whitespace().collect()
    };
    if parts.len() < 3 {
        return None;
    }
    let ch = |s: &str| -> Option<u8> {
        if let Some(p) = s.strip_suffix('%') {
            Some(((p.trim().parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0) * 255.0).round() as u8)
        } else {
            Some(s.parse::<f32>().ok()?.clamp(0.0, 255.0).round() as u8)
        }
    };
    let a_str = alpha_part.or_else(|| parts.get(3).copied());
    let a = if let Some(s) = a_str {
        parse_alpha_byte(s)?
    } else {
        255
    };
    Some([ch(parts[0])?, ch(parts[1])?, ch(parts[2])?, a])
}

fn parse_hsl_fn(args: &str) -> Option<[u8; 4]> {
    let (body, alpha_part) = if let Some((l, r)) = args.split_once('/') {
        (l.trim(), Some(r.trim()))
    } else {
        (args.trim(), None)
    };
    let parts: Vec<&str> = if body.contains(',') {
        body.split(',').map(str::trim).filter(|s| !s.is_empty()).collect()
    } else {
        body.split_whitespace().collect()
    };
    if parts.len() < 3 {
        return None;
    }
    let h = parts[0]
        .trim_end_matches("deg")
        .trim()
        .parse::<f32>()
        .ok()?
        .rem_euclid(360.0);
    let s = (parts[1].trim_end_matches('%').trim().parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0);
    let l = (parts[2].trim_end_matches('%').trim().parse::<f32>().ok()? / 100.0).clamp(0.0, 1.0);
    let a_str = alpha_part.or_else(|| parts.get(3).copied());
    let a = if let Some(st) = a_str {
        parse_alpha_byte(st)?
    } else {
        255
    };

    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r1, g1, b1) = match h {
        h if h < 60.0 => (c, x, 0.0),
        h if h < 120.0 => (x, c, 0.0),
        h if h < 180.0 => (0.0, c, x),
        h if h < 240.0 => (0.0, x, c),
        h if h < 300.0 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    Some([
        ((r1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b1 + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        a,
    ])
}

fn parse_alpha_byte(s: &str) -> Option<u8> {
    let trimmed = s.trim();
    let f = if let Some(p) = trimmed.strip_suffix('%') {
        p.trim().parse::<f32>().ok()? / 100.0
    } else {
        trimmed.parse::<f32>().ok()?
    };
    Some((f.clamp(0.0, 1.0) * 255.0).round() as u8)
}

fn parse_overflow(lower: &str) -> Option<OverflowValue> {
    match lower {
        "visible" => Some(OverflowValue::Visible),
        "hidden" => Some(OverflowValue::Hidden),
        "scroll" | "auto" => Some(OverflowValue::Scroll),
        "clip" => Some(OverflowValue::Clip),
        _ => None,
    }
}

fn parse_box_lengths(val: &str) -> [Option<LengthValue>; 4] {
    let parts = split_css_values(val);
    match parts.len() {
        1 => {
            let a = parse_length(parts[0]);
            [a, a, a, a]
        }
        2 => {
            let v = parse_length(parts[0]);
            let h = parse_length(parts[1]);
            [v, h, v, h]
        }
        3 => {
            let t = parse_length(parts[0]);
            let h = parse_length(parts[1]);
            let b = parse_length(parts[2]);
            [t, h, b, h]
        }
        4.. => [
            parse_length(parts[0]),
            parse_length(parts[1]),
            parse_length(parts[2]),
            parse_length(parts[3]),
        ],
        _ => [None; 4],
    }
}

fn set_box_side(target: &mut Option<[Option<LengthValue>; 4]>, side: usize, val: Option<LengthValue>) {
    if val.is_none() {
        return;
    }
    let arr = target.get_or_insert([None; 4]);
    arr[side] = val;
}

fn parse_edges_px(val: &str) -> Option<Edges> {
    let parts = split_css_values(val);
    match parts.len() {
        1 => Some(Edges::all(parse_px(parts[0])?)),
        2 => {
            let v = parse_px(parts[0])?;
            let h = parse_px(parts[1])?;
            Some(Edges { top: v, right: h, bottom: v, left: h })
        }
        3 => {
            let t = parse_px(parts[0])?;
            let h = parse_px(parts[1])?;
            let b = parse_px(parts[2])?;
            Some(Edges { top: t, right: h, bottom: b, left: h })
        }
        4.. => Some(Edges {
            top: parse_px(parts[0])?,
            right: parse_px(parts[1])?,
            bottom: parse_px(parts[2])?,
            left: parse_px(parts[3])?,
        }),
        _ => None,
    }
}

fn set_edge_side(target: &mut Option<Edges>, side: usize, val: Option<f32>) {
    let Some(px) = val else {
        return;
    };
    let edges = target.get_or_insert(Edges::default());
    match side {
        0 => edges.top = px,
        1 => edges.right = px,
        2 => edges.bottom = px,
        _ => edges.left = px,
    }
}

fn parse_aspect_ratio(val: &str) -> Option<f32> {
    if let Some((a, b)) = val.split_once('/') {
        let num = parse_f32(a)?;
        let den = parse_f32(b)?;
        if den.abs() > 1e-6 {
            return Some(num / den);
        }
        return None;
    }
    parse_f32(val)
}

fn parse_box_shadows(val: &str, vars: &BTreeMap<String, String>) -> Vec<ShadowSpec> {
    if val.trim().eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in split_top_level_commas(val) {
        let parts = split_css_values(item);
        let mut nums = Vec::new();
        let mut color = None;
        for p in parts {
            if p.eq_ignore_ascii_case("inset") {
                continue;
            }
            if let Some(px) = parse_px(p) {
                nums.push(px);
            } else if let Some(c) = parse_color_value(p, vars) {
                color = Some(c);
            }
        }
        if nums.len() >= 2 {
            out.push(ShadowSpec {
                offset_x: nums[0],
                offset_y: nums[1],
                blur_radius: nums.get(2).copied().unwrap_or(0.0),
                spread_radius: nums.get(3).copied().unwrap_or(0.0),
                color,
            });
        }
    }
    out
}

fn parse_backdrop_blur(val: &str) -> Option<f32> {
    let idx = find_ascii_ci(val, "blur(")?;
    let rest = &val[idx + 5..];
    let end = find_matching_paren(rest)?;
    parse_px(&rest[..end])
}

fn parse_transitions(val: &str) -> Vec<TransitionSpec> {
    if val.trim().eq_ignore_ascii_case("none") {
        return Vec::new();
    }
    let mut out = Vec::new();
    for item in split_top_level_commas(val) {
        let parts = split_css_values(item);
        if parts.is_empty() {
            continue;
        }
        let mut property = "all".to_owned();
        let mut duration_ms = 0.0f32;
        let mut delay_ms = 0.0f32;
        let mut timing_function = "ease".to_owned();
        let mut time_count = 0usize;
        for (i, p) in parts.iter().enumerate() {
            if let Some(ms) = parse_duration_ms(p) {
                if time_count == 0 {
                    duration_ms = ms;
                } else {
                    delay_ms = ms;
                }
                time_count += 1;
            } else if is_timing_function(p) {
                timing_function = (*p).to_owned();
            } else if i == 0 || property == "all" {
                property = (*p).to_owned();
            }
        }
        out.push(TransitionSpec {
            property,
            duration_ms,
            delay_ms,
            timing_function,
        });
    }
    out
}

fn parse_animation_shorthand(val: &str, effect: &mut EffectPatch) {
    if val.trim().eq_ignore_ascii_case("none") {
        return;
    }
    let parts = split_css_values(val);
    let mut saw_duration = false;
    for p in parts {
        if !saw_duration {
            if let Some(ms) = parse_duration_ms(p) {
                effect.animation_duration_ms = Some(ms);
                saw_duration = true;
                continue;
            }
        } else if parse_duration_ms(p).is_some() {
            continue;
        }
        if is_timing_function(p) {
            continue;
        }
        if let Some(iters) = parse_iteration_count(p) {
            effect.animation_iterations = Some(iters);
            continue;
        }
        let lower = p.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "normal" | "reverse" | "alternate" | "alternate-reverse" | "forwards" | "backwards" | "both" | "running" | "paused"
        ) {
            continue;
        }
        if effect.animation_name.is_none() {
            effect.animation_name = Some(p.to_owned());
        }
    }
}

fn is_timing_function(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    matches!(lower.as_str(), "ease" | "ease-in" | "ease-out" | "ease-in-out" | "linear" | "step-start" | "step-end")
        || lower.starts_with("cubic-bezier(")
        || lower.starts_with("steps(")
}

fn parse_iteration_count(s: &str) -> Option<f32> {
    let lower = s.trim().to_ascii_lowercase();
    if lower == "infinite" {
        Some(INFINITE_ITERATIONS)
    } else {
        lower.parse::<f32>().ok().filter(|v| *v >= 0.0)
    }
}

fn parse_duration_ms(s: &str) -> Option<f32> {
    let lower = s.trim().to_ascii_lowercase();
    if let Some(ms) = lower.strip_suffix("ms") {
        return ms.trim().parse::<f32>().ok();
    }
    if let Some(sec) = lower.strip_suffix('s') {
        return sec.trim().parse::<f32>().ok().map(|v| v * 1000.0);
    }
    None
}

fn parse_font_weight(s: &str) -> Option<u16> {
    match s.trim().to_ascii_lowercase().as_str() {
        "normal" => Some(400),
        "bold" => Some(700),
        "lighter" => Some(300),
        "bolder" => Some(800),
        other => other.parse::<u16>().ok().map(|w| w.clamp(100, 900)),
    }
}

pub fn parse_px(s: &str) -> Option<f32> {
    let lower = s.trim().to_ascii_lowercase();
    if lower == "0" {
        return Some(0.0);
    }
    if let Some(v) = lower.strip_suffix("px") {
        return v.trim().parse::<f32>().ok();
    }
    if let Some(v) = lower.strip_suffix("rem") {
        return v.trim().parse::<f32>().ok().map(|n| n * 16.0);
    }
    if let Some(v) = lower.strip_suffix("em") {
        return v.trim().parse::<f32>().ok().map(|n| n * 16.0);
    }
    lower.parse::<f32>().ok()
}

fn parse_f32(s: &str) -> Option<f32> {
    let trimmed = s.trim();
    if let Some(p) = trimmed.strip_suffix('%') {
        return p.trim().parse::<f32>().ok().map(|v| v / 100.0);
    }
    trimmed.parse::<f32>().ok()
}

pub fn extract_url_arg(input: &str) -> Option<String> {
    let idx = find_ascii_ci(input, "url(")?;
    let rest = &input[idx + 4..];
    let end = find_matching_paren(rest)?;
    let raw = unquote(&rest[..end]);
    if raw.is_empty() { None } else { Some(raw) }
}

fn is_animated_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let path_part = lower.split('?').next().unwrap_or(&lower);
    path_part.ends_with(".gif") || path_part.ends_with(".webp") || lower.contains("image/gif")
}

fn find_ascii_ci(haystack: &str, needle: &str) -> Option<usize> {
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return None;
    }
    (0..=hb.len() - nb.len()).find(|&i| hb[i..i + nb.len()].eq_ignore_ascii_case(nb))
}

fn find_matching_paren(s: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut quote: Option<u8> = None;
    for (i, b) in s.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn split_first_top_level_comma(s: &str) -> (&str, Option<&str>) {
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    for (i, b) in s.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => return (&s[..i], Some(&s[i + 1..])),
            _ => {}
        }
    }
    (s, None)
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut start = 0usize;
    for (i, b) in s.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => quote = Some(b),
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

pub(crate) fn split_css_values(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut start: Option<usize> = None;
    for (i, b) in s.bytes().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'"' | b'\'' => {
                if start.is_none() {
                    start = Some(i);
                }
                quote = Some(b);
            }
            b'(' | b'[' => {
                if start.is_none() {
                    start = Some(i);
                }
                depth += 1;
            }
            b')' | b']' => {
                depth = depth.saturating_sub(1);
            }
            b' ' | b'\t' | b'\n' | b'\r' if depth == 0 => {
                if let Some(st) = start.take() {
                    out.push(&s[st..i]);
                }
            }
            _ => {
                if start.is_none() {
                    start = Some(i);
                }
            }
        }
    }
    if let Some(st) = start {
        out.push(&s[st..]);
    }
    out
}

fn rfind_top_level_ws(s: &str) -> Option<usize> {
    let mut depth = 0usize;
    let mut last = None;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = depth.saturating_sub(1),
            b' ' | b'\t' if depth == 0 => last = Some(i),
            _ => {}
        }
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merge_stylesheets_token_alias_last_write_wins_across_layers() {
        let mut theme = CompiledStylesheet {
            id: "theme".to_owned(),
            layer_order: LayerOrder::Theme,
            ..CompiledStylesheet::default()
        };
        theme
            .tokens
            .insert("--background-primary".to_owned(), "#111111".to_owned());
        theme
            .tokens
            .insert("--brand-500".to_owned(), "#5865f2".to_owned());
        theme
            .tokens
            .insert("--text-normal".to_owned(), "#dcddde".to_owned());

        let mut plugin = CompiledStylesheet {
            id: "plugin".to_owned(),
            layer_order: LayerOrder::Plugin,
            ..CompiledStylesheet::default()
        };
        plugin
            .tokens
            .insert("--bg-primary".to_owned(), "#222222".to_owned());
        plugin
            .tokens
            .insert("--brand-experiment".to_owned(), "#4752c4".to_owned());

        let mut user = CompiledStylesheet {
            id: "user".to_owned(),
            layer_order: LayerOrder::User,
            ..CompiledStylesheet::default()
        };
        user.tokens
            .insert("--brand-primary".to_owned(), "#3366ff".to_owned());
        user.tokens
            .insert("--text-primary".to_owned(), "#ffffff".to_owned());

        // Pass sheets out of layer order to verify layer sorting + last-write-wins
        let merged = merge_stylesheets(&[user, theme, plugin], "merged");

        let expected: Vec<(&str, &str)> = vec![
            ("--bg-primary", "#222222"),
            ("--brand-primary", "#3366ff"),
            ("--text-primary", "#ffffff"),
        ];
        let actual: Vec<(&str, &str)> = merged
            .tokens
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(actual, expected);
    }

    #[test]
    fn merge_stylesheets_token_alias_last_write_wins_within_single_sheet() {
        let mut sheet = CompiledStylesheet {
            id: "single".to_owned(),
            layer_order: LayerOrder::User,
            ..CompiledStylesheet::default()
        };
        // BTreeMap iterates in sorted key order:
        // "--background-primary" < "--bg-primary" -> "--bg-primary" wins
        sheet
            .tokens
            .insert("--background-primary".to_owned(), "#101010".to_owned());
        sheet
            .tokens
            .insert("--bg-primary".to_owned(), "#202020".to_owned());
        // "--bg-channel-textarea" < "--bg-input" < "--channeltextarea-background"
        sheet
            .tokens
            .insert("--bg-channel-textarea".to_owned(), "#010101".to_owned());
        sheet
            .tokens
            .insert("--bg-input".to_owned(), "#020202".to_owned());
        sheet.tokens.insert(
            "--channeltextarea-background".to_owned(),
            "#030303".to_owned(),
        );
        // Distinct non-aliased tokens remain sorted
        sheet
            .tokens
            .insert("--z-custom".to_owned(), "10px".to_owned());
        sheet
            .tokens
            .insert("--a-custom".to_owned(), "4px".to_owned());

        let merged = merge_stylesheets(&[sheet], "single-merged");

        let expected: Vec<(&str, &str)> = vec![
            ("--a-custom", "4px"),
            ("--bg-primary", "#202020"),
            ("--channeltextarea-background", "#030303"),
            ("--z-custom", "10px"),
        ];
        let actual: Vec<(&str, &str)> = merged
            .tokens
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(actual, expected);
    }

    fn build_chained_root_css(num_vars: usize, depth: usize, num_rules: usize) -> String {
        assert!(depth >= 1);
        let mut css = String::with_capacity(num_vars * 48 + num_rules * 96);
        css.push_str(":root {\n");
        let chains = num_vars / depth;
        let mut leaves = Vec::with_capacity(chains);
        for c in 0..chains {
            let base = format!("--c{c}-d0");
            let r = ((c * 37) % 256) as u8;
            let g = ((c * 73) % 256) as u8;
            let b = ((c * 109) % 256) as u8;
            css.push_str(&format!("  {base}: #{r:02x}{g:02x}{b:02x};\n"));
            for d in 1..depth {
                css.push_str(&format!("  --c{c}-d{d}: var(--c{c}-d{});\n", d - 1));
            }
            leaves.push(format!("--c{c}-d{}", depth - 1));
        }
        // Pad any remainder variables if num_vars is not a multiple of depth.
        for extra in (chains * depth)..num_vars {
            css.push_str(&format!("  --extra-{extra}: #abcdef;\n"));
        }
        css.push_str("}\n");

        for r in 0..num_rules {
            let v1 = &leaves[r % leaves.len()];
            let v2 = &leaves[(r + 1) % leaves.len()];
            let v3 = &leaves[(r + 2) % leaves.len()];
            css.push_str(&format!(
                "#rule-{r} {{ color: var({v1}); background-color: var({v2}); border-color: var({v3}); padding: {}px; }}\n",
                (r % 16) + 2
            ));
        }
        css
    }

    fn measure_compile_hops(ast: &StylesheetAst) -> (CompiledStylesheet, usize) {
        VAR_RESOLUTION_HOPS.with(|h| h.set(0));
        let sheet = compile_ast(ast, &CompileOptions::default());
        let hops = VAR_RESOLUTION_HOPS.with(|h| h.get());
        (sheet, hops)
    }

    #[test]
    fn pre_resolved_root_vars_avoid_transitive_reexpansion_on_local_none_rules() {
        let css_d1 = build_chained_root_css(320, 1, 1000);
        let css_d8 = build_chained_root_css(320, 8, 1000);
        let ast_d1 = parse_stylesheet_with_options(&css_d1, ParseOptions::default());
        let ast_d8 = parse_stylesheet_with_options(&css_d8, ParseOptions::default());

        let (sheet_d1, hops_d1) = measure_compile_hops(&ast_d1);
        let (sheet_d8, hops_d8) = measure_compile_hops(&ast_d8);

        assert_eq!(sheet_d1.rules.len(), 1000);
        assert_eq!(sheet_d8.rules.len(), 1000);
        assert_eq!(sheet_d1.tokens.len(), 320);
        assert_eq!(sheet_d8.tokens.len(), 320);
        assert!(sheet_d1.diagnostics.is_empty());
        assert!(sheet_d8.diagnostics.is_empty());

        // Verify depth-8 resolved color matches depth-1 color for chain 0.
        assert_eq!(
            sheet_d8.rules[0].visual.text_color,
            Some(ColorValue::Rgba(0, 0, 0, 255))
        );
        assert_eq!(
            sheet_d8.rules[1].visual.text_color,
            Some(ColorValue::Rgba(37, 73, 109, 255))
        );

        // Regression guard:
        // At depth 1: 0 root var hops + 3,000 declaration lookups = 3,000 hops.
        // At depth 8: 280 memoized root var hops + 3,000 direct declaration lookups = 3,280 hops.
        // If local: None reverted to per-declaration transitive expansion, depth 8 would perform
        // 3,000 * 8 = 24,000+ hops and fail this assertion.
        assert_eq!(hops_d1, 3000, "expected 3,000 direct lookups at depth 1");
        assert!(
            hops_d8 <= hops_d1 + 320,
            "local: None rules re-expanded transitive :root chains: depth-1 hops={hops_d1}, depth-8 hops={hops_d8}"
        );
    }

    #[test]
    fn pre_resolved_root_vars_cow_borrowed_on_literals_and_single_var() {
        let mut vars = BTreeMap::new();
        vars.insert("--base".to_owned(), "#112233".to_owned());
        vars.insert("--alias".to_owned(), "var(--base)".to_owned());
        let mut diags = Vec::new();
        let (resolved, tokens) = ResolvedRootVars::build(&vars, &mut diags);
        assert!(diags.is_empty());
        assert_eq!(tokens.get("--alias").map(String::as_str), Some("#112233"));

        let literal = resolve_vars_from_resolved_root("12px", &resolved, &mut diags, 1);
        assert!(matches!(literal, Cow::Borrowed("12px")));

        let single_var =
            resolve_vars_from_resolved_root("var(--alias)", &resolved, &mut diags, 2);
        assert!(matches!(single_var, Cow::Borrowed("#112233")));

        let composed =
            resolve_vars_from_resolved_root("1px solid var(--alias)", &resolved, &mut diags, 3);
        assert_eq!(composed.as_ref(), "1px solid #112233");
        assert!(diags.is_empty());
    }

    #[test]
    fn pre_resolved_root_vars_fallbacks_cycles_and_local_shadowing_semantics() {
        let css = r#"
:root {
    --d0: #102030;
    --d1: var(--d0);
    --d2: var(--d1);
    --d3: var(--d2);
    --d4: var(--d3);
    --d5: var(--d4);
    --d6: var(--d5);
    --d7: var(--d6);
    --d8: var(--d7);
    --accent: #aa0000;
    --derived: var(--accent);
    --cyc-a: var(--cyc-b);
    --cyc-b: var(--cyc-a);
    --cyc-ref: var(--cyc-a);
    --cross-a: var(--cross-b);
    font-family: var(--font-missing, "Inter");
}

#chain {
    color: var(--d8);
    background-color: var(--missing, var(--d8));
    border-color: var(--missing-literal, #445566);
}

#cyclic-user {
    color: var(--cyc-ref);
}

#local-shadow {
    --accent: #00bb00;
    color: var(--derived);
}

#cross-cycle {
    --cross-b: var(--cross-a);
    color: var(--cross-a);
}
"#;
        let sheet = compile_stylesheet(css);
        assert_eq!(sheet.tokens.get("--d8").map(String::as_str), Some("#102030"));
        assert_eq!(sheet.root_font.as_deref(), Some("\"Inter\""));
        assert_eq!(sheet.rules.len(), 5);
        assert_eq!(sheet.rules[0].visual.font_family.as_deref(), Some("Inter"));

        // #chain (local: None) resolves depth-8 chain and both fallbacks.
        assert_eq!(
            sheet.rules[1].visual.text_color,
            Some(ColorValue::Rgba(0x10, 0x20, 0x30, 0xFF))
        );
        assert_eq!(
            sheet.rules[1].visual.background,
            Some(ColorValue::Rgba(0x10, 0x20, 0x30, 0xFF))
        );
        assert_eq!(
            sheet.rules[1].visual.border_color,
            Some(ColorValue::Rgba(0x44, 0x55, 0x66, 0xFF))
        );

        // #cyclic-user (local: None) emits cycle warning at its declaration line and preserves original text.
        assert!(
            sheet
                .diagnostics
                .iter()
                .any(|d| d.line > 0 && d.severity == "warning" && d.message.contains("cycle")),
            "expected cycle warning diagnostic at decl.line for #cyclic-user, got {:?}",
            sheet.diagnostics
        );
        // Preserving original text `var(--cyc-ref)` parses as ColorValue::Token("--cyc-ref"), matching prior resolve_vars behavior.
        assert_eq!(
            sheet.rules[2].visual.text_color,
            Some(ColorValue::Token("--cyc-ref".to_owned()))
        );

        // #local-shadow (local: Some) shadows --accent through --derived.
        assert_eq!(
            sheet.rules[3].visual.text_color,
            Some(ColorValue::Rgba(0x00, 0xBB, 0x00, 0xFF))
        );

        // #cross-cycle (local: Some) detects mutual cycle across :root and local scope.
        assert!(
            sheet
                .diagnostics
                .iter()
                .any(|d| d.message.contains("cycle") && d.message.contains("--cross-")),
            "expected cross-scope cycle diagnostic, got {:?}",
            sheet.diagnostics
        );
    }
}
