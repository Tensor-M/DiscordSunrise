use serde::Deserialize;
use sunrise_abi::{ContextMenuItemSpec, MenuTarget, MenuType};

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
        item: ContextMenuItemSpec,
        target: MenuTarget,
    ) -> Result<Option<ContextMenuItemSpec>, RuntimeError> {
        #[cfg(test)]
        dispatch_metrics::record_serialize();
        let target_json = serde_json::to_string(&target)?;
        let plugin_id = item.plugin_id.clone();
        self.fit_menu_items(&plugin_id, vec![item], &target_json)?
            .into_iter()
            .next()
            .unwrap_or(Ok(None))
    }

    pub fn fit_menu_items(
        &self,
        plugin_id: &str,
        items: Vec<ContextMenuItemSpec>,
        target_json: &str,
    ) -> Result<Vec<Result<Option<ContextMenuItemSpec>, RuntimeError>>, RuntimeError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let plugin = {
            let plugins = self.plugins.lock();
            let plugin = plugins
                .get(plugin_id)
                .ok_or_else(|| RuntimeError::PluginNotFound(plugin_id.to_owned()))?;
            plugin.as_ref_handle()
        };
        #[cfg(test)]
        dispatch_metrics::record_call_dispatcher();
        let Some(_running) = RunningContext::enter(&plugin.context) else {
            return Ok((0..items.len()).map(|_| Ok(None)).collect());
        };
        let total = items.len();
        let results = plugin.context.with(|ctx| {
            let mut out = Vec::with_capacity(total);
            for mut item in items {
                let answer = (|| {
                    let _deadline = plugin.start_call(&ctx)?;
                    let res =
                        plugin.dispatch_in(&ctx, "menu_filter", &item.item_id, Some(target_json));
                    promises::run_jobs(&ctx, &plugin.watchdog);
                    res
                })();
                match answer {
                    Ok(None) => out.push(Ok(None)),
                    Ok(Some(ref s)) if s == "false" => out.push(Ok(None)),
                    Ok(Some(ref s)) if s == "true" => {
                        out.push(Ok(Some(item).filter(|item| !item.label.trim().is_empty())));
                    }
                    Ok(Some(look)) => match serde_json::from_str::<Look>(&look) {
                        Ok(look) => {
                            item.label = look.label.unwrap_or(item.label);
                            item.icon = look.icon.or(item.icon);
                            item.danger = look.danger.unwrap_or(item.danger);
                            item.disabled = look.disabled.unwrap_or(item.disabled);
                            out.push(Ok(Some(item).filter(|item| !item.label.trim().is_empty())));
                        }
                        Err(err) => out.push(Err(err.into())),
                    },
                    Err(RuntimeError::Timeout { timeout_ms }) => {
                        out.push(Err(RuntimeError::Timeout { timeout_ms }));
                        while out.len() < total {
                            out.push(Err(RuntimeError::Timeout { timeout_ms }));
                        }
                        break;
                    }
                    Err(err) => out.push(Err(err)),
                }
            }
            out
        });
        Ok(results)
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
            let mut item: ContextMenuItemSpec =
                serde_json::from_str(&item_json).map_err(|e| throw_js(&ctx, e.into()))?;
            item.plugin_id = st.plugin_id.clone();
            let filter = filter.0.flatten();
            item.has_filter = filter.is_some();
            let filters: Object = ctx.globals().get(FILTERS)?;
            match filter {
                Some(filter) => filters.set(&item.item_id, filter)?,
                None => filters.remove(&item.item_id)?,
            }
            if st.is_staging() {
                st.pending.lock().context_menu_items.push(item);
                return Ok(());
            }
            st.bridge.add_context_menu_item(item).map_err(|e| throw_js(&ctx, e.into()))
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
