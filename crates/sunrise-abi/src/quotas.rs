use std::collections::{BTreeMap, BTreeSet};

use crate::bridge::{BridgeError, PluginSettingDef};
use crate::css::CompiledStylesheet;
use crate::proto::{CommandChoiceValue, CommandDef, EndpointRuleSpec, KeybindDef};
use crate::store::Snowflake;
use crate::ui::{
    BindTarget, ChatbarButtonSpec, ColorValue, ExprValue, GuiMutationAction, GuiMutationRule,
    GuiSelector, PluginSettingsSectionSpec, StyleProps, UiNode, WidgetType,
};

// ---------------------------------------------------------------------------
// Metadata (`meta.set` / `set_meta` / `FastMetaStore`)
// ---------------------------------------------------------------------------

pub const MAX_META_KEY_LEN: usize = 128;
pub const MAX_META_VALUE_BYTES: usize = 16 * 1024;
pub const MAX_META_ENTRIES_PER_PLUGIN: usize = 1024;
pub const MAX_META_BYTES_PER_PLUGIN: usize = 512 * 1024;
pub const MAX_FAST_META_INTERNED_KEYS_PER_PLUGIN: usize = 256;
pub const MAX_FAST_META_INTERNED_KEYS_GLOBAL: usize = 16_384;
pub const MAX_FAST_META_INTERNED_PLUGINS_GLOBAL: usize = 1024;

// ---------------------------------------------------------------------------
// Settings Schema (`settings.registerSchema` / `register_settings_schema`)
// ---------------------------------------------------------------------------

pub const MAX_SETTINGS_SCHEMA_DEFS_PER_PLUGIN: usize = 128;
pub const MAX_SETTING_KEY_LEN: usize = 128;
pub const MAX_SETTING_LABEL_LEN: usize = 256;
pub const MAX_SETTING_DESCRIPTION_LEN: usize = 1024;
pub const MAX_SETTING_DEFAULT_JSON_BYTES: usize = 8 * 1024;
pub const MAX_SETTING_CHOICES_PER_DEF: usize = 128;
pub const MAX_SETTINGS_SCHEMA_BYTES_PER_PLUGIN: usize = 128 * 1024;
pub const MAX_SETTINGS_SCHEMA_RAW_JSON_BYTES: usize = 256 * 1024;

// ---------------------------------------------------------------------------
// GUI Mutations (`upsert_gui_mutation`)
// ---------------------------------------------------------------------------

pub const MAX_GUI_MUTATIONS_PER_PLUGIN: usize = 64;
pub const MAX_GUI_RULE_ID_LEN: usize = 128;
pub const MAX_GUI_SELECTOR_LEN: usize = 256;
pub const MAX_GUI_MUTATION_NODES_PER_RULE: usize = 256;
pub const MAX_GUI_MUTATION_RULE_BYTES: usize = 64 * 1024;
pub const MAX_GUI_MUTATIONS_BYTES_PER_PLUGIN: usize = 256 * 1024;

// ---------------------------------------------------------------------------
// Chatbar Buttons (`upsert_chatbar_button`)
// ---------------------------------------------------------------------------

pub const MAX_CHATBAR_BUTTONS_PER_PLUGIN: usize = 8;
pub const MAX_CHATBAR_BUTTON_ID_LEN: usize = 64;
pub const MAX_CHATBAR_BUTTON_TOOLTIP_LEN: usize = 256;
pub const MAX_CHATBAR_BUTTON_BYTES: usize = 2 * 1024;
pub const MAX_CHATBAR_BUTTONS_BYTES_PER_PLUGIN: usize = 16 * 1024;

// ---------------------------------------------------------------------------
// Settings Sections (`register_settings_section`)
// ---------------------------------------------------------------------------

pub const MAX_SETTINGS_SECTIONS_PER_PLUGIN: usize = 8;
pub const MAX_SETTINGS_SECTION_ID_LEN: usize = 128;
pub const MAX_SETTINGS_SECTION_NODES_PER_SECTION: usize = 256;
pub const MAX_SETTINGS_SECTION_BYTES: usize = 64 * 1024;
pub const MAX_SETTINGS_SECTIONS_BYTES_PER_PLUGIN: usize = 256 * 1024;

// ---------------------------------------------------------------------------
// Endpoint Rules (`upsert_endpoint_rule`)
// ---------------------------------------------------------------------------

pub const MAX_ENDPOINT_RULES_PER_PLUGIN: usize = 64;
pub const MAX_ENDPOINT_RULE_ID_LEN: usize = 128;
pub const MAX_ENDPOINT_RULE_METHOD_LEN: usize = 16;
pub const MAX_ENDPOINT_RULE_PATH_LEN: usize = 512;
pub const MAX_ENDPOINT_RULES_BYTES_PER_PLUGIN: usize = 32 * 1024;

// ---------------------------------------------------------------------------
// Stylesheets (`upsert_stylesheet` / `upsert_stylesheet_with_enabled`)
// ---------------------------------------------------------------------------

pub const MAX_STYLESHEETS_PER_PLUGIN: usize = 16;
pub const MAX_STYLESHEET_ID_LEN: usize = 128;
pub const MAX_STYLESHEET_SOURCE_BYTES: usize = 256 * 1024;
pub const MAX_STYLESHEET_RULES_PER_SHEET: usize = 2048;
pub const MAX_STYLESHEET_BYTES_PER_PLUGIN: usize = 512 * 1024;

// ---------------------------------------------------------------------------
// Keybinds (`register_keybind`)
// ---------------------------------------------------------------------------

pub const MAX_KEYBINDS_PER_PLUGIN: usize = 32;
pub const MAX_KEYBIND_ACTION_ID_LEN: usize = 128;
pub const MAX_KEYBIND_LABEL_LEN: usize = 256;
pub const MAX_KEYBIND_SHORTCUT_LEN: usize = 64;
pub const MAX_KEYBINDS_BYTES_PER_PLUGIN: usize = 16 * 1024;

// ---------------------------------------------------------------------------
// Commands (`register_command`)
// ---------------------------------------------------------------------------

pub const MAX_COMMANDS_PER_PLUGIN: usize = 32;
pub const MAX_COMMAND_NAME_LEN: usize = 64;
pub const MAX_COMMAND_DESCRIPTION_LEN: usize = 512;
pub const MAX_COMMAND_OPTIONS_PER_CMD: usize = 25;
pub const MAX_COMMANDS_BYTES_PER_PLUGIN: usize = 32 * 1024;

// ---------------------------------------------------------------------------
// Byte-estimation helpers
// ---------------------------------------------------------------------------

pub fn estimate_expr_value_bytes(value: &ExprValue) -> usize {
    match value {
        ExprValue::Null => 4,
        ExprValue::Bool(_) => 5,
        ExprValue::Int(_) | ExprValue::Float(_) => 8,
        ExprValue::Str(s) => s.len(),
    }
}

fn estimate_color_bytes(color: &Option<ColorValue>) -> usize {
    match color {
        Some(ColorValue::Rgba(..)) => 4,
        Some(ColorValue::Token(s)) => s.len(),
        None => 0,
    }
}

pub fn estimate_style_props_bytes(style: &StyleProps) -> usize {
    let mut total = 64usize;
    total = total.saturating_add(estimate_color_bytes(&style.bg));
    total = total.saturating_add(estimate_color_bytes(&style.fg));
    total = total.saturating_add(estimate_color_bytes(&style.border_color));
    if let Some(ref s) = style.align_items {
        total = total.saturating_add(s.len());
    }
    if let Some(ref s) = style.justify_content {
        total = total.saturating_add(s.len());
    }
    if let Some(ref s) = style.overflow {
        total = total.saturating_add(s.len());
    }
    if let Some(ref s) = style.cursor {
        total = total.saturating_add(s.len());
    }
    if let Some(ref hover) = style.hover {
        total = total.saturating_add(estimate_style_props_bytes(hover));
    }
    if let Some(ref focus) = style.focus {
        total = total.saturating_add(estimate_style_props_bytes(focus));
    }
    total
}

fn estimate_widget_type_bytes(widget: &WidgetType) -> usize {
    match widget {
        WidgetType::Box
        | WidgetType::Row
        | WidgetType::Column
        | WidgetType::ScrollView
        | WidgetType::Spacer
        | WidgetType::Divider
        | WidgetType::Toggle(_)
        | WidgetType::Slider { .. }
        | WidgetType::Spinner { .. }
        | WidgetType::Clock(_)
        | WidgetType::TimeBar { .. } => 16,
        WidgetType::Text(s)
        | WidgetType::Icon(s)
        | WidgetType::Badge(s)
        | WidgetType::Tooltip(s)
        | WidgetType::Markdown(s) => s.len(),
        WidgetType::Image { url, .. } => url.len(),
        WidgetType::Button { label, variant, .. } => label.len().saturating_add(variant.len()),
        WidgetType::Input {
            value, placeholder, ..
        } => value.len().saturating_add(placeholder.len()),
        WidgetType::Select { selected, options } => {
            let opts: usize = options
                .iter()
                .map(|(k, v)| k.len().saturating_add(v.len()))
                .sum();
            selected.len().saturating_add(opts)
        }
        WidgetType::CodeBlock { language, code } => language.len().saturating_add(code.len()),
        WidgetType::Checkbox { label, .. } | WidgetType::Progress { label, .. } => {
            label.as_ref().map_or(0, String::len)
        }
        WidgetType::Radio { value, label, .. } => {
            value.len().saturating_add(label.as_ref().map_or(0, String::len))
        }
        WidgetType::Tabs { active, items } => {
            let items_bytes: usize = items
                .iter()
                .map(|it| {
                    it.id
                        .len()
                        .saturating_add(it.label.len())
                        .saturating_add(it.badge.as_ref().map_or(0, String::len))
                })
                .sum();
            active.len().saturating_add(items_bytes)
        }
        WidgetType::Card {
            title, subtitle, ..
        } => title
            .as_ref()
            .map_or(0, String::len)
            .saturating_add(subtitle.as_ref().map_or(0, String::len)),
    }
}

pub fn estimate_ui_node_bytes(node: &UiNode) -> usize {
    let mut total = 64usize;
    total = total.saturating_add(estimate_widget_type_bytes(&node.widget_type));
    total = total.saturating_add(estimate_style_props_bytes(&node.style));
    for cls in &node.classes {
        total = total.saturating_add(cls.len());
    }
    total = total.saturating_add(node.children.len().saturating_mul(std::mem::size_of::<u32>()));
    if let Some(ref k) = node.key {
        total = total.saturating_add(k.len());
    }
    if let Some(ref t) = node.tooltip {
        total = total.saturating_add(t.len());
    }
    if let Some(ref bind) = node.bind {
        match bind {
            BindTarget::Setting { plugin_id, key } => {
                total = total.saturating_add(plugin_id.len()).saturating_add(key.len());
            }
            BindTarget::Local { surface_id, key } => {
                total = total.saturating_add(surface_id.len()).saturating_add(key.len());
            }
        }
    }
    total
}

pub fn estimate_ui_nodes_bytes(nodes: &[UiNode]) -> usize {
    nodes
        .iter()
        .fold(0usize, |acc, n| acc.saturating_add(estimate_ui_node_bytes(n)))
}

// ---------------------------------------------------------------------------
// Validation helpers
// ---------------------------------------------------------------------------

pub fn validate_meta_key(key: &str) -> Result<(), BridgeError> {
    if key.len() > MAX_META_KEY_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "meta key exceeds maximum length of {MAX_META_KEY_LEN} bytes (got {} bytes)",
            key.len()
        )));
    }
    Ok(())
}

pub fn validate_meta_entry(scope: &str, key: &str, value_json: &str) -> Result<usize, BridgeError> {
    if scope.len() > MAX_META_KEY_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "meta scope exceeds maximum length of {MAX_META_KEY_LEN} bytes (got {} bytes)",
            scope.len()
        )));
    }
    validate_meta_key(key)?;
    if value_json.len() > MAX_META_VALUE_BYTES {
        return Err(BridgeError::QuotaExceeded(format!(
            "meta value for key {key:?} exceeds maximum size of {MAX_META_VALUE_BYTES} bytes (got {} bytes)",
            value_json.len()
        )));
    }
    Ok(key.len().saturating_add(value_json.len()))
}

pub fn validate_settings_schema_raw_json(
    plugin_id: &str,
    raw_json: &str,
) -> Result<(), BridgeError> {
    if raw_json.len() > MAX_SETTINGS_SCHEMA_RAW_JSON_BYTES {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {plugin_id} settings schema payload exceeds maximum size of {MAX_SETTINGS_SCHEMA_RAW_JSON_BYTES} bytes (got {} bytes)",
            raw_json.len()
        )));
    }
    Ok(())
}

pub fn validate_settings_schema(
    plugin_id: &str,
    defs: &[PluginSettingDef],
) -> Result<usize, BridgeError> {
    if defs.len() > MAX_SETTINGS_SCHEMA_DEFS_PER_PLUGIN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {plugin_id} exceeded max settings schema definitions of {MAX_SETTINGS_SCHEMA_DEFS_PER_PLUGIN} (got {})",
            defs.len()
        )));
    }
    let mut total_bytes = 0usize;
    for def in defs {
        if def.key.len() > MAX_SETTING_KEY_LEN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} setting key exceeds maximum length of {MAX_SETTING_KEY_LEN} bytes (got {} bytes)",
                def.key.len()
            )));
        }
        if def.label.len() > MAX_SETTING_LABEL_LEN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} setting label for {:?} exceeds maximum length of {MAX_SETTING_LABEL_LEN} bytes (got {} bytes)",
                def.key,
                def.label.len()
            )));
        }
        if def.description.len() > MAX_SETTING_DESCRIPTION_LEN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} setting description for {:?} exceeds maximum length of {MAX_SETTING_DESCRIPTION_LEN} bytes (got {} bytes)",
                def.key,
                def.description.len()
            )));
        }
        if def.default_json.len() > MAX_SETTING_DEFAULT_JSON_BYTES {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} setting default_json for {:?} exceeds maximum size of {MAX_SETTING_DEFAULT_JSON_BYTES} bytes (got {} bytes)",
                def.key,
                def.default_json.len()
            )));
        }
        if def.choices.len() > MAX_SETTING_CHOICES_PER_DEF {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} setting choices for {:?} exceeded max count of {MAX_SETTING_CHOICES_PER_DEF} (got {})",
                def.key,
                def.choices.len()
            )));
        }
        let choices_bytes: usize = def
            .choices
            .iter()
            .map(|c| c.label.len().saturating_add(c.value.len()))
            .sum();
        let def_bytes = def
            .key
            .len()
            .saturating_add(def.label.len())
            .saturating_add(def.description.len())
            .saturating_add(def.default_json.len())
            .saturating_add(choices_bytes);
        total_bytes = total_bytes.saturating_add(def_bytes);
        if total_bytes > MAX_SETTINGS_SCHEMA_BYTES_PER_PLUGIN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} settings schema exceeded max byte quota of {MAX_SETTINGS_SCHEMA_BYTES_PER_PLUGIN} bytes"
            )));
        }
    }
    Ok(total_bytes)
}

fn selector_str(selector: &GuiSelector) -> &str {
    match selector {
        GuiSelector::Exact(s) | GuiSelector::Prefix(s) | GuiSelector::Contains(s) => s.as_str(),
    }
}

pub fn validate_gui_mutation_rule(rule: &GuiMutationRule) -> Result<usize, BridgeError> {
    if rule.rule_id.len() > MAX_GUI_RULE_ID_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} gui mutation rule_id exceeds maximum length of {MAX_GUI_RULE_ID_LEN} bytes (got {} bytes)",
            rule.plugin_id,
            rule.rule_id.len()
        )));
    }
    let sel = selector_str(&rule.selector);
    if sel.len() > MAX_GUI_SELECTOR_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} gui mutation selector exceeds maximum length of {MAX_GUI_SELECTOR_LEN} bytes (got {} bytes)",
            rule.plugin_id,
            sel.len()
        )));
    }
    let action_bytes = match &rule.action {
        GuiMutationAction::Prepend { nodes, .. }
        | GuiMutationAction::Append { nodes, .. }
        | GuiMutationAction::ReplaceChildren { nodes, .. } => {
            if nodes.len() > MAX_GUI_MUTATION_NODES_PER_RULE {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin {} gui mutation rule {:?} exceeded max node count of {MAX_GUI_MUTATION_NODES_PER_RULE} (got {})",
                    rule.plugin_id,
                    rule.rule_id,
                    nodes.len()
                )));
            }
            estimate_ui_nodes_bytes(nodes)
        }
        GuiMutationAction::InsertBefore { name, nodes, .. } => {
            if name.len() > MAX_GUI_SELECTOR_LEN {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin {} gui mutation insertBefore name exceeds maximum length of {MAX_GUI_SELECTOR_LEN} bytes",
                    rule.plugin_id
                )));
            }
            if nodes.len() > MAX_GUI_MUTATION_NODES_PER_RULE {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin {} gui mutation rule {:?} exceeded max node count of {MAX_GUI_MUTATION_NODES_PER_RULE} (got {})",
                    rule.plugin_id,
                    rule.rule_id,
                    nodes.len()
                )));
            }
            name.len().saturating_add(estimate_ui_nodes_bytes(nodes))
        }
        GuiMutationAction::RemoveChildren | GuiMutationAction::Hide => 16,
        GuiMutationAction::PatchStyle { style } => estimate_style_props_bytes(style),
    };
    let total = rule
        .rule_id
        .len()
        .saturating_add(sel.len())
        .saturating_add(action_bytes);
    if total > MAX_GUI_MUTATION_RULE_BYTES {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} gui mutation rule {:?} exceeds per-rule byte limit of {MAX_GUI_MUTATION_RULE_BYTES} bytes (got {total} bytes)",
            rule.plugin_id, rule.rule_id
        )));
    }
    Ok(total)
}

pub fn validate_chatbar_button_spec(spec: &ChatbarButtonSpec) -> Result<usize, BridgeError> {
    if spec.button_id.len() > MAX_CHATBAR_BUTTON_ID_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} chatbar button_id exceeds maximum length of {MAX_CHATBAR_BUTTON_ID_LEN} bytes (got {} bytes)",
            spec.plugin_id,
            spec.button_id.len()
        )));
    }
    if spec.tooltip.len() > MAX_CHATBAR_BUTTON_TOOLTIP_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} chatbar button tooltip exceeds maximum length of {MAX_CHATBAR_BUTTON_TOOLTIP_LEN} bytes (got {} bytes)",
            spec.plugin_id,
            spec.tooltip.len()
        )));
    }
    let total = spec
        .button_id
        .len()
        .saturating_add(spec.tooltip.len())
        .saturating_add(spec.svg_asset_path.as_ref().map_or(0, String::len))
        .saturating_add(spec.active_svg_asset_path.as_ref().map_or(0, String::len))
        .saturating_add(32);
    if total > MAX_CHATBAR_BUTTON_BYTES {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} chatbar button {:?} exceeds per-button byte limit of {MAX_CHATBAR_BUTTON_BYTES} bytes (got {total} bytes)",
            spec.plugin_id, spec.button_id
        )));
    }
    Ok(total)
}

pub fn validate_settings_section_spec(
    spec: &PluginSettingsSectionSpec,
) -> Result<usize, BridgeError> {
    if spec.section_id.len() > MAX_SETTINGS_SECTION_ID_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} settings section_id exceeds maximum length of {MAX_SETTINGS_SECTION_ID_LEN} bytes (got {} bytes)",
            spec.plugin_id,
            spec.section_id.len()
        )));
    }
    if spec.title.len() > MAX_SETTING_LABEL_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} settings section title exceeds maximum length of {MAX_SETTING_LABEL_LEN} bytes (got {} bytes)",
            spec.plugin_id,
            spec.title.len()
        )));
    }
    if spec.description.len() > MAX_SETTING_DESCRIPTION_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} settings section description exceeds maximum length of {MAX_SETTING_DESCRIPTION_LEN} bytes (got {} bytes)",
            spec.plugin_id,
            spec.description.len()
        )));
    }
    if spec.nodes.len() > MAX_SETTINGS_SECTION_NODES_PER_SECTION {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} settings section {:?} exceeded max node count of {MAX_SETTINGS_SECTION_NODES_PER_SECTION} (got {})",
            spec.plugin_id,
            spec.section_id,
            spec.nodes.len()
        )));
    }
    let total = spec
        .section_id
        .len()
        .saturating_add(spec.title.len())
        .saturating_add(spec.description.len())
        .saturating_add(estimate_ui_nodes_bytes(&spec.nodes));
    if total > MAX_SETTINGS_SECTION_BYTES {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} settings section {:?} exceeds per-section byte limit of {MAX_SETTINGS_SECTION_BYTES} bytes (got {total} bytes)",
            spec.plugin_id, spec.section_id
        )));
    }
    Ok(total)
}

pub fn validate_endpoint_rule_spec(spec: &EndpointRuleSpec) -> Result<usize, BridgeError> {
    if spec.rule_id.len() > MAX_ENDPOINT_RULE_ID_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} endpoint rule_id exceeds maximum length of {MAX_ENDPOINT_RULE_ID_LEN} bytes (got {} bytes)",
            spec.plugin_id,
            spec.rule_id.len()
        )));
    }
    if spec.method.len() > MAX_ENDPOINT_RULE_METHOD_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} endpoint rule method exceeds maximum length of {MAX_ENDPOINT_RULE_METHOD_LEN} bytes (got {} bytes)",
            spec.plugin_id,
            spec.method.len()
        )));
    }
    if spec.path_pattern.len() > MAX_ENDPOINT_RULE_PATH_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} endpoint rule path_pattern exceeds maximum length of {MAX_ENDPOINT_RULE_PATH_LEN} bytes (got {} bytes)",
            spec.plugin_id,
            spec.path_pattern.len()
        )));
    }
    Ok(spec
        .rule_id
        .len()
        .saturating_add(spec.method.len())
        .saturating_add(spec.path_pattern.len())
        .saturating_add(16))
}

pub fn extract_plugin_id_from_stylesheet_id(sheet_id: &str) -> Option<&str> {
    let rest = sheet_id.strip_prefix("plugin:")?;
    let (plugin_id, _) = rest.split_once(':')?;
    if plugin_id.is_empty() {
        None
    } else {
        Some(plugin_id)
    }
}

pub fn validate_stylesheet_source(style_id: &str, source: &str) -> Result<usize, BridgeError> {
    if style_id.len() > MAX_STYLESHEET_ID_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "stylesheet id exceeds maximum length of {MAX_STYLESHEET_ID_LEN} bytes (got {} bytes)",
            style_id.len()
        )));
    }
    if source.len() > MAX_STYLESHEET_SOURCE_BYTES {
        return Err(BridgeError::QuotaExceeded(format!(
            "stylesheet {style_id:?} exceeds maximum source size of {MAX_STYLESHEET_SOURCE_BYTES} bytes (got {} bytes)",
            source.len()
        )));
    }
    Ok(style_id.len().saturating_add(source.len()))
}

pub fn estimate_compiled_stylesheet_bytes(sheet: &CompiledStylesheet) -> usize {
    let mut total = sheet.id.len();
    for sym in &sheet.interner.symbols {
        total = total.saturating_add(sym.len());
    }
    for (k, v) in &sheet.tokens {
        total = total.saturating_add(k.len()).saturating_add(v.len());
    }
    if let Some(ref light) = sheet.light_tokens {
        for (k, v) in light {
            total = total.saturating_add(k.len()).saturating_add(v.len());
        }
    }
    if let Some(ref f) = sheet.root_font {
        total = total.saturating_add(f.len());
    }
    if let Some(ref wp) = sheet.wallpaper {
        total = total.saturating_add(wp.url_or_path.len());
    }
    for font in &sheet.fonts {
        total = total
            .saturating_add(font.family.len())
            .saturating_add(font.own_name.len())
            .saturating_add(font.ttf_bytes.len());
    }
    for (name, kf) in &sheet.keyframes {
        total = total
            .saturating_add(name.len())
            .saturating_add(kf.stops.len().saturating_mul(64));
    }
    total = total.saturating_add(sheet.rules.len().saturating_mul(128));
    for diag in &sheet.diagnostics {
        total = total
            .saturating_add(diag.severity.len())
            .saturating_add(diag.message.len());
    }
    total
}

pub fn validate_compiled_stylesheet(sheet: &CompiledStylesheet) -> Result<usize, BridgeError> {
    if sheet.id.len() > MAX_STYLESHEET_ID_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "stylesheet id exceeds maximum length of {MAX_STYLESHEET_ID_LEN} bytes (got {} bytes)",
            sheet.id.len()
        )));
    }
    if sheet.rules.len() > MAX_STYLESHEET_RULES_PER_SHEET {
        return Err(BridgeError::QuotaExceeded(format!(
            "stylesheet {:?} exceeded max rule count of {MAX_STYLESHEET_RULES_PER_SHEET} (got {})",
            sheet.id,
            sheet.rules.len()
        )));
    }
    let bytes = estimate_compiled_stylesheet_bytes(sheet);
    if bytes > MAX_STYLESHEET_SOURCE_BYTES {
        return Err(BridgeError::QuotaExceeded(format!(
            "stylesheet {:?} exceeds per-stylesheet byte limit of {MAX_STYLESHEET_SOURCE_BYTES} bytes (got {bytes} bytes)",
            sheet.id
        )));
    }
    Ok(bytes)
}

pub fn validate_keybind_def(kb: &KeybindDef) -> Result<usize, BridgeError> {
    if kb.action_id.len() > MAX_KEYBIND_ACTION_ID_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} keybind action_id exceeds maximum length of {MAX_KEYBIND_ACTION_ID_LEN} bytes (got {} bytes)",
            kb.plugin_id,
            kb.action_id.len()
        )));
    }
    if kb.label.len() > MAX_KEYBIND_LABEL_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} keybind label exceeds maximum length of {MAX_KEYBIND_LABEL_LEN} bytes (got {} bytes)",
            kb.plugin_id,
            kb.label.len()
        )));
    }
    if kb.shortcut.len() > MAX_KEYBIND_SHORTCUT_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} keybind shortcut exceeds maximum length of {MAX_KEYBIND_SHORTCUT_LEN} bytes (got {} bytes)",
            kb.plugin_id,
            kb.shortcut.len()
        )));
    }
    Ok(kb
        .action_id
        .len()
        .saturating_add(kb.label.len())
        .saturating_add(kb.shortcut.len())
        .saturating_add(16))
}

pub fn validate_command_def(cmd: &CommandDef) -> Result<usize, BridgeError> {
    let normalized_name = cmd.name.trim().trim_start_matches('/');
    if normalized_name.len() > MAX_COMMAND_NAME_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} command name exceeds maximum length of {MAX_COMMAND_NAME_LEN} bytes (got {} bytes)",
            cmd.plugin_id,
            normalized_name.len()
        )));
    }
    if cmd.description.len() > MAX_COMMAND_DESCRIPTION_LEN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} command description exceeds maximum length of {MAX_COMMAND_DESCRIPTION_LEN} bytes (got {} bytes)",
            cmd.plugin_id,
            cmd.description.len()
        )));
    }
    if cmd.options.len() > MAX_COMMAND_OPTIONS_PER_CMD {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} command {:?} exceeded max option count of {MAX_COMMAND_OPTIONS_PER_CMD} (got {})",
            cmd.plugin_id,
            cmd.name,
            cmd.options.len()
        )));
    }
    let mut total = normalized_name
        .len()
        .saturating_add(cmd.description.len())
        .saturating_add(32);
    for opt in &cmd.options {
        if opt.name.len() > MAX_COMMAND_NAME_LEN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {} command option name exceeds maximum length of {MAX_COMMAND_NAME_LEN} bytes",
                cmd.plugin_id
            )));
        }
        if opt.description.len() > MAX_COMMAND_DESCRIPTION_LEN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {} command option description exceeds maximum length of {MAX_COMMAND_DESCRIPTION_LEN} bytes",
                cmd.plugin_id
            )));
        }
        total = total
            .saturating_add(opt.name.len())
            .saturating_add(opt.description.len());
        for choice in &opt.choices {
            total = total.saturating_add(choice.name.len());
            if let CommandChoiceValue::String(ref s) = choice.value {
                total = total.saturating_add(s.len());
            }
        }
    }
    if total > MAX_COMMANDS_BYTES_PER_PLUGIN {
        return Err(BridgeError::QuotaExceeded(format!(
            "plugin {} command {:?} exceeds byte quota of {MAX_COMMANDS_BYTES_PER_PLUGIN} bytes (got {total} bytes)",
            cmd.plugin_id, cmd.name
        )));
    }
    Ok(total)
}

// ---------------------------------------------------------------------------
// Per-plugin quota trackers
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
struct PluginKeyedQuotaEntry {
    items: BTreeMap<String, usize>,
    total_bytes: usize,
}

/// Tracks per-plugin active entry count and total byte usage for a keyed registry API.
#[derive(Debug)]
pub struct PluginKeyedQuotaTracker {
    api_name: &'static str,
    max_entries: usize,
    max_bytes: usize,
    plugins: BTreeMap<String, PluginKeyedQuotaEntry>,
}

impl PluginKeyedQuotaTracker {
    pub fn new(api_name: &'static str, max_entries: usize, max_bytes: usize) -> Self {
        Self {
            api_name,
            max_entries,
            max_bytes,
            plugins: BTreeMap::new(),
        }
    }

    pub fn check_can_upsert(
        &self,
        plugin_id: &str,
        key: &str,
        item_bytes: usize,
    ) -> Result<(), BridgeError> {
        let Some(entry) = self.plugins.get(plugin_id) else {
            if item_bytes > self.max_bytes {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin {plugin_id} exceeded {} byte quota of {} bytes (got {item_bytes} bytes)",
                    self.api_name, self.max_bytes
                )));
            }
            if self.max_entries == 0 {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin {plugin_id} exceeded {} entry quota of 0",
                    self.api_name
                )));
            }
            return Ok(());
        };
        let old_bytes = entry.items.get(key).copied();
        if old_bytes.is_none() && entry.items.len() >= self.max_entries {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded max {} count of {}",
                self.api_name, self.max_entries
            )));
        }
        let next_bytes = entry
            .total_bytes
            .saturating_sub(old_bytes.unwrap_or(0))
            .saturating_add(item_bytes);
        if next_bytes > self.max_bytes {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded {} byte quota of {} bytes (would use {next_bytes} bytes)",
                self.api_name, self.max_bytes
            )));
        }
        Ok(())
    }

    /// Checks whether staging `(key, item_bytes)` on top of `staged` stays within quotas.
    ///
    /// When `cleared` is `true`, previously committed entries are ignored (staging clears first).
    pub fn check_staged_upsert<'a>(
        &self,
        plugin_id: &str,
        cleared: bool,
        removed_keys: impl IntoIterator<Item = &'a str>,
        staged_items: impl IntoIterator<Item = (&'a str, usize)>,
        key: &str,
        item_bytes: usize,
    ) -> Result<(), BridgeError> {
        let mut simulated: BTreeMap<&str, usize> = if cleared {
            BTreeMap::new()
        } else {
            self.plugins
                .get(plugin_id)
                .map(|e| e.items.iter().map(|(k, &v)| (k.as_str(), v)).collect())
                .unwrap_or_default()
        };
        for rem in removed_keys {
            simulated.remove(rem);
        }
        for (k, bytes) in staged_items {
            simulated.insert(k, bytes);
        }
        let old_bytes = simulated.get(key).copied();
        if old_bytes.is_none() && simulated.len() >= self.max_entries {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded max {} count of {}",
                self.api_name, self.max_entries
            )));
        }
        let current_bytes: usize = simulated
            .values()
            .fold(0usize, |acc, &v| acc.saturating_add(v));
        let next_bytes = current_bytes
            .saturating_sub(old_bytes.unwrap_or(0))
            .saturating_add(item_bytes);
        if next_bytes > self.max_bytes {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded {} byte quota of {} bytes (would use {next_bytes} bytes)",
                self.api_name, self.max_bytes
            )));
        }
        Ok(())
    }

    pub fn record_upsert(&mut self, plugin_id: &str, key: String, item_bytes: usize) {
        let entry = self.plugins.entry(plugin_id.to_owned()).or_default();
        if let Some(old) = entry.items.insert(key, item_bytes) {
            entry.total_bytes = entry.total_bytes.saturating_sub(old);
        }
        entry.total_bytes = entry.total_bytes.saturating_add(item_bytes);
    }

    pub fn record_remove(&mut self, plugin_id: &str, key: &str) {
        if let Some(entry) = self.plugins.get_mut(plugin_id) {
            if let Some(old) = entry.items.remove(key) {
                entry.total_bytes = entry.total_bytes.saturating_sub(old);
            }
            if entry.items.is_empty() {
                self.plugins.remove(plugin_id);
            }
        }
    }

    pub fn clear_plugin(&mut self, plugin_id: &str) {
        self.plugins.remove(plugin_id);
    }

    pub fn count(&self, plugin_id: &str) -> usize {
        self.plugins.get(plugin_id).map_or(0, |e| e.items.len())
    }

    pub fn total_bytes(&self, plugin_id: &str) -> usize {
        self.plugins.get(plugin_id).map_or(0, |e| e.total_bytes)
    }
}

#[derive(Debug, Default)]
struct PluginMetaQuotaEntry {
    items: BTreeMap<(Snowflake, String), usize>,
    total_bytes: usize,
}

/// Tracks per-plugin metadata entry count and byte usage across `(target_id, key)` pairs.
#[derive(Debug, Default)]
pub struct PluginMetaQuotaTracker {
    plugins: BTreeMap<String, PluginMetaQuotaEntry>,
}

impl PluginMetaQuotaTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check_can_set(
        &self,
        scope: &str,
        id: Snowflake,
        key: &str,
        value_json: &str,
    ) -> Result<usize, BridgeError> {
        let item_bytes = validate_meta_entry(scope, key, value_json)?;
        let Some(entry) = self.plugins.get(scope) else {
            if item_bytes > MAX_META_BYTES_PER_PLUGIN {
                return Err(BridgeError::QuotaExceeded(format!(
                    "plugin {scope} exceeded meta byte quota of {MAX_META_BYTES_PER_PLUGIN} bytes"
                )));
            }
            return Ok(item_bytes);
        };
        let lookup = (id, key.to_owned());
        let old_bytes = entry.items.get(&lookup).copied();
        if old_bytes.is_none() && entry.items.len() >= MAX_META_ENTRIES_PER_PLUGIN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {scope} exceeded max meta entry count of {MAX_META_ENTRIES_PER_PLUGIN}"
            )));
        }
        let next_bytes = entry
            .total_bytes
            .saturating_sub(old_bytes.unwrap_or(0))
            .saturating_add(item_bytes);
        if next_bytes > MAX_META_BYTES_PER_PLUGIN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {scope} exceeded meta byte quota of {MAX_META_BYTES_PER_PLUGIN} bytes (would use {next_bytes} bytes)"
            )));
        }
        Ok(item_bytes)
    }

    pub fn record_set(&mut self, scope: &str, id: Snowflake, key: String, item_bytes: usize) {
        let entry = self.plugins.entry(scope.to_owned()).or_default();
        if let Some(old) = entry.items.insert((id, key), item_bytes) {
            entry.total_bytes = entry.total_bytes.saturating_sub(old);
        }
        entry.total_bytes = entry.total_bytes.saturating_add(item_bytes);
    }

    pub fn record_remove(&mut self, scope: &str, id: Snowflake, key: &str) {
        if let Some(entry) = self.plugins.get_mut(scope) {
            if let Some(old) = entry.items.remove(&(id, key.to_owned())) {
                entry.total_bytes = entry.total_bytes.saturating_sub(old);
            }
            if entry.items.is_empty() {
                self.plugins.remove(scope);
            }
        }
    }

    pub fn clear_scope(&mut self, scope: &str) {
        self.plugins.remove(scope);
    }

    pub fn entry_count(&self, scope: &str) -> usize {
        self.plugins.get(scope).map_or(0, |e| e.items.len())
    }

    pub fn total_bytes(&self, scope: &str) -> usize {
        self.plugins.get(scope).map_or(0, |e| e.total_bytes)
    }
}

/// Aggregated per-plugin quota trackers for host mutation APIs.
#[derive(Debug)]
pub struct PluginApiQuotaSet {
    pub meta: PluginMetaQuotaTracker,
    pub gui_mutations: PluginKeyedQuotaTracker,
    pub chatbar_buttons: PluginKeyedQuotaTracker,
    pub settings_sections: PluginKeyedQuotaTracker,
    pub endpoint_rules: PluginKeyedQuotaTracker,
    pub stylesheets: PluginKeyedQuotaTracker,
    pub keybinds: PluginKeyedQuotaTracker,
    pub commands: PluginKeyedQuotaTracker,
}

impl Default for PluginApiQuotaSet {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginApiQuotaSet {
    pub fn new() -> Self {
        Self {
            meta: PluginMetaQuotaTracker::new(),
            gui_mutations: PluginKeyedQuotaTracker::new(
                "gui mutation",
                MAX_GUI_MUTATIONS_PER_PLUGIN,
                MAX_GUI_MUTATIONS_BYTES_PER_PLUGIN,
            ),
            chatbar_buttons: PluginKeyedQuotaTracker::new(
                "chatbar button",
                MAX_CHATBAR_BUTTONS_PER_PLUGIN,
                MAX_CHATBAR_BUTTONS_BYTES_PER_PLUGIN,
            ),
            settings_sections: PluginKeyedQuotaTracker::new(
                "settings section",
                MAX_SETTINGS_SECTIONS_PER_PLUGIN,
                MAX_SETTINGS_SECTIONS_BYTES_PER_PLUGIN,
            ),
            endpoint_rules: PluginKeyedQuotaTracker::new(
                "endpoint rule",
                MAX_ENDPOINT_RULES_PER_PLUGIN,
                MAX_ENDPOINT_RULES_BYTES_PER_PLUGIN,
            ),
            stylesheets: PluginKeyedQuotaTracker::new(
                "stylesheet",
                MAX_STYLESHEETS_PER_PLUGIN,
                MAX_STYLESHEET_BYTES_PER_PLUGIN,
            ),
            keybinds: PluginKeyedQuotaTracker::new(
                "keybind",
                MAX_KEYBINDS_PER_PLUGIN,
                MAX_KEYBINDS_BYTES_PER_PLUGIN,
            ),
            commands: PluginKeyedQuotaTracker::new(
                "command",
                MAX_COMMANDS_PER_PLUGIN,
                MAX_COMMANDS_BYTES_PER_PLUGIN,
            ),
        }
    }

    /// Clears all registry trackers that are unregistered when a plugin unloads.
    ///
    /// Note: `meta` is intentionally not cleared here unless the host also clears
    /// plugin metadata on unload, preventing reload-loop quota resets.
    pub fn clear_plugin_registries(&mut self, plugin_id: &str) {
        self.gui_mutations.clear_plugin(plugin_id);
        self.chatbar_buttons.clear_plugin(plugin_id);
        self.settings_sections.clear_plugin(plugin_id);
        self.endpoint_rules.clear_plugin(plugin_id);
        self.stylesheets.clear_plugin(plugin_id);
        self.keybinds.clear_plugin(plugin_id);
        self.commands.clear_plugin(plugin_id);
    }

    /// Returns the set of active non-Button keys from a validated settings schema.
    pub fn schema_value_keys(defs: &[PluginSettingDef]) -> BTreeSet<&str> {
        defs.iter()
            .filter(|d| d.option_type != crate::bridge::SettingOptionType::Button)
            .map(|d| d.key.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridge::{SettingOptionType, SettingSelectChoice};
    use crate::proto::{CommandOption, CommandOptionType, EndpointRuleAction};
    use crate::ui::ChatbarAnchor;

    #[test]
    fn meta_quota_enforces_key_len_value_size_count_and_bytes() {
        let long_key = "k".repeat(MAX_META_KEY_LEN + 1);
        assert!(matches!(
            validate_meta_entry("p", &long_key, "1"),
            Err(BridgeError::QuotaExceeded(_))
        ));

        let huge_val = "a".repeat(MAX_META_VALUE_BYTES + 1);
        assert!(matches!(
            validate_meta_entry("p", "k", &huge_val),
            Err(BridgeError::QuotaExceeded(_))
        ));

        let mut tracker = PluginMetaQuotaTracker::new();
        let payload = format!("\"{}\"", "A".repeat(4096));
        let mut accepted = 0usize;
        let mut hit_quota = false;
        for i in 1..=5000u64 {
            match tracker.check_can_set("zero-perm", i, "k", &payload) {
                Ok(bytes) => {
                    tracker.record_set("zero-perm", i, "k".to_owned(), bytes);
                    accepted += 1;
                }
                Err(BridgeError::QuotaExceeded(_)) => {
                    hit_quota = true;
                    break;
                }
                Err(other) => panic!("unexpected error: {other:?}"),
            }
        }
        assert!(hit_quota);
        assert!(accepted > 0 && accepted < 5000);
        assert!(tracker.total_bytes("zero-perm") <= MAX_META_BYTES_PER_PLUGIN);

        // Overwriting an existing entry with the same size succeeds even when near full.
        let bytes = tracker.check_can_set("zero-perm", 1, "k", &payload).unwrap();
        tracker.record_set("zero-perm", 1, "k".to_owned(), bytes);
        assert_eq!(tracker.entry_count("zero-perm"), accepted);

        // Removing frees both count and byte budget.
        tracker.record_remove("zero-perm", 1, "k");
        assert_eq!(tracker.entry_count("zero-perm"), accepted - 1);
    }

    #[test]
    fn settings_schema_quota_enforces_def_count_default_size_and_total_bytes() {
        let make_def = |i: usize, default_json: String| PluginSettingDef {
            key: format!("k{i}"),
            label: format!("Setting {i}"),
            description: String::new(),
            option_type: SettingOptionType::String,
            default_json,
            choices: Vec::new(),
            min: None,
            max: None,
            step: None,
            restart_needed: false,
        };

        let too_many: Vec<_> = (0..=MAX_SETTINGS_SCHEMA_DEFS_PER_PLUGIN)
            .map(|i| make_def(i, "\"x\"".to_owned()))
            .collect();
        assert!(matches!(
            validate_settings_schema("p", &too_many),
            Err(BridgeError::QuotaExceeded(_))
        ));

        let big_default = vec![make_def(0, format!("\"{}\"", "A".repeat(MAX_SETTING_DEFAULT_JSON_BYTES)))];
        assert!(matches!(
            validate_settings_schema("p", &big_default),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // 40 defs * 4 KiB = 160 KiB > 128 KiB total schema cap
        let over_total: Vec<_> = (0..40)
            .map(|i| make_def(i, format!("\"{}\"", "A".repeat(4096))))
            .collect();
        assert!(matches!(
            validate_settings_schema("p", &over_total),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Choices cap
        let mut with_many_choices = make_def(0, "\"a\"".to_owned());
        with_many_choices.choices = (0..=MAX_SETTING_CHOICES_PER_DEF)
            .map(|i| SettingSelectChoice {
                label: format!("L{i}"),
                value: format!("V{i}"),
            })
            .collect();
        assert!(matches!(
            validate_settings_schema("p", &[with_many_choices]),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Reasonable schema passes
        let ok_defs = vec![make_def(0, "true".to_owned()), make_def(1, "\"ok\"".to_owned())];
        assert!(validate_settings_schema("p", &ok_defs).is_ok());
    }

    #[test]
    fn keyed_quota_tracker_enforces_count_bytes_and_overwrites() {
        let mut tracker = PluginKeyedQuotaTracker::new("test-api", 2, 100);
        tracker.check_can_upsert("p", "a", 60).unwrap();
        tracker.record_upsert("p", "a".to_owned(), 60);

        // Overwriting "a" with 80 bytes fits in 100.
        tracker.check_can_upsert("p", "a", 80).unwrap();
        tracker.record_upsert("p", "a".to_owned(), 80);
        assert_eq!(tracker.count("p"), 1);
        assert_eq!(tracker.total_bytes("p"), 80);

        // Adding "b" with 25 bytes exceeds 100.
        assert!(matches!(
            tracker.check_can_upsert("p", "b", 25),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Adding "b" with 20 bytes succeeds.
        tracker.check_can_upsert("p", "b", 20).unwrap();
        tracker.record_upsert("p", "b".to_owned(), 20);

        // Adding "c" with 0 bytes exceeds count limit 2.
        assert!(matches!(
            tracker.check_can_upsert("p", "c", 0),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Removing "a" frees both count and bytes.
        tracker.record_remove("p", "a");
        tracker.check_can_upsert("p", "c", 80).unwrap();
    }

    #[test]
    fn registry_validators_reject_oversized_inputs() {
        let bad_gui = GuiMutationRule {
            rule_id: "r".repeat(MAX_GUI_RULE_ID_LEN + 1),
            plugin_id: "p".to_owned(),
            selector: GuiSelector::Exact("chat".to_owned()),
            action: GuiMutationAction::Hide,
        };
        assert!(matches!(
            validate_gui_mutation_rule(&bad_gui),
            Err(BridgeError::QuotaExceeded(_))
        ));

        let bad_btn = ChatbarButtonSpec {
            button_id: "b".repeat(MAX_CHATBAR_BUTTON_ID_LEN + 1),
            plugin_id: "p".to_owned(),
            anchor: ChatbarAnchor::LeftOfGift,
            tooltip: "tip".to_owned(),
            icon_id: 0,
            active_icon_id: None,
            svg_asset_path: None,
            active_svg_asset_path: None,
            active: false,
            handler_id: 1,
        };
        assert!(matches!(
            validate_chatbar_button_spec(&bad_btn),
            Err(BridgeError::QuotaExceeded(_))
        ));

        let bad_section = PluginSettingsSectionSpec {
            section_id: "s".repeat(MAX_SETTINGS_SECTION_ID_LEN + 1),
            plugin_id: "p".to_owned(),
            title: "t".to_owned(),
            description: String::new(),
            root: None,
            nodes: Vec::new(),
        };
        assert!(matches!(
            validate_settings_section_spec(&bad_section),
            Err(BridgeError::QuotaExceeded(_))
        ));

        let bad_ep = EndpointRuleSpec {
            rule_id: "r".to_owned(),
            plugin_id: "p".to_owned(),
            method: "POST".to_owned(),
            path_pattern: "/".repeat(MAX_ENDPOINT_RULE_PATH_LEN + 1),
            action: EndpointRuleAction::Drop,
        };
        assert!(matches!(
            validate_endpoint_rule_spec(&bad_ep),
            Err(BridgeError::QuotaExceeded(_))
        ));

        assert!(matches!(
            validate_stylesheet_source("plugin:p:s", &"a".repeat(MAX_STYLESHEET_SOURCE_BYTES + 1)),
            Err(BridgeError::QuotaExceeded(_))
        ));
        assert_eq!(extract_plugin_id_from_stylesheet_id("plugin:foo:bar"), Some("foo"));
        assert_eq!(extract_plugin_id_from_stylesheet_id("theme:midnight"), None);

        let bad_kb = KeybindDef {
            action_id: "a".to_owned(),
            plugin_id: "p".to_owned(),
            label: "l".repeat(MAX_KEYBIND_LABEL_LEN + 1),
            shortcut: "Ctrl+K".to_owned(),
            handler_id: Some(1),
        };
        assert!(matches!(
            validate_keybind_def(&bad_kb),
            Err(BridgeError::QuotaExceeded(_))
        ));

        let bad_cmd = CommandDef {
            plugin_id: "p".to_owned(),
            name: "cmd".to_owned(),
            description: "desc".to_owned(),
            options: (0..=MAX_COMMAND_OPTIONS_PER_CMD)
                .map(|i| CommandOption {
                    name: format!("o{i}"),
                    description: String::new(),
                    option_type: CommandOptionType::String,
                    required: false,
                    choices: Vec::new(),
                })
                .collect(),
        };
        assert!(matches!(
            validate_command_def(&bad_cmd),
            Err(BridgeError::QuotaExceeded(_))
        ));
    }
}
