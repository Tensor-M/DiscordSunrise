use std::collections::BTreeMap;

use sunrise_abi::css::{LengthValue, ThemeImportDiagnostic};

use crate::compiler::{
    compile_declarations, is_root_selector, parse_length, resolve_vars, split_css_values,
};
use crate::parser::{
    AstItem, DeclarationAst, PredicateAst, RuleAst, SelectorAst, StylesheetAst,
};

const WORKING: &[&str] = &[
    "display",
    "opacity",
    "width",
    "height",
    "min-width",
    "min-height",
    "max-width",
    "max-height",
    "gap",
    "row-gap",
    "column-gap",
    "padding",
    "padding-top",
    "padding-right",
    "padding-bottom",
    "padding-left",
    "margin",
    "margin-top",
    "margin-right",
    "margin-bottom",
    "margin-left",
    "background",
    "background-color",
    "border",
    "border-color",
    "border-width",
    "border-top",
    "border-right",
    "border-bottom",
    "border-left",
    "border-top-width",
    "border-right-width",
    "border-bottom-width",
    "border-left-width",
    "border-radius",
    "border-top-left-radius",
    "border-top-right-radius",
    "border-bottom-right-radius",
    "border-bottom-left-radius",
];

fn note(line: usize, message: impl Into<String>) -> ThemeImportDiagnostic {
    ThemeImportDiagnostic { line, severity: "warning".to_owned(), message: message.into() }
}

pub fn what_does_nothing(
    ast: &StylesheetAst,
    vars: &BTreeMap<String, String>,
) -> Vec<ThemeImportDiagnostic> {
    let mut found = Vec::new();
    for item in &ast.items {
        match item {
            AstItem::Rule(rule) => check_rule(rule, vars, &mut found),
            AstItem::Keyframes(it) => found.push(note(it.line, "Animations do not work yet")),
            AstItem::Wallpaper(_) | AstItem::FontFace(_) => {}
        }
    }
    found
}

pub fn page_variables(ast: &StylesheetAst) -> Vec<&DeclarationAst> {
    rules(ast)
        .filter(|rule| rule.selectors.iter().any(is_root_selector))
        .flat_map(|rule| &rule.declarations)
        .filter(|decl| decl.name.starts_with("--"))
        .collect()
}

pub fn is_variable_used(ast: &StylesheetAst, name: &str) -> bool {
    rules(ast).flat_map(|rule| &rule.declarations).any(|decl| {
        decl.value.match_indices(name).any(|(at, _)| {
            decl.value[..at].trim_end().ends_with('(')
                && !decl.value[at + name.len()..].starts_with(is_name_character)
        })
    })
}

fn rules(ast: &StylesheetAst) -> impl Iterator<Item = &RuleAst> {
    ast.items.iter().filter_map(|item| match item {
        AstItem::Rule(rule) => Some(rule),
        _ => None,
    })
}

fn is_name_character(c: char) -> bool {
    c.is_alphanumeric() || c == '-' || c == '_'
}

fn check_rule(
    rule: &RuleAst,
    vars: &BTreeMap<String, String>,
    found: &mut Vec<ThemeImportDiagnostic>,
) {
    let styles = || rule.declarations.iter().filter(|decl| !decl.name.starts_with("--"));
    if rule.selectors.iter().any(is_root_selector) {
        found.extend(styles().filter(|decl| decl.name != "font-family").map(|decl| {
            let message = format!("\"{}\" does nothing here, set a color variable instead", decl.name);
            note(decl.line, message)
        }));
        return;
    }
    let before = found.len();
    found.extend(rule.selectors.iter().filter_map(why_not));
    if found.len() - before < rule.selectors.len() {
        let mut vars = vars.clone();
        let own = rule.declarations.iter().filter(|decl| decl.name.starts_with("--"));
        vars.extend(own.map(|decl| (decl.name.clone(), decl.value.clone())));
        found.extend(styles().filter(|decl| !does_work(decl, &vars)).map(|decl| {
            let DeclarationAst { name, value, .. } = decl;
            note(decl.line, format!("\"{name}: {value}\" does nothing"))
        }));
    }
}

fn why_not(selector: &SelectorAst) -> Option<ThemeImportDiagnostic> {
    use PredicateAst::{IdContains, IdExact, IdPrefix, IdSuffix};
    let is_name = matches!(
        &selector.head.predicates[..],
        [IdExact(_) | IdPrefix(_) | IdSuffix(_) | IdContains(_)]
    );
    (!is_name || !selector.chain.is_empty()).then(|| {
        let message =
            format!("\"{}\" does nothing, only single names like #title-bar work", selector.raw);
        note(selector.line, message)
    })
}

fn does_work(decl: &DeclarationAst, vars: &BTreeMap<String, String>) -> bool {
    if !WORKING.contains(&decl.name.as_str()) {
        return false;
    }
    let value = resolve_vars(&decl.value, vars, &mut Vec::new(), decl.line);
    if decl.name == "display" {
        return value.trim().eq_ignore_ascii_case("none");
    }
    let is_mixed = |part: &&str| matches!(parse_length(part), Some(LengthValue::Calc { .. }));
    if split_css_values(&value).iter().any(is_mixed) {
        return false;
    }
    let (taffy, visual, _) =
        compile_declarations(std::slice::from_ref(decl), vars, &mut Vec::new());
    let is_kept = |sides: Option<[Option<LengthValue>; 4]>| {
        sides.is_none_or(|sides| sides.iter().any(Option::is_some))
    };
    (!taffy.is_empty() && is_kept(taffy.padding) && is_kept(taffy.margin)) || !visual.is_empty()
}
