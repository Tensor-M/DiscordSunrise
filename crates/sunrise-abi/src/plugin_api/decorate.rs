use serde::{Deserialize, Serialize};

use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::{HandlerId, NodeId, StyleProps, UiNode};

/// Where on an element a plugin draws.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DecorationPlace {
    #[default]
    End,
    /// Right after the name of the person the element is about. Without a name, at the end of the
    /// element if it is a row, and nowhere if not.
    Name,
}

/// A plugin that draws on every element whose name is `prefix` and an ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecoratorSpec {
    pub plugin_id: String,
    /// The handler that is asked what to draw. It gets the IDs as a JSON list.
    pub handler_id: HandlerId,
    pub prefix: String,
    #[serde(default)]
    pub place: DecorationPlace,
}

/// What a plugin draws for one ID. Nothing if there is no root and no style.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decoration {
    pub id: Snowflake,
    #[serde(default)]
    pub root: Option<NodeId>,
    #[serde(default)]
    pub nodes: Vec<UiNode>,
    /// Changes how the element itself looks.
    #[serde(default)]
    pub style: Option<StyleProps>,
}

/// What plugins draw on rows and messages, by element name.
pub trait RowDecorator: Send + Sync {
    /// Whether `avatar-status-` works: the dot on avatars that shows whether someone is online.
    fn can_replace_status_dots(&self) -> bool {
        false
    }

    fn add_decorator(&self, _decorator: DecoratorSpec) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    /// The answer to what the handler was asked.
    fn set_decorations(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
        _drawn: Vec<Decoration>,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    /// Asks again for these IDs, or for all of them.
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
