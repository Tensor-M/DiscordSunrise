use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

use crate::bridge::BridgeError;
use crate::store::Snowflake;

pub type NodeId = u32;
pub type HandlerId = u32;

pub const SLOT_MESSAGE_TIME: &str = "message.time";
pub const SLOT_USERNAME_BADGES: &str = "username.badges";
pub const SLOT_MESSAGE_HEADER: &str = "message.header";
pub const SLOT_MESSAGE_AUTHOR: &str = "message.author";
pub const SLOT_MESSAGE_ACCESSORY: &str = "message.accessory";
pub const SLOT_MESSAGE_ROW: &str = "message.row";
pub const SLOT_MESSAGE_POPOVER: &str = "message.popover";
pub const SLOT_MEMBER_LIST_DECORATOR: &str = "member_list.decorator";
pub const SLOT_CHANNEL_LIST_DECORATOR: &str = "channel_list.decorator";
pub const SLOT_CHATBAR_BUTTON: &str = "chatbar.button";
pub const SLOT_HEADERBAR_ACTION: &str = "headerbar.action";
pub const SLOT_USER_AREA_PANEL: &str = "user_area.panel";
pub const SLOT_USER_AREA_BUTTON: &str = "user_area.button";
pub const SLOT_SERVER_LIST_ITEM: &str = "server_list.item";
pub const SLOT_PROFILE_BADGE: &str = "profile.badge";
pub const SLOT_SETTINGS_PAGE: &str = "settings.page";

pub const CANONICAL_SLOTS: &[&str] = &[
    SLOT_MESSAGE_TIME,
    SLOT_USERNAME_BADGES,
    SLOT_MESSAGE_HEADER,
    SLOT_MESSAGE_AUTHOR,
    SLOT_MESSAGE_ACCESSORY,
    SLOT_MESSAGE_ROW,
    SLOT_MESSAGE_POPOVER,
    SLOT_MEMBER_LIST_DECORATOR,
    SLOT_CHANNEL_LIST_DECORATOR,
    SLOT_CHATBAR_BUTTON,
    SLOT_HEADERBAR_ACTION,
    SLOT_USER_AREA_PANEL,
    SLOT_USER_AREA_BUTTON,
    SLOT_SERVER_LIST_ITEM,
    SLOT_PROFILE_BADGE,
    SLOT_SETTINGS_PAGE,
];

pub fn parse_snowflake_element_id(element_id: &str) -> Option<(&'static str, u64)> {
    const PREFIXES: &[(&str, &str)] = &[
        ("message-time-", SLOT_MESSAGE_TIME),
        ("username-badges-", SLOT_USERNAME_BADGES),
        ("message-header-", SLOT_MESSAGE_HEADER),
        ("message-author-", SLOT_MESSAGE_AUTHOR),
        ("message-content-", SLOT_MESSAGE_ACCESSORY),
        ("message-row-", SLOT_MESSAGE_ROW),
        ("member-row-", SLOT_MEMBER_LIST_DECORATOR),
    ];
    for &(prefix, slot_id) in PREFIXES {
        if let Some(rest) = element_id.strip_prefix(prefix) {
            if let Ok(snowflake) = rest.parse::<u64>() {
                return Some((slot_id, snowflake));
            }
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SlotStatus {
    ActiveNative,
    DegradedOverlay,
    Unavailable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ScrollPolicy {
    #[default]
    Reserve,
    AnchorBelow,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct IntrinsicSize {
    pub width: Option<f32>,
    pub height: Option<f32>,
    pub min_height: Option<f32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ColorValue {
    Rgba(u8, u8, u8, u8),
    Token(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Edges {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
}

impl Edges {
    pub const fn all(value: f32) -> Self {
        Self {
            top: value,
            right: value,
            bottom: value,
            left: value,
        }
    }

    pub const fn symmetric(vertical: f32, horizontal: f32) -> Self {
        Self {
            top: vertical,
            right: horizontal,
            bottom: vertical,
            left: horizontal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlexDir {
    Row,
    Column,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MotionPreset {
    Switch,
    Checkbox,
    Radio,
    Snappy,
    Popout,
    Tab,
    Modal,
    Overlay,
    Drawer,
    Spinner,
    CustomSpring { stiffness: f32, damping: f32, mass: f32 },
    CustomBezier { p1x: f32, p1y: f32, p2x: f32, p2y: f32, duration_ms: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum BindTarget {
    Setting { plugin_id: String, key: String },
    Local { surface_id: String, key: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TabItemSpec {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub badge: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
    #[serde(default)]
    pub flex_grow: Option<f32>,
    #[serde(default)]
    pub flex_shrink: Option<f32>,
    #[serde(default)]
    pub flex_wrap: Option<bool>,
    #[serde(default)]
    pub align_items: Option<String>,
    #[serde(default)]
    pub justify_content: Option<String>,
    #[serde(default)]
    pub min_width: Option<f32>,
    #[serde(default)]
    pub min_height: Option<f32>,
    #[serde(default)]
    pub max_width: Option<f32>,
    #[serde(default)]
    pub max_height: Option<f32>,
    #[serde(default)]
    pub overflow: Option<String>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub hover: Option<Box<StyleProps>>,
    #[serde(default)]
    pub focus: Option<Box<StyleProps>>,
    #[serde(default)]
    pub show_on_hover: Option<bool>,
    #[serde(default)]
    pub motion: Option<MotionPreset>,
    #[serde(default)]
    pub hide_below: Option<f32>,
    #[serde(default)]
    pub hover_motion: Option<HoverMotion>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HoverMotion {
    Swing,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ClockSpec {
    pub from_ms: f64,
    #[serde(default)]
    pub to_ms: Option<f64>,
    pub at_ms: f64,
    pub rate: f64,
    pub running: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum WidgetType {
    #[default]
    Box,
    Row,
    Column,
    ScrollView,
    Spacer,
    Divider,
    Text(String),
    Icon(String),
    Image { url: String, width: Option<f32>, height: Option<f32> },
    Button { label: String, variant: String, disabled: bool },
    Toggle(bool),
    Input { value: String, placeholder: String, password: bool },
    Select { selected: String, options: Vec<(String, String)> },
    Slider { value: f32, min: f32, max: f32, step: f32 },
    Badge(String),
    Tooltip(String),
    CodeBlock { language: String, code: String },
    Checkbox {
        checked: bool,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        disabled: bool,
    },
    Radio {
        selected: bool,
        value: String,
        #[serde(default)]
        label: Option<String>,
        #[serde(default)]
        disabled: bool,
    },
    Progress {
        #[serde(default)]
        value: Option<f32>,
        #[serde(default)]
        indeterminate: bool,
        #[serde(default)]
        label: Option<String>,
    },
    Spinner {
        #[serde(default)]
        size: Option<f32>,
    },
    Tabs {
        active: String,
        items: Vec<TabItemSpec>,
    },
    Card {
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        collapsible: bool,
        #[serde(default)]
        open: bool,
    },
    Markdown(String),
    Clock(ClockSpec),
    TimeBar {
        clock: ClockSpec,
        length_ms: f64,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UiNode {
    pub id: NodeId,
    pub widget_type: WidgetType,
    pub style: StyleProps,
    pub classes: Vec<String>,
    pub on_click: Option<HandlerId>,
    pub on_change: Option<HandlerId>,
    pub children: Vec<NodeId>,
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub tooltip: Option<String>,
    #[serde(default)]
    pub bind: Option<BindTarget>,
    #[serde(default)]
    pub disabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UiOp {
    ReplaceTree { root: Option<NodeId>, nodes: Vec<UiNode> },
    UpsertNode(UiNode),
    RemoveNode(NodeId),
    PatchStyle { id: NodeId, style: StyleProps },
    SetChildren { id: NodeId, children: Vec<NodeId> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum UiEvent {
    Click,
    Toggle(bool),
    Input(String),
    Select(String),
    Slider(f32),
    Submit(String),
    TabChange(String),
    Radio(String),
    MenuClick(MenuTarget),
    Dismiss,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OwnedUiEvent {
    pub plugin_id: String,
    pub handler_id: HandlerId,
    #[serde(default)]
    pub surface_id: Option<String>,
    #[serde(default)]
    pub node_key: Option<String>,
    pub event: UiEvent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ExprValue {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
}

impl ExprValue {
    pub fn as_bool(&self) -> bool {
        match self {
            Self::Null => false,
            Self::Bool(b) => *b,
            Self::Int(n) => *n != 0,
            Self::Float(f) => *f != 0.0 && !f.is_nan(),
            Self::Str(s) => !s.is_empty(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(n) => Some(*n as f64),
            Self::Float(f) => Some(*f),
            Self::Str(s) => s.parse::<f64>().ok(),
            Self::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Self::Null => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TemplateExpr {
    Const(ExprValue),
    Meta(String),
    Setting(String),
    StoreField(String),
    Eq(Box<TemplateExpr>, Box<TemplateExpr>),
    Gt(Box<TemplateExpr>, Box<TemplateExpr>),
    Gte(Box<TemplateExpr>, Box<TemplateExpr>),
    Lt(Box<TemplateExpr>, Box<TemplateExpr>),
    And(Box<TemplateExpr>, Box<TemplateExpr>),
    Or(Box<TemplateExpr>, Box<TemplateExpr>),
    Not(Box<TemplateExpr>),
    Add(Box<TemplateExpr>, Box<TemplateExpr>),
    Sub(Box<TemplateExpr>, Box<TemplateExpr>),
    Mul(Box<TemplateExpr>, Box<TemplateExpr>),
    Div(Box<TemplateExpr>, Box<TemplateExpr>),
    FormatDecimal { value: Box<TemplateExpr>, precision: u8, suffix: String },
    Concat(Vec<TemplateExpr>),
}

impl TemplateExpr {
    /// Returns `true` if this expression or any nested sub-expression references
    /// a `StoreField` (including unknown field names).
    pub fn uses_store_fields(&self) -> bool {
        match self {
            Self::Const(_) | Self::Meta(_) | Self::Setting(_) => false,
            Self::StoreField(_) => true,
            Self::Eq(a, b)
            | Self::Gt(a, b)
            | Self::Gte(a, b)
            | Self::Lt(a, b)
            | Self::And(a, b)
            | Self::Or(a, b)
            | Self::Add(a, b)
            | Self::Sub(a, b)
            | Self::Mul(a, b)
            | Self::Div(a, b) => a.uses_store_fields() || b.uses_store_fields(),
            Self::Not(inner) | Self::FormatDecimal { value: inner, .. } => {
                inner.uses_store_fields()
            }
            Self::Concat(parts) => parts.iter().any(Self::uses_store_fields),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TemplateChildSpec {
    pub widget_type: WidgetType,
    #[serde(default)]
    pub text_expr: Option<TemplateExpr>,
    #[serde(default)]
    pub fg_expr: Option<TemplateExpr>,
    #[serde(default)]
    pub bg_expr: Option<TemplateExpr>,
    #[serde(default)]
    pub style: StyleProps,
    #[serde(default)]
    pub classes: Vec<String>,
}

impl TemplateChildSpec {
    pub fn uses_store_fields(&self) -> bool {
        self.text_expr
            .as_ref()
            .is_some_and(TemplateExpr::uses_store_fields)
            || self
                .fg_expr
                .as_ref()
                .is_some_and(TemplateExpr::uses_store_fields)
            || self
                .bg_expr
                .as_ref()
                .is_some_and(TemplateExpr::uses_store_fields)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TemplateDef {
    pub plugin_id: String,
    pub slot_id: String,
    pub when_expr: Option<TemplateExpr>,
    pub badge_text: Option<TemplateExpr>,
    pub fg_expr: Option<TemplateExpr>,
    pub bg_expr: Option<TemplateExpr>,
    pub classes: Vec<String>,
    pub style: StyleProps,
    pub on_click: Option<HandlerId>,
    #[serde(default)]
    pub children: Vec<TemplateChildSpec>,
    #[serde(default)]
    pub intrinsic_size: Option<IntrinsicSize>,
}

impl TemplateDef {
    /// Returns `true` if any expression in this template or its children
    /// references `TemplateExpr::StoreField`.
    pub fn uses_store_fields(&self) -> bool {
        self.when_expr
            .as_ref()
            .is_some_and(TemplateExpr::uses_store_fields)
            || self
                .badge_text
                .as_ref()
                .is_some_and(TemplateExpr::uses_store_fields)
            || self
                .fg_expr
                .as_ref()
                .is_some_and(TemplateExpr::uses_store_fields)
            || self
                .bg_expr
                .as_ref()
                .is_some_and(TemplateExpr::uses_store_fields)
            || self.children.iter().any(TemplateChildSpec::uses_store_fields)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotCommitBatch {
    pub plugin_id: String,
    pub slot_id: String,
    pub target_id: u64,
    pub ops: Vec<UiOp>,
    pub intrinsic_size: IntrinsicSize,
    pub scroll_policy: ScrollPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotDiagnostics {
    pub slot_id: String,
    pub status: SlotStatus,
    pub mounted_plugins: usize,
    pub active_nodes: usize,
    pub fallback_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GuiSelector {
    Exact(String),
    Prefix(String),
    Contains(String),
}

impl GuiSelector {
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix("[id^=") {
            let inner = rest.strip_suffix(']')?.trim();
            let unquoted = inner.trim_matches('"').trim_matches('\'');
            if !unquoted.is_empty() {
                return Some(Self::Prefix(unquoted.to_owned()));
            }
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix("[id*=") {
            let inner = rest.strip_suffix(']')?.trim();
            let unquoted = inner.trim_matches('"').trim_matches('\'');
            if !unquoted.is_empty() {
                return Some(Self::Contains(unquoted.to_owned()));
            }
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix("[id=") {
            let inner = rest.strip_suffix(']')?.trim();
            let unquoted = inner.trim_matches('"').trim_matches('\'');
            if !unquoted.is_empty() {
                return Some(Self::Exact(unquoted.to_owned()));
            }
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix("prefix:") {
            let v = rest.trim();
            return (!v.is_empty()).then(|| Self::Prefix(v.to_owned()));
        }
        if let Some(rest) = trimmed.strip_prefix("contains:") {
            let v = rest.trim();
            return (!v.is_empty()).then(|| Self::Contains(v.to_owned()));
        }
        let cleaned = trimmed.strip_prefix('#').unwrap_or(trimmed).trim();
        if let Some(pfx) = cleaned.strip_suffix('*') {
            return (!pfx.is_empty()).then(|| Self::Prefix(pfx.to_owned()));
        }
        (!cleaned.is_empty()).then(|| Self::Exact(cleaned.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Exact(s) | Self::Prefix(s) | Self::Contains(s) => s.as_str(),
        }
    }

    pub fn matches(&self, element_id: &str) -> bool {
        match self {
            Self::Exact(want) => element_id == want,
            Self::Prefix(pfx) => element_id.starts_with(pfx.as_str()),
            Self::Contains(needle) => element_id.contains(needle.as_str()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum GuiMutationAction {
    Prepend { root: Option<NodeId>, nodes: Vec<UiNode> },
    Append { root: Option<NodeId>, nodes: Vec<UiNode> },
    InsertBefore { name: String, root: Option<NodeId>, nodes: Vec<UiNode> },
    ReplaceChildren { root: Option<NodeId>, nodes: Vec<UiNode> },
    RemoveChildren,
    Hide,
    PatchStyle { style: StyleProps },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GuiMutationRule {
    pub rule_id: String,
    pub plugin_id: String,
    pub selector: GuiSelector,
    pub action: GuiMutationAction,
}

pub const MAX_GUI_MUTATION_RULES_PER_PLUGIN: usize = 256;
pub const MAX_GUI_RULE_ID_LEN: usize = 128;
pub const MAX_GUI_SELECTOR_LEN: usize = 256;
pub const MAX_GUI_INSERT_BEFORE_NAME_LEN: usize = 256;
pub const MAX_GUI_MUTATION_NODES_PER_RULE: usize = 256;
pub const MAX_GUI_MUTATION_TREE_DEPTH: usize = 32;
pub const MAX_GUI_MUTATION_JSON_BYTES: usize = 256 * 1024;
pub const MAX_GUI_MUTATION_STYLE_JSON_BYTES: usize = 16 * 1024;
pub const MAX_GUI_MUTATION_PAYLOAD_BYTES: usize = 256 * 1024;
const MAX_GUI_STYLE_NESTING_DEPTH: usize = 4;

/// Validates a raw GUI selector string before parsing.
pub fn validate_gui_selector_raw(raw: &str) -> Result<(), BridgeError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(BridgeError::InvalidArgument(
            "gui selector must not be empty or whitespace-only".to_owned(),
        ));
    }
    if raw.len() > MAX_GUI_SELECTOR_LEN {
        return Err(BridgeError::InvalidArgument(format!(
            "gui selector exceeds maximum length of {MAX_GUI_SELECTOR_LEN} bytes (got {} bytes)",
            raw.len()
        )));
    }
    if raw.chars().any(char::is_control) {
        return Err(BridgeError::InvalidArgument(
            "gui selector must not contain control characters".to_owned(),
        ));
    }
    Ok(())
}

/// Validates a GUI mutation `rule_id`.
pub fn validate_gui_rule_id(rule_id: &str) -> Result<(), BridgeError> {
    if rule_id.trim().is_empty() {
        return Err(BridgeError::InvalidArgument(
            "gui mutation rule_id must not be empty or whitespace-only".to_owned(),
        ));
    }
    if rule_id.len() > MAX_GUI_RULE_ID_LEN {
        return Err(BridgeError::InvalidArgument(format!(
            "gui mutation rule_id exceeds maximum length of {MAX_GUI_RULE_ID_LEN} bytes (got {} bytes)",
            rule_id.len()
        )));
    }
    if rule_id.chars().any(char::is_control) {
        return Err(BridgeError::InvalidArgument(format!(
            "gui mutation rule_id must not contain control characters: {rule_id:?}"
        )));
    }
    Ok(())
}

fn validate_style_props(style: &StyleProps, depth: usize, total_bytes: &mut usize) -> Result<(), BridgeError> {
    if depth > MAX_GUI_STYLE_NESTING_DEPTH {
        return Err(BridgeError::InvalidArgument(format!(
            "gui mutation style nesting exceeds maximum depth of {MAX_GUI_STYLE_NESTING_DEPTH}"
        )));
    }
    let color_bytes = |c: &Option<ColorValue>| match c {
        Some(ColorValue::Token(s)) => s.len(),
        _ => 0,
    };
    *total_bytes = total_bytes
        .saturating_add(color_bytes(&style.bg))
        .saturating_add(color_bytes(&style.fg))
        .saturating_add(color_bytes(&style.border_color))
        .saturating_add(style.align_items.as_deref().map_or(0, str::len))
        .saturating_add(style.justify_content.as_deref().map_or(0, str::len))
        .saturating_add(style.overflow.as_deref().map_or(0, str::len))
        .saturating_add(style.cursor.as_deref().map_or(0, str::len));
    if *total_bytes > MAX_GUI_MUTATION_PAYLOAD_BYTES {
        return Err(BridgeError::InvalidArgument(format!(
            "gui mutation payload exceeds maximum size of {MAX_GUI_MUTATION_PAYLOAD_BYTES} bytes"
        )));
    }
    if let Some(hover) = &style.hover {
        validate_style_props(hover, depth + 1, total_bytes)?;
    }
    if let Some(focus) = &style.focus {
        validate_style_props(focus, depth + 1, total_bytes)?;
    }
    Ok(())
}

fn estimate_widget_bytes(widget: &WidgetType) -> usize {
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
        | WidgetType::TimeBar { .. } => 0,
        WidgetType::Text(s)
        | WidgetType::Icon(s)
        | WidgetType::Badge(s)
        | WidgetType::Tooltip(s)
        | WidgetType::Markdown(s) => s.len(),
        WidgetType::Image { url, .. } => url.len(),
        WidgetType::Button { label, variant, .. } => label.len().saturating_add(variant.len()),
        WidgetType::Input { value, placeholder, .. } => {
            value.len().saturating_add(placeholder.len())
        }
        WidgetType::Select { selected, options } => options
            .iter()
            .fold(selected.len(), |acc, (k, v)| {
                acc.saturating_add(k.len()).saturating_add(v.len())
            }),
        WidgetType::CodeBlock { language, code } => language.len().saturating_add(code.len()),
        WidgetType::Checkbox { label, .. } | WidgetType::Progress { label, .. } => {
            label.as_deref().map_or(0, str::len)
        }
        WidgetType::Radio { value, label, .. } => {
            value.len().saturating_add(label.as_deref().map_or(0, str::len))
        }
        WidgetType::Tabs { active, items } => items.iter().fold(active.len(), |acc, item| {
            acc.saturating_add(item.id.len())
                .saturating_add(item.label.len())
                .saturating_add(item.badge.as_deref().map_or(0, str::len))
        }),
        WidgetType::Card { title, subtitle, .. } => title
            .as_deref()
            .map_or(0, str::len)
            .saturating_add(subtitle.as_deref().map_or(0, str::len)),
    }
}

fn measure_node_depth(
    id: NodeId,
    current_depth: usize,
    map: &BTreeMap<NodeId, &UiNode>,
    visiting: &mut BTreeSet<NodeId>,
    memo: &mut BTreeMap<NodeId, usize>,
) -> Result<usize, BridgeError> {
    if current_depth > MAX_GUI_MUTATION_TREE_DEPTH {
        return Err(BridgeError::InvalidArgument(format!(
            "gui mutation node tree exceeds maximum depth of {MAX_GUI_MUTATION_TREE_DEPTH}"
        )));
    }
    if let Some(&subtree_depth) = memo.get(&id) {
        if current_depth.saturating_sub(1).saturating_add(subtree_depth) > MAX_GUI_MUTATION_TREE_DEPTH {
            return Err(BridgeError::InvalidArgument(format!(
                "gui mutation node tree exceeds maximum depth of {MAX_GUI_MUTATION_TREE_DEPTH}"
            )));
        }
        return Ok(subtree_depth);
    }
    if !visiting.insert(id) {
        return Err(BridgeError::InvalidArgument(format!(
            "gui mutation node tree contains a cycle at node {id}"
        )));
    }
    let mut max_child_depth = 0usize;
    if let Some(node) = map.get(&id) {
        for &child_id in &node.children {
            let child_depth =
                measure_node_depth(child_id, current_depth + 1, map, visiting, memo)?;
            if child_depth > max_child_depth {
                max_child_depth = child_depth;
            }
        }
    }
    visiting.remove(&id);
    let subtree_depth = 1 + max_child_depth;
    if current_depth.saturating_sub(1).saturating_add(subtree_depth) > MAX_GUI_MUTATION_TREE_DEPTH {
        return Err(BridgeError::InvalidArgument(format!(
            "gui mutation node tree exceeds maximum depth of {MAX_GUI_MUTATION_TREE_DEPTH}"
        )));
    }
    memo.insert(id, subtree_depth);
    Ok(subtree_depth)
}

fn validate_gui_mutation_nodes(nodes: &[UiNode]) -> Result<(), BridgeError> {
    if nodes.len() > MAX_GUI_MUTATION_NODES_PER_RULE {
        return Err(BridgeError::InvalidArgument(format!(
            "gui mutation rule exceeds maximum node count of {MAX_GUI_MUTATION_NODES_PER_RULE} (got {})",
            nodes.len()
        )));
    }
    let mut total_bytes = 0usize;
    let mut map: BTreeMap<NodeId, &UiNode> = BTreeMap::new();
    for node in nodes {
        map.insert(node.id, node);
        total_bytes = total_bytes
            .saturating_add(64)
            .saturating_add(estimate_widget_bytes(&node.widget_type))
            .saturating_add(node.classes.iter().map(String::len).sum::<usize>())
            .saturating_add(node.children.len().saturating_mul(std::mem::size_of::<NodeId>()))
            .saturating_add(node.key.as_deref().map_or(0, str::len))
            .saturating_add(node.tooltip.as_deref().map_or(0, str::len))
            .saturating_add(match &node.bind {
                Some(BindTarget::Setting { plugin_id, key }) => {
                    plugin_id.len().saturating_add(key.len())
                }
                Some(BindTarget::Local { surface_id, key }) => {
                    surface_id.len().saturating_add(key.len())
                }
                None => 0,
            });
        if total_bytes > MAX_GUI_MUTATION_PAYLOAD_BYTES {
            return Err(BridgeError::InvalidArgument(format!(
                "gui mutation payload exceeds maximum size of {MAX_GUI_MUTATION_PAYLOAD_BYTES} bytes"
            )));
        }
        validate_style_props(&node.style, 0, &mut total_bytes)?;
    }

    let mut visiting = BTreeSet::new();
    let mut memo = BTreeMap::new();
    for node in nodes {
        measure_node_depth(node.id, 1, &map, &mut visiting, &mut memo)?;
    }
    Ok(())
}

/// Validates a `GuiMutationRule` before staging or registration.
pub fn validate_gui_mutation_rule(rule: &GuiMutationRule) -> Result<(), BridgeError> {
    if rule.plugin_id.trim().is_empty() || rule.plugin_id.chars().any(char::is_control) {
        return Err(BridgeError::InvalidArgument(format!(
            "invalid plugin_id for gui mutation rule: {:?}",
            rule.plugin_id
        )));
    }
    validate_gui_rule_id(&rule.rule_id)?;
    let selector_text = rule.selector.as_str();
    if selector_text.trim().is_empty() {
        return Err(BridgeError::InvalidArgument(
            "gui selector must not be empty or whitespace-only".to_owned(),
        ));
    }
    if selector_text.len() > MAX_GUI_SELECTOR_LEN {
        return Err(BridgeError::InvalidArgument(format!(
            "gui selector exceeds maximum length of {MAX_GUI_SELECTOR_LEN} bytes (got {} bytes)",
            selector_text.len()
        )));
    }
    if selector_text.chars().any(char::is_control) {
        return Err(BridgeError::InvalidArgument(
            "gui selector must not contain control characters".to_owned(),
        ));
    }
    match &rule.action {
        GuiMutationAction::Prepend { nodes, .. }
        | GuiMutationAction::Append { nodes, .. }
        | GuiMutationAction::ReplaceChildren { nodes, .. } => {
            validate_gui_mutation_nodes(nodes)?;
        }
        GuiMutationAction::InsertBefore { name, nodes, .. } => {
            if name.trim().is_empty() {
                return Err(BridgeError::InvalidArgument(
                    "insertBefore needs a name".to_owned(),
                ));
            }
            if name.len() > MAX_GUI_INSERT_BEFORE_NAME_LEN {
                return Err(BridgeError::InvalidArgument(format!(
                    "insertBefore target name exceeds maximum length of {MAX_GUI_INSERT_BEFORE_NAME_LEN} bytes (got {} bytes)",
                    name.len()
                )));
            }
            if name.chars().any(char::is_control) {
                return Err(BridgeError::InvalidArgument(
                    "insertBefore target name must not contain control characters".to_owned(),
                ));
            }
            validate_gui_mutation_nodes(nodes)?;
        }
        GuiMutationAction::PatchStyle { style } => {
            let mut total_bytes = 0usize;
            validate_style_props(style, 0, &mut total_bytes)?;
        }
        GuiMutationAction::RemoveChildren | GuiMutationAction::Hide => {}
    }
    Ok(())
}

/// Staged GUI mutation rule operation used when validating quotas during plugin staging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuiMutationQuotaOp<'a> {
    Upsert(&'a str),
    Remove(&'a str),
    ClearAll,
}

/// Tracks per-plugin active GUI mutation rule IDs to enforce `MAX_GUI_MUTATION_RULES_PER_PLUGIN`.
#[derive(Debug, Default)]
pub struct PluginGuiMutationQuotaTracker {
    plugins: BTreeMap<String, BTreeSet<String>>,
}

impl PluginGuiMutationQuotaTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks whether `rule` is valid and within the per-plugin active rule quota without mutating state.
    pub fn check_can_upsert(&self, rule: &GuiMutationRule) -> Result<(), BridgeError> {
        validate_gui_mutation_rule(rule)?;
        let Some(active_ids) = self.plugins.get(&rule.plugin_id) else {
            return Ok(());
        };
        if !active_ids.contains(&rule.rule_id)
            && active_ids.len() >= MAX_GUI_MUTATION_RULES_PER_PLUGIN
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {} exceeded max active GUI mutation rule count of {MAX_GUI_MUTATION_RULES_PER_PLUGIN}",
                rule.plugin_id
            )));
        }
        Ok(())
    }

    /// Checks whether staging `rule` on top of `staged_ops` stays within the active rule quota.
    ///
    /// Active counts are computed from `staged_ops` alone because staging runs before the previous
    /// plugin instance retires and clears its active GUI mutation rules.
    pub fn check_staged_upsert<'a>(
        &self,
        plugin_id: &str,
        staged_ops: impl IntoIterator<Item = GuiMutationQuotaOp<'a>>,
        rule: &GuiMutationRule,
    ) -> Result<(), BridgeError> {
        validate_gui_mutation_rule(rule)?;
        let mut active: BTreeSet<&str> = BTreeSet::new();
        for op in staged_ops {
            match op {
                GuiMutationQuotaOp::Upsert(id) => {
                    active.insert(id);
                }
                GuiMutationQuotaOp::Remove(id) => {
                    active.remove(id);
                }
                GuiMutationQuotaOp::ClearAll => {
                    active.clear();
                }
            }
        }
        if !active.contains(rule.rule_id.as_str())
            && active.len() >= MAX_GUI_MUTATION_RULES_PER_PLUGIN
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded max active GUI mutation rule count of {MAX_GUI_MUTATION_RULES_PER_PLUGIN}"
            )));
        }
        Ok(())
    }

    /// Records a successfully upserted GUI mutation rule for `plugin_id`.
    pub fn record_upserted(&mut self, plugin_id: &str, rule_id: String) {
        self.plugins
            .entry(plugin_id.to_owned())
            .or_default()
            .insert(rule_id);
    }

    /// Records removal of a GUI mutation rule, freeing its active slot.
    pub fn record_removed(&mut self, plugin_id: &str, rule_id: &str) {
        if let Some(active_ids) = self.plugins.get_mut(plugin_id) {
            active_ids.remove(rule_id);
        }
    }

    /// Clears active GUI mutation rules on plugin unload or `clearAll`.
    pub fn clear_active(&mut self, plugin_id: &str) {
        if let Some(active_ids) = self.plugins.get_mut(plugin_id) {
            active_ids.clear();
        }
    }

    pub fn active_count(&self, plugin_id: &str) -> usize {
        self.plugins.get(plugin_id).map_or(0, BTreeSet::len)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ChatbarAnchor {
    #[default]
    #[serde(rename = "left-of-gift", alias = "LeftOfGift")]
    LeftOfGift,
    #[serde(rename = "right-of-emoji", alias = "RightOfEmoji")]
    RightOfEmoji,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatbarButtonSpec {
    pub button_id: String,
    #[serde(default)]
    pub plugin_id: String,
    #[serde(default)]
    pub anchor: ChatbarAnchor,
    #[serde(default)]
    pub tooltip: String,
    #[serde(default)]
    pub icon_id: u16,
    #[serde(default)]
    pub active_icon_id: Option<u16>,
    #[serde(default)]
    pub svg_asset_path: Option<String>,
    #[serde(default, alias = "active_icon")]
    pub active_svg_asset_path: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub handler_id: HandlerId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleBarButtonSpec {
    pub button_id: String,
    #[serde(default)]
    pub plugin_id: String,
    #[serde(default)]
    pub tooltip: String,
    #[serde(default)]
    pub icon_id: u16,
    #[serde(default)]
    pub active_icon_id: Option<u16>,
    #[serde(default)]
    pub svg_asset_path: Option<String>,
    #[serde(default)]
    pub active_svg_asset_path: Option<String>,
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub danger: bool,
    #[serde(default)]
    pub handler_id: HandlerId,
    #[serde(default)]
    pub outside_handler_id: Option<HandlerId>,
}

pub const MAX_TITLE_BAR_BUTTON_ID_LEN: usize = 64;
pub const MAX_TITLE_BAR_BUTTON_TOOLTIP_LEN: usize = 256;
pub const MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN: usize = 8;
pub const MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN: usize = 32;

/// Validates a title bar button identifier.
///
/// Rejects empty, whitespace-only, control-character, or oversized (`> 64` bytes) IDs.
pub fn validate_title_bar_button_id(button_id: &str) -> Result<(), BridgeError> {
    if button_id.trim().is_empty() {
        return Err(BridgeError::InvalidArgument(
            "title bar button_id must not be empty or whitespace-only".to_owned(),
        ));
    }
    if button_id.len() > MAX_TITLE_BAR_BUTTON_ID_LEN {
        return Err(BridgeError::InvalidArgument(format!(
            "title bar button_id exceeds maximum length of {MAX_TITLE_BAR_BUTTON_ID_LEN} bytes (got {} bytes)",
            button_id.len()
        )));
    }
    if button_id.chars().any(char::is_control) {
        return Err(BridgeError::InvalidArgument(format!(
            "title bar button_id must not contain control characters: {button_id:?}"
        )));
    }
    Ok(())
}

/// Validates a `TitleBarButtonSpec` before registration.
pub fn validate_title_bar_button_spec(spec: &TitleBarButtonSpec) -> Result<(), BridgeError> {
    if spec.plugin_id.trim().is_empty() || spec.plugin_id.chars().any(char::is_control) {
        return Err(BridgeError::InvalidArgument(format!(
            "invalid plugin_id for title bar button: {:?}",
            spec.plugin_id
        )));
    }
    validate_title_bar_button_id(&spec.button_id)?;
    if spec.tooltip.len() > MAX_TITLE_BAR_BUTTON_TOOLTIP_LEN {
        return Err(BridgeError::InvalidArgument(format!(
            "title bar button tooltip exceeds maximum length of {MAX_TITLE_BAR_BUTTON_TOOLTIP_LEN} bytes (got {} bytes)",
            spec.tooltip.len()
        )));
    }
    if spec.tooltip.chars().any(|c| c.is_control() && c != '\n') {
        return Err(BridgeError::InvalidArgument(
            "title bar button tooltip must not contain control characters".to_owned(),
        ));
    }
    Ok(())
}

/// Staged title bar button mutation used when validating quotas during plugin staging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleBarButtonQuotaOp<'a> {
    Upsert(&'a str),
    Remove(&'a str),
}

#[derive(Debug, Default)]
struct PluginTitleBarButtonQuotaEntry {
    active_ids: BTreeSet<String>,
    seen_ids: BTreeSet<String>,
}

/// Tracks per-plugin active title bar button count and cumulative lifetime unique `button_id`s.
///
/// `active_ids` is cleared when a plugin unloads or clears its buttons, while `seen_ids` persists
/// across hot reloads to mirror the pinned host `ClickTarget` lifetime.
#[derive(Debug, Default)]
pub struct PluginTitleBarButtonQuotaTracker {
    plugins: BTreeMap<String, PluginTitleBarButtonQuotaEntry>,
}

impl PluginTitleBarButtonQuotaTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks whether `spec` is valid and within active and lifetime quotas without mutating state.
    pub fn check_can_upsert(&self, spec: &TitleBarButtonSpec) -> Result<(), BridgeError> {
        validate_title_bar_button_spec(spec)?;
        let Some(entry) = self.plugins.get(&spec.plugin_id) else {
            return Ok(());
        };
        if !entry.active_ids.contains(&spec.button_id)
            && entry.active_ids.len() >= MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {} exceeded max active title bar button count of {MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN}",
                spec.plugin_id
            )));
        }
        if !entry.seen_ids.contains(&spec.button_id)
            && entry.seen_ids.len() >= MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {} exceeded lifetime title bar button id quota of {MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN}",
                spec.plugin_id
            )));
        }
        Ok(())
    }

    /// Checks whether staging `spec` on top of `staged_ops` stays within active and lifetime quotas.
    ///
    /// Active counts are computed from `staged_ops` alone because staging runs before the previous
    /// plugin instance retires and clears its active buttons; lifetime counts include all previously
    /// committed `seen_ids` for `plugin_id`.
    pub fn check_staged_upsert<'a>(
        &self,
        plugin_id: &str,
        staged_ops: impl IntoIterator<Item = TitleBarButtonQuotaOp<'a>>,
        spec: &TitleBarButtonSpec,
    ) -> Result<(), BridgeError> {
        validate_title_bar_button_spec(spec)?;
        let committed = self.plugins.get(plugin_id);
        let mut active: BTreeSet<&str> = BTreeSet::new();
        let mut seen: BTreeSet<&str> = committed
            .map(|entry| entry.seen_ids.iter().map(String::as_str).collect())
            .unwrap_or_default();

        for op in staged_ops {
            match op {
                TitleBarButtonQuotaOp::Upsert(id) => {
                    active.insert(id);
                    seen.insert(id);
                }
                TitleBarButtonQuotaOp::Remove(id) => {
                    active.remove(id);
                }
            }
        }

        if !active.contains(spec.button_id.as_str())
            && active.len() >= MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded max active title bar button count of {MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN}"
            )));
        }
        if !seen.contains(spec.button_id.as_str())
            && seen.len() >= MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded lifetime title bar button id quota of {MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN}"
            )));
        }
        Ok(())
    }

    /// Records a successfully upserted title bar button for `plugin_id`.
    pub fn record_upserted(&mut self, plugin_id: &str, button_id: String) {
        let entry = self.plugins.entry(plugin_id.to_owned()).or_default();
        entry.active_ids.insert(button_id.clone());
        entry.seen_ids.insert(button_id);
    }

    /// Records removal of a title bar button, freeing its active slot while retaining lifetime accounting.
    pub fn record_removed(&mut self, plugin_id: &str, button_id: &str) {
        if let Some(entry) = self.plugins.get_mut(plugin_id) {
            entry.active_ids.remove(button_id);
        }
    }

    /// Clears active buttons on plugin unload or `clearAll` while retaining lifetime accounting.
    pub fn clear_active(&mut self, plugin_id: &str) {
        if let Some(entry) = self.plugins.get_mut(plugin_id) {
            entry.active_ids.clear();
        }
    }

    pub fn active_count(&self, plugin_id: &str) -> usize {
        self.plugins.get(plugin_id).map_or(0, |e| e.active_ids.len())
    }

    pub fn lifetime_count(&self, plugin_id: &str) -> usize {
        self.plugins.get(plugin_id).map_or(0, |e| e.seen_ids.len())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MenuType {
    Message,
    User,
    Channel,
    Guild,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuTarget {
    pub menu: MenuType,
    #[serde(with = "id_text")]
    pub message_id: Option<Snowflake>,
    #[serde(with = "id_text")]
    pub channel_id: Option<Snowflake>,
    #[serde(with = "id_text")]
    pub user_id: Option<Snowflake>,
    #[serde(with = "id_text")]
    pub guild_id: Option<Snowflake>,
}

impl MenuTarget {
    pub fn new(menu: MenuType) -> Self {
        Self { menu, message_id: None, channel_id: None, user_id: None, guild_id: None }
    }
}

mod id_text {
    use super::Snowflake;
    use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

    pub fn serialize<S: Serializer>(id: &Option<Snowflake>, to: S) -> Result<S::Ok, S::Error> {
        id.map(|id| id.to_string()).serialize(to)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<Option<Snowflake>, D::Error> {
        let id = Option::<String>::deserialize(from)?;
        id.map(|id| id.parse().map_err(D::Error::custom)).transpose()
    }
}

pub const MAX_CONTEXT_MENU_ITEMS_PER_PLUGIN: usize = 16;
pub const MAX_CONTEXT_MENU_STRING_LEN: usize = 128;
pub const MAX_CONTEXT_MENU_MENUS: usize = 16;
pub const MAX_CONTEXT_MENU_SPEC_JSON_BYTES: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMenuItemSpec {
    pub item_id: String,
    pub plugin_id: String,
    pub menus: Vec<MenuType>,
    pub label: String,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub danger: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub has_filter: bool,
    pub handler_id: HandlerId,
}

impl ContextMenuItemSpec {
    pub fn validate(&self) -> Result<(), String> {
        if self.plugin_id.len() > MAX_CONTEXT_MENU_STRING_LEN {
            return Err(format!(
                "context menu plugin_id exceeds maximum length of {MAX_CONTEXT_MENU_STRING_LEN} bytes"
            ));
        }
        if self.item_id.trim().is_empty() {
            return Err("a menu item needs an item_id".to_owned());
        }
        if self.item_id.len() > MAX_CONTEXT_MENU_STRING_LEN {
            return Err(format!(
                "context menu item_id exceeds maximum length of {MAX_CONTEXT_MENU_STRING_LEN} bytes"
            ));
        }
        if self.label.trim().is_empty() {
            return Err("a menu item needs a label".to_owned());
        }
        if self.label.len() > MAX_CONTEXT_MENU_STRING_LEN {
            return Err(format!(
                "context menu label exceeds maximum length of {MAX_CONTEXT_MENU_STRING_LEN} bytes"
            ));
        }
        if let Some(icon) = &self.icon
            && icon.len() > MAX_CONTEXT_MENU_STRING_LEN
        {
            return Err(format!(
                "context menu icon exceeds maximum length of {MAX_CONTEXT_MENU_STRING_LEN} bytes"
            ));
        }
        if self.menus.is_empty() {
            return Err("a menu item needs a label and a menu".to_owned());
        }
        if self.menus.len() > MAX_CONTEXT_MENU_MENUS {
            return Err(format!(
                "context menu menus exceeds maximum of {MAX_CONTEXT_MENU_MENUS} entries"
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginSettingsSectionSpec {
    pub section_id: String,
    pub plugin_id: String,
    pub title: String,
    pub description: String,
    pub root: Option<NodeId>,
    pub nodes: Vec<UiNode>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ModalSize {
    #[serde(rename = "sm", alias = "small", alias = "Small")]
    Small,
    #[default]
    #[serde(rename = "md", alias = "medium", alias = "Medium")]
    Medium,
    #[serde(rename = "lg", alias = "large", alias = "Large")]
    Large,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModalSpec {
    #[serde(alias = "id")]
    pub modal_id: String,
    #[serde(default)]
    pub plugin_id: String,
    pub title: String,
    #[serde(default)]
    pub subtitle: Option<String>,
    #[serde(default)]
    pub size: ModalSize,
    #[serde(default)]
    pub body_root: Option<NodeId>,
    #[serde(default)]
    pub body_nodes: Vec<UiNode>,
    #[serde(default)]
    pub footer_root: Option<NodeId>,
    #[serde(default)]
    pub footer_nodes: Vec<UiNode>,
    #[serde(default)]
    pub on_close: Option<HandlerId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_expr_uses_store_fields_walks_all_variants() {
        let leaf_const = TemplateExpr::Const(ExprValue::Int(1));
        let leaf_meta = TemplateExpr::Meta("k".to_owned());
        let leaf_setting = TemplateExpr::Setting("s".to_owned());
        let leaf_store = TemplateExpr::StoreField("author.username".to_owned());
        let unknown_store = TemplateExpr::StoreField("future.unknown_field".to_owned());

        assert!(!leaf_const.uses_store_fields());
        assert!(!leaf_meta.uses_store_fields());
        assert!(!leaf_setting.uses_store_fields());
        assert!(leaf_store.uses_store_fields());
        assert!(unknown_store.uses_store_fields());

        let binary_constructors: Vec<fn(Box<TemplateExpr>, Box<TemplateExpr>) -> TemplateExpr> = vec![
            TemplateExpr::Eq,
            TemplateExpr::Gt,
            TemplateExpr::Gte,
            TemplateExpr::Lt,
            TemplateExpr::And,
            TemplateExpr::Or,
            TemplateExpr::Add,
            TemplateExpr::Sub,
            TemplateExpr::Mul,
            TemplateExpr::Div,
        ];
        for ctor in binary_constructors {
            assert!(!ctor(Box::new(leaf_const.clone()), Box::new(leaf_meta.clone())).uses_store_fields());
            assert!(ctor(Box::new(leaf_store.clone()), Box::new(leaf_const.clone())).uses_store_fields());
            assert!(ctor(Box::new(leaf_const.clone()), Box::new(unknown_store.clone())).uses_store_fields());
        }

        assert!(!TemplateExpr::Not(Box::new(leaf_setting.clone())).uses_store_fields());
        assert!(TemplateExpr::Not(Box::new(leaf_store.clone())).uses_store_fields());

        assert!(!TemplateExpr::FormatDecimal {
            value: Box::new(leaf_meta.clone()),
            precision: 2,
            suffix: "s".to_owned(),
        }
        .uses_store_fields());
        assert!(TemplateExpr::FormatDecimal {
            value: Box::new(leaf_store.clone()),
            precision: 2,
            suffix: "s".to_owned(),
        }
        .uses_store_fields());

        assert!(!TemplateExpr::Concat(vec![leaf_const.clone(), leaf_meta.clone()]).uses_store_fields());
        assert!(TemplateExpr::Concat(vec![
            leaf_const,
            TemplateExpr::Not(Box::new(unknown_store)),
        ])
        .uses_store_fields());
    }

    #[test]
    fn template_def_uses_store_fields_checks_top_level_and_children() {
        let base = TemplateDef {
            plugin_id: "p".to_owned(),
            slot_id: "message.header".to_owned(),
            when_expr: Some(TemplateExpr::Meta("m".to_owned())),
            badge_text: Some(TemplateExpr::Const(ExprValue::Str("ok".to_owned()))),
            fg_expr: Some(TemplateExpr::Setting("fg".to_owned())),
            bg_expr: None,
            children: vec![TemplateChildSpec {
                text_expr: Some(TemplateExpr::Const(ExprValue::Str("child".to_owned()))),
                ..TemplateChildSpec::default()
            }],
            ..TemplateDef::default()
        };
        assert!(!base.uses_store_fields());

        let sf = TemplateExpr::StoreField("author.username".to_owned());

        let mut t = base.clone();
        t.when_expr = Some(sf.clone());
        assert!(t.uses_store_fields());

        let mut t = base.clone();
        t.badge_text = Some(sf.clone());
        assert!(t.uses_store_fields());

        let mut t = base.clone();
        t.fg_expr = Some(sf.clone());
        assert!(t.uses_store_fields());

        let mut t = base.clone();
        t.bg_expr = Some(sf.clone());
        assert!(t.uses_store_fields());

        let mut t = base.clone();
        t.children[0].text_expr = Some(sf.clone());
        assert!(t.uses_store_fields());

        let mut t = base.clone();
        t.children[0].fg_expr = Some(sf.clone());
        assert!(t.uses_store_fields());

        let mut t = base;
        t.children[0].bg_expr = Some(sf);
        assert!(t.uses_store_fields());
    }

    fn make_title_bar_button(plugin_id: &str, button_id: &str) -> TitleBarButtonSpec {
        TitleBarButtonSpec {
            button_id: button_id.to_owned(),
            plugin_id: plugin_id.to_owned(),
            tooltip: "Tooltip".to_owned(),
            icon_id: 1,
            active_icon_id: None,
            svg_asset_path: None,
            active_svg_asset_path: None,
            active: false,
            danger: false,
            handler_id: 1,
            outside_handler_id: None,
        }
    }

    #[test]
    fn validates_title_bar_button_id_and_tooltip() {
        assert!(validate_title_bar_button_id("btn-1").is_ok());
        assert!(validate_title_bar_button_id(&"a".repeat(MAX_TITLE_BAR_BUTTON_ID_LEN)).is_ok());

        for bad_id in [
            "",
            "   ",
            "\t\n",
            "bad\0id",
            "bad\nid",
            "bad\x1bid",
            &"a".repeat(MAX_TITLE_BAR_BUTTON_ID_LEN + 1),
        ] {
            let err = validate_title_bar_button_id(bad_id).unwrap_err();
            assert!(
                matches!(err, BridgeError::InvalidArgument(_)),
                "expected InvalidArgument for {bad_id:?}, got {err:?}"
            );
        }

        let mut ok_spec = make_title_bar_button("plug", "ok");
        ok_spec.tooltip = "x".repeat(MAX_TITLE_BAR_BUTTON_TOOLTIP_LEN);
        assert!(validate_title_bar_button_spec(&ok_spec).is_ok());

        let mut long_tooltip = make_title_bar_button("plug", "ok");
        long_tooltip.tooltip = "x".repeat(MAX_TITLE_BAR_BUTTON_TOOLTIP_LEN + 1);
        assert!(matches!(
            validate_title_bar_button_spec(&long_tooltip),
            Err(BridgeError::InvalidArgument(_))
        ));

        let mut nul_tooltip = make_title_bar_button("plug", "ok");
        nul_tooltip.tooltip = "hello\0world".to_owned();
        assert!(matches!(
            validate_title_bar_button_spec(&nul_tooltip),
            Err(BridgeError::InvalidArgument(_))
        ));
    }

    #[test]
    fn title_bar_quota_enforces_active_and_lifetime_limits_with_reload_reuse() {
        let mut tracker = PluginTitleBarButtonQuotaTracker::new();

        // Fill active quota (8 buttons).
        for i in 0..MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN {
            let spec = make_title_bar_button("p", &format!("btn-{i}"));
            tracker.check_can_upsert(&spec).unwrap();
            tracker.record_upserted("p", spec.button_id);
        }
        assert_eq!(tracker.active_count("p"), MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN);
        assert_eq!(tracker.lifetime_count("p"), MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN);

        // Updating an existing active button must succeed without consuming a new slot.
        let update_existing = make_title_bar_button("p", "btn-0");
        tracker.check_can_upsert(&update_existing).unwrap();
        tracker.record_upserted("p", update_existing.button_id);
        assert_eq!(tracker.active_count("p"), MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN);
        assert_eq!(tracker.lifetime_count("p"), MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN);

        // Adding a 9th distinct active button must fail with QuotaExceeded.
        let overflow_active = make_title_bar_button("p", "btn-overflow");
        assert!(matches!(
            tracker.check_can_upsert(&overflow_active),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Remove and add distinct IDs up to lifetime cap (32).
        for i in MAX_ACTIVE_TITLE_BAR_BUTTONS_PER_PLUGIN..MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN {
            tracker.record_removed("p", "btn-0");
            let spec = make_title_bar_button("p", &format!("btn-{i}"));
            tracker.check_can_upsert(&spec).unwrap();
            tracker.record_upserted("p", spec.button_id.clone());
            tracker.record_removed("p", &spec.button_id);
        }
        assert_eq!(tracker.lifetime_count("p"), MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN);

        // Clearing active buttons (simulating unload/reload) preserves lifetime count.
        tracker.clear_active("p");
        assert_eq!(tracker.active_count("p"), 0);
        assert_eq!(tracker.lifetime_count("p"), MAX_LIFETIME_TITLE_BAR_BUTTON_IDS_PER_PLUGIN);

        // Re-registering a previously seen ID after reload must succeed.
        let reused = make_title_bar_button("p", "btn-0");
        tracker.check_can_upsert(&reused).unwrap();

        // Registering a brand-new 33rd ID must fail with QuotaExceeded.
        let brand_new = make_title_bar_button("p", "btn-brand-new");
        assert!(matches!(
            tracker.check_can_upsert(&brand_new),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Staged check also rejects brand-new IDs past lifetime cap while allowing reused IDs.
        assert!(tracker.check_staged_upsert("p", [], &reused).is_ok());
        assert!(matches!(
            tracker.check_staged_upsert("p", [], &brand_new),
            Err(BridgeError::QuotaExceeded(_))
        ));
    }

    fn make_gui_hide_rule(plugin_id: &str, rule_id: &str, selector: &str) -> GuiMutationRule {
        GuiMutationRule {
            rule_id: rule_id.to_owned(),
            plugin_id: plugin_id.to_owned(),
            selector: GuiSelector::Exact(selector.to_owned()),
            action: GuiMutationAction::Hide,
        }
    }

    #[test]
    fn validates_gui_mutation_rule_limits() {
        assert!(validate_gui_selector_raw("#chatbar").is_ok());
        assert!(validate_gui_selector_raw(&"a".repeat(MAX_GUI_SELECTOR_LEN)).is_ok());
        assert!(matches!(
            validate_gui_selector_raw(&"a".repeat(MAX_GUI_SELECTOR_LEN + 1)),
            Err(BridgeError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_gui_selector_raw("   "),
            Err(BridgeError::InvalidArgument(_))
        ));
        assert!(matches!(
            validate_gui_selector_raw("#bad\0sel"),
            Err(BridgeError::InvalidArgument(_))
        ));

        // Oversized rule_id
        let long_id = make_gui_hide_rule("plug", &"r".repeat(MAX_GUI_RULE_ID_LEN + 1), "chatbar");
        assert!(matches!(
            validate_gui_mutation_rule(&long_id),
            Err(BridgeError::InvalidArgument(_))
        ));

        // Oversized selector
        let long_sel = make_gui_hide_rule("plug", "r1", &"s".repeat(MAX_GUI_SELECTOR_LEN + 1));
        assert!(matches!(
            validate_gui_mutation_rule(&long_sel),
            Err(BridgeError::InvalidArgument(_))
        ));

        // Oversized node count
        let too_many_nodes: Vec<UiNode> = (0..=MAX_GUI_MUTATION_NODES_PER_RULE)
            .map(|i| UiNode {
                id: (i + 1) as NodeId,
                widget_type: WidgetType::Text("x".to_owned()),
                ..Default::default()
            })
            .collect();
        let over_nodes = GuiMutationRule {
            rule_id: "nodes".to_owned(),
            plugin_id: "plug".to_owned(),
            selector: GuiSelector::Exact("chatbar".to_owned()),
            action: GuiMutationAction::Append {
                root: Some(1),
                nodes: too_many_nodes,
            },
        };
        assert!(matches!(
            validate_gui_mutation_rule(&over_nodes),
            Err(BridgeError::InvalidArgument(_))
        ));

        // Excessive tree depth
        let deep_nodes: Vec<UiNode> = (1..=(MAX_GUI_MUTATION_TREE_DEPTH as u32 + 1))
            .map(|id| UiNode {
                id,
                widget_type: WidgetType::Box,
                children: if id <= MAX_GUI_MUTATION_TREE_DEPTH as u32 {
                    vec![id + 1]
                } else {
                    Vec::new()
                },
                ..Default::default()
            })
            .collect();
        let deep_rule = GuiMutationRule {
            rule_id: "deep".to_owned(),
            plugin_id: "plug".to_owned(),
            selector: GuiSelector::Exact("chatbar".to_owned()),
            action: GuiMutationAction::Append {
                root: Some(1),
                nodes: deep_nodes,
            },
        };
        assert!(matches!(
            validate_gui_mutation_rule(&deep_rule),
            Err(BridgeError::InvalidArgument(_))
        ));

        // Cyclic node graph
        let cyclic_rule = GuiMutationRule {
            rule_id: "cycle".to_owned(),
            plugin_id: "plug".to_owned(),
            selector: GuiSelector::Exact("chatbar".to_owned()),
            action: GuiMutationAction::Append {
                root: Some(1),
                nodes: vec![
                    UiNode {
                        id: 1,
                        widget_type: WidgetType::Box,
                        children: vec![2],
                        ..Default::default()
                    },
                    UiNode {
                        id: 2,
                        widget_type: WidgetType::Box,
                        children: vec![1],
                        ..Default::default()
                    },
                ],
            },
        };
        assert!(matches!(
            validate_gui_mutation_rule(&cyclic_rule),
            Err(BridgeError::InvalidArgument(_))
        ));

        // Oversized payload bytes within node count cap
        let huge_payload = GuiMutationRule {
            rule_id: "huge".to_owned(),
            plugin_id: "plug".to_owned(),
            selector: GuiSelector::Exact("chatbar".to_owned()),
            action: GuiMutationAction::Append {
                root: Some(1),
                nodes: vec![UiNode {
                    id: 1,
                    widget_type: WidgetType::Text("a".repeat(MAX_GUI_MUTATION_PAYLOAD_BYTES + 1)),
                    ..Default::default()
                }],
            },
        };
        assert!(matches!(
            validate_gui_mutation_rule(&huge_payload),
            Err(BridgeError::InvalidArgument(_))
        ));
    }

    #[test]
    fn gui_mutation_quota_enforces_active_cap_updates_and_staged_removals() {
        let mut tracker = PluginGuiMutationQuotaTracker::new();

        for i in 0..MAX_GUI_MUTATION_RULES_PER_PLUGIN {
            let rule = make_gui_hide_rule("p", &format!("rule-{i}"), "target");
            tracker.check_can_upsert(&rule).unwrap();
            tracker.record_upserted("p", rule.rule_id);
        }
        assert_eq!(tracker.active_count("p"), MAX_GUI_MUTATION_RULES_PER_PLUGIN);

        // Updating an existing rule must succeed without consuming a new slot.
        let update_existing = make_gui_hide_rule("p", "rule-0", "target-2");
        tracker.check_can_upsert(&update_existing).unwrap();
        tracker.record_upserted("p", update_existing.rule_id);
        assert_eq!(tracker.active_count("p"), MAX_GUI_MUTATION_RULES_PER_PLUGIN);

        // Exceeding active cap with a new rule must fail with QuotaExceeded.
        let overflow = make_gui_hide_rule("p", "rule-overflow", "target");
        assert!(matches!(
            tracker.check_can_upsert(&overflow),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Removing a rule frees a slot.
        tracker.record_removed("p", "rule-0");
        assert_eq!(tracker.active_count("p"), MAX_GUI_MUTATION_RULES_PER_PLUGIN - 1);
        tracker.check_can_upsert(&overflow).unwrap();
        tracker.record_upserted("p", overflow.rule_id.clone());

        // Clearing active rules frees all slots.
        tracker.clear_active("p");
        assert_eq!(tracker.active_count("p"), 0);

        // Staged ops account for removals and clearAll before checking the next upsert.
        let ids: Vec<String> = (0..MAX_GUI_MUTATION_RULES_PER_PLUGIN)
            .map(|i| format!("staged-{i}"))
            .collect();
        let mut ops: Vec<GuiMutationQuotaOp<'_>> = ids
            .iter()
            .map(|id| GuiMutationQuotaOp::Upsert(id.as_str()))
            .collect();
        let extra = make_gui_hide_rule("p", "staged-extra", "target");
        assert!(matches!(
            tracker.check_staged_upsert("p", ops.iter().copied(), &extra),
            Err(BridgeError::QuotaExceeded(_))
        ));

        ops.push(GuiMutationQuotaOp::Remove("staged-0"));
        assert!(tracker.check_staged_upsert("p", ops.iter().copied(), &extra).is_ok());

        ops.push(GuiMutationQuotaOp::Upsert("staged-extra"));
        ops.push(GuiMutationQuotaOp::ClearAll);
        let after_clear = make_gui_hide_rule("p", "staged-after-clear", "target");
        assert!(tracker.check_staged_upsert("p", ops.iter().copied(), &after_clear).is_ok());
    }

    #[test]
    fn context_menu_item_spec_validate_enforces_required_fields_and_bounds() {
        let base = ContextMenuItemSpec {
            item_id: "item-1".to_owned(),
            plugin_id: "plugin-a".to_owned(),
            menus: vec![MenuType::Message],
            label: "Inspect".to_owned(),
            icon: Some("icon.svg".to_owned()),
            danger: false,
            disabled: false,
            has_filter: false,
            handler_id: 1,
        };
        assert!(base.validate().is_ok());

        let max_str = "x".repeat(MAX_CONTEXT_MENU_STRING_LEN);
        let at_limit = ContextMenuItemSpec {
            item_id: max_str.clone(),
            plugin_id: max_str.clone(),
            menus: vec![MenuType::Message; MAX_CONTEXT_MENU_MENUS],
            label: max_str.clone(),
            icon: Some(max_str),
            ..base.clone()
        };
        assert!(at_limit.validate().is_ok());

        let too_long = "x".repeat(MAX_CONTEXT_MENU_STRING_LEN + 1);
        for invalid in [
            ContextMenuItemSpec { item_id: " ".to_owned(), ..base.clone() },
            ContextMenuItemSpec { item_id: too_long.clone(), ..base.clone() },
            ContextMenuItemSpec { plugin_id: too_long.clone(), ..base.clone() },
            ContextMenuItemSpec { label: "  ".to_owned(), ..base.clone() },
            ContextMenuItemSpec { label: too_long.clone(), ..base.clone() },
            ContextMenuItemSpec { icon: Some(too_long), ..base.clone() },
            ContextMenuItemSpec { menus: Vec::new(), ..base.clone() },
            ContextMenuItemSpec {
                menus: vec![MenuType::Message; MAX_CONTEXT_MENU_MENUS + 1],
                ..base.clone()
            },
        ] {
            assert!(invalid.validate().is_err(), "expected invalid spec: {invalid:?}");
        }
    }
}
