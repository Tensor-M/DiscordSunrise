use sunrise_abi::{
    BridgeError, Decoration, DecoratorSpec, HandlerId, MessageMenuItem, RowDecorator,
    ShadowStoreReader, Snowflake,
};
use sunrise_gpui::decorate::global_decorations;
use sunrise_gpui::expression_menu::{
    add_message_menu_item, can_add_message_menu_items, remove_message_menu_items,
    show_message_menu_item,
};
use sunrise_gpui::menu_translate::{
    hide_menu_translate, is_menu_translate_hook_installed, show_menu_translate,
};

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
        mut drawn: Vec<Decoration>,
    ) -> Result<(), BridgeError> {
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

    fn can_add_message_menu_item(&self) -> bool {
        can_add_message_menu_items()
    }

    fn add_message_menu_item(&self, item: MessageMenuItem) -> Result<(), BridgeError> {
        if item.label.trim().is_empty() {
            return Err(BridgeError::InvalidArgument("a menu item needs a label".to_owned()));
        }
        add_message_menu_item(item);
        Ok(())
    }

    fn show_message_menu_item(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
        ids: Option<Vec<Snowflake>>,
        is_shown: bool,
    ) -> Result<(), BridgeError> {
        show_message_menu_item(plugin_id, handler_id, ids, is_shown);
        Ok(())
    }

    fn remove_message_menu_item(
        &self,
        plugin_id: &str,
        handler_id: HandlerId,
    ) -> Result<(), BridgeError> {
        remove_message_menu_items(plugin_id, Some(handler_id));
        Ok(())
    }
}
