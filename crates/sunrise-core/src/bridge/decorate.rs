use sunrise_abi::{
    BridgeError, Decoration, DecoratorSpec, HandlerId, MAX_DECORATIONS_PER_BATCH, RowDecorator,
    ShadowStoreReader, Snowflake, validate_decorator_spec,
};
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::menu_translate::{
    hide_menu_translate, is_menu_translate_hook_installed, show_menu_translate,
};

use super::SunriseHostBridge;

impl RowDecorator for SunriseHostBridge {
    fn can_replace_status_dots(&self) -> bool {
        sunrise_gpui::avatar_dots::can_replace_dots()
    }

    fn add_decorator(&self, decorator: DecoratorSpec) -> Result<(), BridgeError> {
        validate_decorator_spec(&decorator)?;
        let store = self.shadow_store.clone();
        global_decorations().set_own_user(move || store.current_user_id());
        global_decorations().add(decorator)
    }

    fn set_decorations(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        mut drawn: Vec<Decoration>,
    ) -> Result<(), BridgeError> {
        if drawn.len() > MAX_DECORATIONS_PER_BATCH {
            return Err(BridgeError::InvalidArgument(format!(
                "set_decorations batch exceeds maximum of {MAX_DECORATIONS_PER_BATCH} decorations (got {})",
                drawn.len()
            )));
        }
        for decoration in &mut drawn {
            self.rewrite_node_handlers(plugin_id, &mut decoration.nodes);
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
        if let Some(ref ids) = ids
            && ids.len() > MAX_DECORATIONS_PER_BATCH
        {
            return Err(BridgeError::InvalidArgument(format!(
                "refresh_decorations batch exceeds maximum of {MAX_DECORATIONS_PER_BATCH} IDs (got {})",
                ids.len()
            )));
        }
        global_decorations().refresh(plugin_id, handler_id, ids);
        Ok(())
    }

    fn remove_decorator(&self, plugin_id: &str, handler_id: HandlerId) -> Result<(), BridgeError> {
        global_decorations().remove(plugin_id, handler_id);
        Ok(())
    }

    fn can_show_menu_translate(&self) -> bool {
        is_menu_translate_hook_installed()
    }

    fn show_menu_translate(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        show_menu_translate(plugin_id, handler_id).map_err(BridgeError::PermissionDenied)
    }

    fn hide_menu_translate(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        hide_menu_translate(plugin_id, Some(handler_id));
        Ok(())
    }
}
