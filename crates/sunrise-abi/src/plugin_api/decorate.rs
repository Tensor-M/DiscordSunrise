use serde::{Deserialize, Serialize};

use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::{HandlerId, NodeId, StyleProps, UiNode};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecorationPlace {
    #[default]
    End,
    Name,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecoratorSpec {
    pub plugin_id: String,
    pub handler_id: HandlerId,
    pub prefix: String,
    #[serde(default)]
    pub place: DecorationPlace,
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
}

fn unavailable() -> BridgeError {
    BridgeError::Unavailable("drawing on rows and messages".to_owned())
}
