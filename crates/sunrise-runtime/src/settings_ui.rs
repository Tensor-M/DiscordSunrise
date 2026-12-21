use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use sunrise_abi::{
    BindTarget, ColorValue, Edges, FlexDir, HandlerId, NodeId, PluginSettingDef, SettingOptionType,
    SettingSelectChoice, StyleProps, UiEvent, UiNode, WidgetType,
};

use crate::error::RuntimeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtendedOptionType {
    Boolean,
    String,
    Number,
    Integer,
    Slider,
    Select,
    Color,
    Keybind,
    Secret,
    Button,
    Custom,
    Component,
}

impl From<SettingOptionType> for ExtendedOptionType {
    fn from(value: SettingOptionType) -> Self {
        match value {
            SettingOptionType::Boolean => Self::Boolean,
            SettingOptionType::String => Self::String,
            SettingOptionType::Number => Self::Number,
            SettingOptionType::Integer => Self::Integer,
            SettingOptionType::Slider => Self::Slider,
            SettingOptionType::Select => Self::Select,
            SettingOptionType::Color => Self::Color,
            SettingOptionType::Component => Self::Component,
            SettingOptionType::Secret => Self::Secret,
            SettingOptionType::Keybind => Self::Keybind,
            SettingOptionType::Button => Self::Button,
            SettingOptionType::Custom => Self::Custom,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PluginSettingSchema {
    pub key: String,
    pub label: String,
    pub description: String,
    pub option_type: ExtendedOptionType,
    pub default_json: String,
    pub choices: Vec<SettingSelectChoice>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub restart_needed: bool,
}

impl From<&PluginSettingDef> for PluginSettingSchema {
    fn from(def: &PluginSettingDef) -> Self {
        Self {
            key: def.key.clone(),
            label: def.label.clone(),
            description: def.description.clone(),
            option_type: def.option_type.into(),
            default_json: def.default_json.clone(),
            choices: def.choices.clone(),
            min: def.min,
            max: def.max,
            step: def.step,
            restart_needed: def.restart_needed,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SettingHandlerBinding {
    pub handler_id: HandlerId,
    pub key: String,
    pub option_type: ExtendedOptionType,
    pub node_id: NodeId,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedSettingsForm {
    pub plugin_id: String,
    pub root: NodeId,
    pub nodes: Vec<UiNode>,
    pub bindings: Vec<SettingHandlerBinding>,
}

impl GeneratedSettingsForm {
    pub fn apply_event(&self, handler_id: HandlerId, event: &UiEvent) -> Result<(String, String), RuntimeError> {
        let binding = self
            .bindings
            .iter()
            .find(|b| b.handler_id == handler_id)
            .ok_or_else(|| {
                RuntimeError::InvalidArgument(format!("unknown settings handler {handler_id}"))
            })?;
        let json = match (binding.option_type, event) {
            (ExtendedOptionType::Boolean, UiEvent::Toggle(b)) => serde_json::to_string(b)?,
            (
                ExtendedOptionType::String | ExtendedOptionType::Secret,
                UiEvent::Input(s) | UiEvent::Submit(s),
            ) => serde_json::to_string(s)?,
            (ExtendedOptionType::Number, UiEvent::Input(s) | UiEvent::Submit(s)) => {
                let n: f64 = s.trim().parse().map_err(|_| {
                    RuntimeError::InvalidArgument(format!("invalid number for '{}': {s}", binding.key))
                })?;
                serde_json::to_string(&n)?
            }
            (ExtendedOptionType::Integer, UiEvent::Input(s) | UiEvent::Submit(s)) => {
                let n: i64 = s.trim().parse().map_err(|_| {
                    RuntimeError::InvalidArgument(format!("invalid integer for '{}': {s}", binding.key))
                })?;
                serde_json::to_string(&n)?
            }
            (ExtendedOptionType::Slider, UiEvent::Slider(v)) => serde_json::to_string(v)?,
            (
                ExtendedOptionType::Select,
                UiEvent::Select(v) | UiEvent::Radio(v) | UiEvent::TabChange(v),
            ) => serde_json::to_string(v)?,
            (ExtendedOptionType::Color, UiEvent::Input(s) | UiEvent::Submit(s)) => {
                serde_json::to_string(s.trim())?
            }
            (ExtendedOptionType::Keybind, UiEvent::Input(s) | UiEvent::Submit(s)) => {
                serde_json::to_string(s.trim())?
            }
            (ExtendedOptionType::Keybind, UiEvent::Click) => serde_json::to_string("capture")?,
            (ExtendedOptionType::Button, UiEvent::Click) => serde_json::to_string(&true)?,
            _ => {
                return Err(RuntimeError::InvalidArgument(format!(
                    "incompatible ui event for setting '{}' ({:?})",
                    binding.key, binding.option_type
                )));
            }
        };
        Ok((binding.key.clone(), json))
    }
}

pub fn generate_settings_form_from_defs(
    plugin_id: &str,
    defs: &[PluginSettingDef],
    current_values: &BTreeMap<String, String>,
    first_handler_id: HandlerId,
) -> GeneratedSettingsForm {
    let schemas: Vec<PluginSettingSchema> = defs.iter().map(PluginSettingSchema::from).collect();
    generate_settings_form(plugin_id, &schemas, current_values, first_handler_id)
}

pub fn generate_settings_form(
    plugin_id: &str,
    schemas: &[PluginSettingSchema],
    current_values: &BTreeMap<String, String>,
    first_handler_id: HandlerId,
) -> GeneratedSettingsForm {
    let mut nodes = Vec::new();
    let mut bindings = Vec::new();
    let mut next_node_id: NodeId = 1;
    let mut next_handler_id: HandlerId = first_handler_id;
    let mut alloc_node = || {
        let id = next_node_id;
        next_node_id += 1;
        id
    };

    let root_id = alloc_node();
    let mut row_ids = Vec::with_capacity(schemas.len());

    for schema in schemas {
        let raw_value = current_values
            .get(&schema.key)
            .map(String::as_str)
            .unwrap_or(schema.default_json.as_str());

        let row_id = alloc_node();
        let meta_col_id = alloc_node();
        let label_id = alloc_node();
        let mut meta_children = vec![label_id];

        nodes.push(UiNode {
            id: label_id,
            widget_type: WidgetType::Text(schema.label.clone()),
            style: StyleProps {
                font_size: Some(14.0),
                font_weight: Some(600),
                fg: Some(ColorValue::Token("text.primary".to_owned())),
                ..StyleProps::default()
            },
            classes: vec!["sunrise-setting-label".to_owned()],
            ..UiNode::default()
        });

        if !schema.description.is_empty() {
            let desc_id = alloc_node();
            meta_children.push(desc_id);
            nodes.push(UiNode {
                id: desc_id,
                widget_type: WidgetType::Text(schema.description.clone()),
                style: StyleProps {
                    font_size: Some(12.0),
                    fg: Some(ColorValue::Token("text.muted".to_owned())),
                    ..StyleProps::default()
                },
                classes: vec!["sunrise-setting-desc".to_owned()],
                ..UiNode::default()
            });
        }

        nodes.push(UiNode {
            id: meta_col_id,
            widget_type: WidgetType::Column,
            style: StyleProps {
                direction: Some(FlexDir::Column),
                gap: Some(2.0),
                ..StyleProps::default()
            },
            classes: vec!["sunrise-setting-meta".to_owned()],
            children: meta_children,
            ..UiNode::default()
        });

        let mut row_children = vec![meta_col_id];
        let control_id = alloc_node();
        let handler_id = next_handler_id;
        next_handler_id += 1;
        let setting_bind = Some(BindTarget::Setting {
            plugin_id: plugin_id.to_owned(),
            key: schema.key.clone(),
        });

        match schema.option_type {
            ExtendedOptionType::Boolean => {
                let checked = serde_json::from_str::<bool>(raw_value).unwrap_or(false);
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Toggle(checked),
                    classes: vec!["sunrise-setting-toggle".to_owned()],
                    on_change: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(control_id);
            }
            ExtendedOptionType::String | ExtendedOptionType::Secret => {
                let value = parse_string_setting(raw_value);
                let is_secret = schema.option_type == ExtendedOptionType::Secret;
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Input {
                        value,
                        placeholder: schema.label.clone(),
                        password: is_secret,
                    },
                    style: StyleProps {
                        width: Some(220.0),
                        ..StyleProps::default()
                    },
                    classes: vec![if is_secret {
                        "sunrise-setting-secret".to_owned()
                    } else {
                        "sunrise-setting-input".to_owned()
                    }],
                    on_change: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(control_id);
            }
            ExtendedOptionType::Number | ExtendedOptionType::Integer => {
                let value = raw_value.trim().trim_matches('"').to_owned();
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Input {
                        value,
                        placeholder: "0".to_owned(),
                        password: false,
                    },
                    style: StyleProps {
                        width: Some(140.0),
                        monospace: Some(true),
                        ..StyleProps::default()
                    },
                    classes: vec!["sunrise-setting-number".to_owned()],
                    on_change: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(control_id);
            }
            ExtendedOptionType::Slider => {
                let min = schema.min.unwrap_or(0.0) as f32;
                let max = schema.max.unwrap_or(100.0) as f32;
                let step = schema.step.unwrap_or(1.0) as f32;
                let value = serde_json::from_str::<f32>(raw_value)
                    .unwrap_or(min)
                    .clamp(min, max);
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Slider {
                        value,
                        min,
                        max,
                        step,
                    },
                    style: StyleProps {
                        width: Some(180.0),
                        ..StyleProps::default()
                    },
                    classes: vec!["sunrise-setting-slider".to_owned()],
                    on_change: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(control_id);
            }
            ExtendedOptionType::Select => {
                let selected = parse_string_setting(raw_value);
                let options = schema
                    .choices
                    .iter()
                    .map(|c| (c.value.clone(), c.label.clone()))
                    .collect();
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Select { selected, options },
                    style: StyleProps {
                        width: Some(200.0),
                        ..StyleProps::default()
                    },
                    classes: vec!["sunrise-setting-select".to_owned()],
                    on_change: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(control_id);
            }
            ExtendedOptionType::Color => {
                let value = parse_string_setting(raw_value);
                let swatch_id = alloc_node();
                nodes.push(UiNode {
                    id: swatch_id,
                    widget_type: WidgetType::Badge(" ".to_owned()),
                    style: StyleProps {
                        width: Some(20.0),
                        height: Some(20.0),
                        radius: Some(4.0),
                        bg: crate::template_eval::parse_color_value(&value),
                        border_width: Some(1.0),
                        border_color: Some(ColorValue::Token("bg.accent".to_owned())),
                        ..StyleProps::default()
                    },
                    classes: vec!["sunrise-setting-color-swatch".to_owned()],
                    ..UiNode::default()
                });
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Input {
                        value,
                        placeholder: "#5865f2".to_owned(),
                        password: false,
                    },
                    style: StyleProps {
                        width: Some(140.0),
                        monospace: Some(true),
                        ..StyleProps::default()
                    },
                    classes: vec!["sunrise-setting-color".to_owned()],
                    on_change: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(swatch_id);
                row_children.push(control_id);
            }
            ExtendedOptionType::Keybind => {
                let shortcut = parse_string_setting(raw_value);
                let label = if shortcut.is_empty() {
                    "Record Keybind".to_owned()
                } else {
                    shortcut
                };
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Button {
                        label,
                        variant: "secondary".to_owned(),
                        disabled: false,
                    },
                    style: StyleProps {
                        monospace: Some(true),
                        ..StyleProps::default()
                    },
                    classes: vec!["sunrise-setting-keybind".to_owned()],
                    on_click: Some(handler_id),
                    on_change: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(control_id);
            }
            ExtendedOptionType::Button => {
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Button {
                        label: schema.label.clone(),
                        variant: "secondary".to_owned(),
                        disabled: false,
                    },
                    classes: vec!["sunrise-setting-button".to_owned()],
                    on_click: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(control_id);
            }
            ExtendedOptionType::Component | ExtendedOptionType::Custom => {
                nodes.push(UiNode {
                    id: control_id,
                    widget_type: WidgetType::Badge(format!("custom:{}", schema.key)),
                    classes: vec![if schema.option_type == ExtendedOptionType::Custom {
                        "sunrise-setting-custom".to_owned()
                    } else {
                        "sunrise-setting-component".to_owned()
                    }],
                    on_click: Some(handler_id),
                    bind: setting_bind,
                    ..UiNode::default()
                });
                bindings.push(SettingHandlerBinding {
                    handler_id,
                    key: schema.key.clone(),
                    option_type: schema.option_type,
                    node_id: control_id,
                });
                row_children.push(control_id);
            }
        }

        nodes.push(UiNode {
            id: row_id,
            widget_type: WidgetType::Row,
            style: StyleProps {
                direction: Some(FlexDir::Row),
                gap: Some(12.0),
                padding: Some(Edges::symmetric(8.0, 12.0)),
                radius: Some(6.0),
                bg: Some(ColorValue::Token("bg.secondary".to_owned())),
                ..StyleProps::default()
            },
            classes: vec!["sunrise-setting-row".to_owned()],
            children: row_children,
            ..UiNode::default()
        });
        row_ids.push(row_id);
    }

    nodes.push(UiNode {
        id: root_id,
        widget_type: WidgetType::Column,
        style: StyleProps {
            direction: Some(FlexDir::Column),
            gap: Some(8.0),
            padding: Some(Edges::all(12.0)),
            ..StyleProps::default()
        },
        classes: vec![
            "sunrise-settings-form".to_owned(),
            format!("sunrise-plugin-{plugin_id}"),
        ],
        children: row_ids,
        ..UiNode::default()
    });

    GeneratedSettingsForm {
        plugin_id: plugin_id.to_owned(),
        root: root_id,
        nodes,
        bindings,
    }
}

fn parse_string_setting(raw: &str) -> String {
    serde_json::from_str::<String>(raw).unwrap_or_else(|_| raw.trim().to_owned())
}
