use sunrise_abi::{
    BridgeError, Decoration, DecoratorSpec, HandlerId, RowDecorator, ShadowStoreReader, Snowflake,
};
use sunrise_gpui::decorate::global_decorations;

use super::SunriseHostBridge;

impl RowDecorator for SunriseHostBridge {
    fn can_replace_status_dots(&self) -> bool {
        sunrise_gpui::avatar_dots::can_replace_dots()
    }

    fn add_decorator(&self, decorator: DecoratorSpec) -> Result<(), BridgeError> {
        if decorator.prefix.is_empty() {
            return Err(BridgeError::InvalidArgument(
                "gui.decorate needs the start of a name".to_owned(),
            ));
        }
        let store = self.shadow_store.clone();
        global_decorations().set_own_user(move || store.current_user_id());
        global_decorations().add(decorator);
        Ok(())
    }

    fn set_decorations(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        drawn: Vec<Decoration>,
    ) -> Result<(), BridgeError> {
        for decoration in &drawn {
            Self::register_node_owners(plugin_id, &decoration.nodes);
        }
        global_decorations().set_drawn(plugin_id, handler_id, drawn);
        Ok(())
    }

    fn refresh_decorations(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        ids: Option<Vec<Snowflake>>,
    ) -> Result<(), BridgeError> {
        global_decorations().refresh(plugin_id, handler_id, ids);
        Ok(())
    }

    fn remove_decorator(&self, plugin_id: &str, handler_id: HandlerId) -> Result<(), BridgeError> {
        global_decorations().remove(plugin_id, handler_id);
        Ok(())
    }
}
