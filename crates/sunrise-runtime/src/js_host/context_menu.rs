use serde::Deserialize;
use sunrise_abi::{
    ContextMenuItemSpec, MAX_CONTEXT_MENU_ITEMS_PER_PLUGIN, MAX_CONTEXT_MENU_SPEC_JSON_BYTES,
    MenuTarget, MenuType,
};

use super::*;

const FILTERS: &str = "__sunrise_menu_filters";

#[derive(Deserialize)]
struct Look {
    label: Option<String>,
    icon: Option<String>,
    danger: Option<bool>,
    disabled: Option<bool>,
}

impl JsHost {
    pub fn fit_menu_item(
        &self,
        mut item: ContextMenuItemSpec,
        target: MenuTarget,
    ) -> Result<Option<ContextMenuItemSpec>, RuntimeError> {
        let plugin = {
            let plugins = self.plugins.lock();
            let plugin = plugins
                .get(&item.plugin_id)
                .ok_or_else(|| RuntimeError::PluginNotFound(item.plugin_id.clone()))?;
            plugin.as_ref_handle()
        };
        let target = serde_json::to_string(&target)?;
        let answer = plugin.call_dispatcher("menu_filter", &item.item_id, Some(&target))?;
        match answer.as_deref() {
            None | Some("false") => return Ok(None),
            Some("true") => {}
            Some(look) => {
                if look.len() > MAX_CONTEXT_MENU_SPEC_JSON_BYTES {
                    return Err(RuntimeError::InvalidArgument(format!(
                        "menu filter response exceeds maximum size of {MAX_CONTEXT_MENU_SPEC_JSON_BYTES} bytes"
                    )));
                }
                let look: Look = serde_json::from_str(look)?;
                item.label = look.label.unwrap_or(item.label);
                item.icon = look.icon.or(item.icon);
                item.danger = look.danger.unwrap_or(item.danger);
                item.disabled = look.disabled.unwrap_or(item.disabled);
            }
        }
        if item.label.trim().is_empty() {
            return Ok(None);
        }
        item.validate().map_err(RuntimeError::InvalidArgument)?;
        Ok(Some(item))
    }
}

pub(super) fn add_to<'js>(
    ctx: &Ctx<'js>,
    gui: &Object<'js>,
    state: Arc<PluginHostState>,
) -> Result<(), RuntimeError> {
    add_functions(ctx, gui, state).map_err(|e| RuntimeError::QuickJs(e.to_string()))
}

fn add_functions<'js>(
    ctx: &Ctx<'js>,
    gui: &Object<'js>,
    state: Arc<PluginHostState>,
) -> rquickjs::Result<()> {
    ctx.globals().set(FILTERS, Object::new(ctx.clone())?)?;

    let st = state.clone();
    let can_add = Function::new(ctx.clone(), move |menu: String| {
        serde_json::from_value::<MenuType>(menu.into())
            .is_ok_and(|menu| st.bridge.can_add_context_menu_item(menu))
    })?;
    gui.set("canAddContextMenuItem", can_add)?;

    let st = state.clone();
    let add = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              item_json: String,
              filter: rquickjs::function::Opt<Option<Function<'js>>>|
              -> rquickjs::Result<()> {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.addContextMenuItem")
                .map_err(|e| throw_js(&ctx, e))?;
            if item_json.len() > MAX_CONTEXT_MENU_SPEC_JSON_BYTES {
                return Err(throw_js(
                    &ctx,
                    RuntimeError::InvalidArgument(format!(
                        "context menu item JSON exceeds maximum size of {MAX_CONTEXT_MENU_SPEC_JSON_BYTES} bytes"
                    )),
                ));
            }
            let mut item: ContextMenuItemSpec =
                serde_json::from_str(&item_json).map_err(|e| throw_js(&ctx, e.into()))?;
            item.plugin_id = st.plugin_id.clone();
            let filter = filter.0.flatten();
            item.has_filter = filter.is_some();
            item.validate()
                .map_err(|e| throw_js(&ctx, RuntimeError::InvalidArgument(e)))?;
            let item_id = item.item_id.clone();
            if st.is_staging() {
                let mut pending = st.pending.lock();
                if let Some(existing) = pending
                    .context_menu_items
                    .iter_mut()
                    .find(|existing| existing.item_id == item.item_id)
                {
                    *existing = item;
                } else if pending.context_menu_items.len() >= MAX_CONTEXT_MENU_ITEMS_PER_PLUGIN {
                    return Err(throw_js(
                        &ctx,
                        RuntimeError::InvalidArgument(format!(
                            "a plugin can have {MAX_CONTEXT_MENU_ITEMS_PER_PLUGIN} menu items"
                        )),
                    ));
                } else {
                    pending.context_menu_items.push(item);
                }
            } else {
                st.bridge
                    .add_context_menu_item(item)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
            }
            let filters: Object = ctx.globals().get(FILTERS)?;
            match filter {
                Some(filter) => filters.set(&item_id, filter)?,
                None => filters.remove(&item_id)?,
            }
            Ok(())
        },
    )?;
    gui.set("addContextMenuItem", add)?;

    let remove = Function::new(ctx.clone(), move |ctx: Ctx<'js>, item_id: String| {
        state
            .broker
            .require(PluginPermission::UI_SLOTS, "gui.removeContextMenuItem")
            .map_err(|e| throw_js(&ctx, e))?;
        ctx.globals().get::<_, Object>(FILTERS)?.remove(&item_id)?;
        if state.is_staging() {
            state.pending.lock().context_menu_items.retain(|item| item.item_id != item_id);
            return Ok(());
        }
        state
            .bridge
            .remove_context_menu_item(&state.plugin_id, &item_id)
            .map_err(|e| throw_js(&ctx, e.into()))
    })?;
    gui.set("removeContextMenuItem", remove)
}
