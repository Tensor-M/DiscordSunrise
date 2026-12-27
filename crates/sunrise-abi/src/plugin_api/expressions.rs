use serde::Serialize;

use crate::bridge::BridgeError;
use crate::store::Snowflake;
use crate::ui::HandlerId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExpressionKind {
    Emoji,
    Sticker,
}

impl ExpressionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Emoji => "emoji",
            Self::Sticker => "sticker",
        }
    }

    pub fn parse(kind: &str) -> Option<Self> {
        match kind {
            "emoji" => Some(Self::Emoji),
            "sticker" => Some(Self::Sticker),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpressionMenuItem {
    pub plugin_id: String,
    pub emoji_label: String,
    pub sticker_label: String,
    pub handler_id: HandlerId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Expression {
    pub kind: ExpressionKind,
    pub id: Snowflake,
    pub is_animated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddExpression {
    pub plugin_id: String,
    pub handler_id: HandlerId,
    pub server: Snowflake,
    pub expression: Expression,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ExpressionServer {
    #[serde(serialize_with = "as_text")]
    pub id: Snowflake,
    pub name: String,
    pub icon: Option<String>,
}

fn as_text<S: serde::Serializer>(id: &Snowflake, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.collect_str(id)
}

fn unavailable() -> BridgeError {
    BridgeError::Unavailable(
        "this version of Discord cannot copy emojis and stickers".to_owned(),
    )
}

pub trait Expressions: Send + Sync {
    fn show_expression_menu_item(&self, _item: ExpressionMenuItem) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn hide_expression_menu_item(&self, _plugin_id: &str) {}

    /// The servers that the user may add emojis and stickers to.
    fn expression_servers(&self) -> Vec<ExpressionServer> {
        Vec::new()
    }

    fn load_server_icons(&self, _plugin_id: &str, _handler_id: HandlerId) {}

    fn load_expression(
        &self,
        _plugin_id: &str,
        _handler_id: HandlerId,
        _expression: Expression,
    ) -> Result<(), BridgeError> {
        Err(unavailable())
    }

    fn add_expression(&self, _request: AddExpression) -> Result<(), BridgeError> {
        Err(unavailable())
    }
}
