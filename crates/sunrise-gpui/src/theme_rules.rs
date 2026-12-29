use sunrise_abi::css::{
    CompiledRule, CompiledSelector, CompiledStylesheet, DisplayValue, LengthValue,
    SelectorPredicate, SymbolInterner, TaffyPatch, VisualStylePatch,
};
use sunrise_css::ID_CONTAINS_ATTR_KEY;

use crate::dom_mutations::{ElementSelector, GuiMutationOp, GuiMutationRule};

pub(crate) const THEME_RULES: &str = "sunrise-themes";

pub(crate) fn theme_rules(sheet: &CompiledStylesheet) -> Vec<GuiMutationRule> {
    let rules = sheet.rules.iter().zip(i32::MIN..);
    rules
        .filter_map(|(rule, priority)| {
            Some(GuiMutationRule {
                rule_id: rule.id.to_string(),
                plugin_id: THEME_RULES.to_owned(),
                selector: selector_of(&rule.selector, &sheet.interner)?,
                op: change_of(rule)?,
                priority,
                enabled: true,
            })
        })
        .collect()
}

fn selector_of(selector: &CompiledSelector, names: &SymbolInterner) -> Option<ElementSelector> {
    if !selector.chain.is_empty() {
        return None;
    }
    let name = |id: u32| names.resolve(id).filter(|name| !name.is_empty()).map(str::to_owned);
    match &selector.head.predicates[..] {
        [SelectorPredicate::IdExact(id)] => name(*id).map(ElementSelector::Exact),
        [SelectorPredicate::IdPrefix(id)] => name(*id).map(ElementSelector::Prefix),
        [SelectorPredicate::IdSuffix(id)] => name(*id).map(ElementSelector::Suffix),
        [SelectorPredicate::DataAttr { key, value: Some(id) }]
            if names.resolve(*key) == Some(ID_CONTAINS_ATTR_KEY) =>
        {
            name(*id).map(ElementSelector::Contains)
        }
        _ => None,
    }
}

fn change_of(rule: &CompiledRule) -> Option<GuiMutationOp> {
    let CompiledRule { taffy, visual, .. } = rule;
    if taffy.display == Some(DisplayValue::None) {
        return Some(GuiMutationOp::Hide);
    }
    let length = |value: Option<LengthValue>| {
        value.filter(|value| !matches!(value, LengthValue::Calc { .. }))
    };
    let sides = |sides: Option<[Option<LengthValue>; 4]>| {
        sides.map(|sides| sides.map(length)).filter(|sides| sides.iter().any(Option::is_some))
    };
    let taffy = TaffyPatch {
        gap_x: length(taffy.gap_x),
        gap_y: length(taffy.gap_y),
        width: length(taffy.width),
        height: length(taffy.height),
        min_width: length(taffy.min_width),
        min_height: length(taffy.min_height),
        max_width: length(taffy.max_width),
        max_height: length(taffy.max_height),
        padding: sides(taffy.padding),
        margin: sides(taffy.margin),
        ..TaffyPatch::default()
    };
    let visual = VisualStylePatch {
        background: visual.background.clone(),
        border_color: visual.border_color.clone(),
        border_widths: visual.border_widths,
        corner_radii: visual.corner_radii,
        opacity: visual.opacity,
        ..VisualStylePatch::default()
    };
    (!taffy.is_empty() || !visual.is_empty()).then_some(GuiMutationOp::Restyle { taffy, visual })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules(css: &str) -> Vec<GuiMutationRule> {
        theme_rules(&sunrise_css::compile_stylesheet(css))
    }

    #[test]
    fn names_with_something_that_works_become_rules() {
        let css = r##"
            #channel-header { width: 10px; order: 3; }
            [id^="message-"] { padding: 4px 8px; }
            [id$="-shop-row"] { display: none; }
            [id*="avatar"] { border-radius: 4px; }"##;
        let found: Vec<String> =
            rules(css).iter().map(|rule| rule.selector.canonical_text()).collect();
        assert_eq!(
            found,
            [
                "#channel-header",
                "[id^=\"message-\"]",
                "[id$=\"-shop-row\"]",
                "[id*=\"avatar\"]",
            ]
        );
        assert!(matches!(rules(css)[2].op, GuiMutationOp::Hide));
        let GuiMutationOp::Restyle { taffy, .. } = &rules(css)[0].op else {
            panic!("a size is a new style");
        };
        assert_eq!(taffy.width, Some(LengthValue::Px(10.0)));
        assert_eq!(taffy.order, None);
    }

    #[test]
    fn what_cannot_be_checked_is_left_out() {
        for css in [
            ".chat { width: 1px; }",
            "#channels:hover { width: 1px; }",
            "#sidebar-nav > #channels { width: 1px; }",
            "#sidebar-nav #channels { width: 1px; }",
            "view(chat) { width: 1px; }",
            "* { width: 1px; }",
            "#channels { order: 1; transition: opacity 1s; }",
            "#channels { width: calc(100% - 48px); }",
        ] {
            assert!(rules(css).is_empty(), "{css}");
        }
    }

    #[test]
    fn plugins_change_what_a_theme_set() {
        let last = rules("#a { width: 1px; } #b { width: 1px; }").pop().expect("two rules");
        assert!(last.priority < 0);
    }
}
