use serde::{Deserialize, Serialize};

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
pub const SLOT_CONTEXT_MENU: &str = "context_menu";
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
    SLOT_CONTEXT_MENU,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextMenuItemSpec {
    pub item_id: String,
    pub plugin_id: String,
    pub label: String,
    pub danger: bool,
    pub handler_id: HandlerId,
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
}
