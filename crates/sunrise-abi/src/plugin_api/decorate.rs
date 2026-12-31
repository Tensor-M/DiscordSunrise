use serde::{Deserialize, Serialize};

use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::{HandlerId, NodeId, StyleProps, UiNode};

pub const MAX_DECORATORS_PER_PLUGIN: usize = 16;
pub const MAX_DECORATOR_STRING_LEN: usize = 128;
pub const MAX_DECORATION_BEFORE_NAMES: usize = 16;
pub const MAX_DECORATOR_PLACE_JSON_BYTES: usize = 4096;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecorationPlace {
    #[default]
    End,
    Name,
    Before {
        names: Vec<String>,
        #[serde(default)]
        without: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecoratorSpec {
    pub plugin_id: String,
    pub handler_id: HandlerId,
    pub prefix: String,
    #[serde(default)]
    pub place: DecorationPlace,
}

impl DecoratorSpec {
    pub fn validate(&self) -> Result<(), String> {
        if self.plugin_id.len() > MAX_DECORATOR_STRING_LEN {
            return Err(format!(
                "decorator plugin_id exceeds maximum length of {MAX_DECORATOR_STRING_LEN} bytes"
            ));
        }
        if self.prefix.trim().is_empty() {
            return Err("gui.decorate needs the start of a name".to_owned());
        }
        if self.prefix.len() > MAX_DECORATOR_STRING_LEN {
            return Err(format!(
                "decorator prefix exceeds maximum length of {MAX_DECORATOR_STRING_LEN} bytes"
            ));
        }
        if let DecorationPlace::Before { names, without } = &self.place {
            if names.len() > MAX_DECORATION_BEFORE_NAMES {
                return Err(format!(
                    "decorator place.before.names exceeds maximum of {MAX_DECORATION_BEFORE_NAMES} entries"
                ));
            }
            for name in names {
                if name.len() > MAX_DECORATOR_STRING_LEN {
                    return Err(format!(
                        "decorator place.before.names entry exceeds maximum length of {MAX_DECORATOR_STRING_LEN} bytes"
                    ));
                }
            }
            if let Some(without) = without
                && without.len() > MAX_DECORATOR_STRING_LEN
            {
                return Err(format!(
                    "decorator place.before.without exceeds maximum length of {MAX_DECORATOR_STRING_LEN} bytes"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decoration {
    pub id: Snowflake,
    #[serde(default)]
    pub root: Option<NodeId>,
    #[serde(default)]
    pub nodes: Vec<UiNode>,
    #[serde(default)]
    pub style: Option<StyleProps>,
}

pub trait RowDecorator: Send + Sync {
    fn can_replace_status_dots(&self) -> bool {
        false
    }

    fn add_decorator(&self, _decorator: DecoratorSpec) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn set_decorations(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
        _drawn: Vec<Decoration>,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn refresh_decorations(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
        _ids: Option<Vec<Snowflake>>,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn remove_decorator(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn can_show_menu_translate(&self) -> bool {
        false
    }

    fn show_menu_translate(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn hide_menu_translate(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }
}

fn unavailable() -> BridgeError {
    BridgeError::Unavailable("drawing on rows and messages".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_spec() -> DecoratorSpec {
        DecoratorSpec {
            plugin_id: "plugin-a".to_owned(),
            handler_id: 1,
            prefix: "message-username-".to_owned(),
            place: DecorationPlace::Before {
                names: vec!["more".to_owned(), "delete".to_owned()],
                without: Some("more".to_owned()),
            },
        }
    }

    #[test]
    fn decorator_spec_validate_accepts_valid_specs() {
        assert!(valid_spec().validate().is_ok());
        let max_str = "a".repeat(MAX_DECORATOR_STRING_LEN);
        let at_limit = DecoratorSpec {
            plugin_id: max_str.clone(),
            handler_id: 2,
            prefix: max_str.clone(),
            place: DecorationPlace::Before {
                names: vec![max_str.clone(); MAX_DECORATION_BEFORE_NAMES],
                without: Some(max_str),
            },
        };
        assert!(at_limit.validate().is_ok());
    }

    #[test]
    fn decorator_spec_validate_rejects_empty_and_oversized_fields() {
        let too_long = "a".repeat(MAX_DECORATOR_STRING_LEN + 1);

        let mut spec = valid_spec();
        spec.prefix = "   ".to_owned();
        assert!(spec.validate().is_err());

        let mut spec = valid_spec();
        spec.prefix = too_long.clone();
        assert!(spec.validate().is_err());

        let mut spec = valid_spec();
        spec.plugin_id = too_long.clone();
        assert!(spec.validate().is_err());

        let mut spec = valid_spec();
        spec.place = DecorationPlace::Before {
            names: vec!["ok".to_owned(); MAX_DECORATION_BEFORE_NAMES + 1],
            without: None,
        };
        assert!(spec.validate().is_err());

        let mut spec = valid_spec();
        spec.place = DecorationPlace::Before {
            names: vec![too_long.clone()],
            without: None,
        };
        assert!(spec.validate().is_err());

        let mut spec = valid_spec();
        spec.place = DecorationPlace::Before {
            names: vec!["ok".to_owned()],
            without: Some(too_long),
        };
        assert!(spec.validate().is_err());
    }
}
