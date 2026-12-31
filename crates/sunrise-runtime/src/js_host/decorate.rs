use serde::Deserialize;
use sunrise_abi::{
    BridgeError, Decoration, DecorationPlace, DecoratorQuotaOp, DecoratorSpec, HandlerId,
    MAX_DECORATIONS_PER_BATCH, NodeId, PluginDecoratorQuotaTracker, StyleProps,
};

use super::*;

#[derive(Default)]
pub(super) struct Pending {
    decorators: Vec<DecoratorSpec>,
    menu_translate: Option<HandlerId>,
}

impl Pending {
    pub(super) fn commit(
        self,
        bridge: &dyn HostBridge,
        plugin_id: &str,
        quotas: &Mutex<PluginDecoratorQuotaTracker>,
    ) -> Result<(), RuntimeError> {
        for decorator in self.decorators {
            quotas.lock().check_can_add(&decorator)?;
            let handler_id = decorator.handler_id;
            bridge.add_decorator(decorator)?;
            quotas.lock().record_added(plugin_id, handler_id);
        }
        if let Some(handler_id) = self.menu_translate {
            bridge.show_menu_translate(plugin_id, handler_id)?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Drawn {
    id: String,
    #[serde(default)]
    root: Option<NodeId>,
    #[serde(default)]
    nodes: Vec<UiNode>,
    #[serde(default)]
    style: Option<StyleProps>,
}

fn parse_id(id: &str) -> Result<Snowflake, RuntimeError> {
    id.parse()
        .map_err(|_| RuntimeError::InvalidArgument(format!("not an ID: {id}")))
}

fn parse_ids(ids: Option<&str>) -> Result<Option<Vec<Snowflake>>, RuntimeError> {
    let ids: Option<Vec<String>> = ids.map(serde_json::from_str).transpose()?;
    if let Some(ref ids) = ids
        && ids.len() > MAX_DECORATIONS_PER_BATCH
    {
        return Err(BridgeError::InvalidArgument(format!(
            "gui.refreshDecorations batch exceeds maximum of {MAX_DECORATIONS_PER_BATCH} IDs (got {})",
            ids.len()
        ))
        .into());
    }
    ids.map(|ids| ids.iter().map(|id| parse_id(id)).collect()).transpose()
}

pub(super) fn add_to<'js>(
    ctx: &Ctx<'js>,
    gui: &Object<'js>,
    state: Arc<PluginHostState>,
) -> Result<(), RuntimeError> {
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    gui.set(
        "canReplaceStatusDots",
        Function::new(ctx.clone(), move || st.bridge.can_replace_status_dots()).map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "addDecorator",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>,
                  prefix: String,
                  handler_id: HandlerId,
                  beside: rquickjs::function::Opt<Option<String>>,
                  place: rquickjs::function::Opt<Option<String>>|
                  -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.decorate")
                    .map_err(|e| throw_js(&ctx, e))?;
                let decorator = DecoratorSpec {
                    plugin_id: st.plugin_id.clone(),
                    handler_id,
                    prefix,
                    place: match (place.0.flatten(), beside.0.flatten().as_deref()) {
                        (Some(place), _) => {
                            serde_json::from_str(&place).map_err(|e| throw_js(&ctx, e.into()))?
                        }
                        (None, Some("name")) => DecorationPlace::Name,
                        _ => DecorationPlace::End,
                    },
                };
                if st.is_staging() {
                    let mut pending = st.pending.lock();
                    st.decorator_quotas
                        .lock()
                        .check_staged_add(
                            &st.plugin_id,
                            pending
                                .decorators
                                .decorators
                                .iter()
                                .map(|added| DecoratorQuotaOp::Add(added.handler_id)),
                            &decorator,
                        )
                        .map_err(|e| throw_js(&ctx, e.into()))?;
                    if let Some(existing) = pending
                        .decorators
                        .decorators
                        .iter_mut()
                        .find(|added| added.handler_id == decorator.handler_id)
                    {
                        *existing = decorator;
                    } else {
                        pending.decorators.decorators.push(decorator);
                    }
                    return Ok(());
                }
                st.decorator_quotas
                    .lock()
                    .check_can_add(&decorator)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                st.bridge
                    .add_decorator(decorator)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                st.decorator_quotas
                    .lock()
                    .record_added(&st.plugin_id, handler_id);
                Ok(())
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "setDecorations",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, handler_id: HandlerId, drawn: String| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.setDecorations")
                    .map_err(|e| throw_js(&ctx, e))?;
                let set = || -> Result<(), RuntimeError> {
                    let drawn: Vec<Drawn> = serde_json::from_str(&drawn)?;
                    if drawn.len() > MAX_DECORATIONS_PER_BATCH {
                        return Err(BridgeError::InvalidArgument(format!(
                            "gui.setDecorations batch exceeds maximum of {MAX_DECORATIONS_PER_BATCH} decorations (got {})",
                            drawn.len()
                        ))
                        .into());
                    }
                    let drawn = drawn
                        .into_iter()
                        .map(|mut drawn| {
                            crate::permissions::sanitize_ui_nodes(&mut drawn.nodes, &st.plugin_id);
                            Ok(Decoration {
                                id: parse_id(&drawn.id)?,
                                root: drawn.root,
                                nodes: drawn.nodes,
                                style: drawn.style,
                            })
                        })
                        .collect::<Result<_, RuntimeError>>()?;
                    Ok(st.bridge.set_decorations(&st.plugin_id, handler_id, drawn)?)
                };
                set().map_err(|e| throw_js(&ctx, e))
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "refreshDecorations",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, handler_id: HandlerId, ids: Option<String>| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.refreshDecorations")
                    .map_err(|e| throw_js(&ctx, e))?;
                let ids = parse_ids(ids.as_deref()).map_err(|e| throw_js(&ctx, e))?;
                if st.is_staging() {
                    return Ok(());
                }
                st.bridge
                    .refresh_decorations(&st.plugin_id, handler_id, ids)
                    .map_err(|e| throw_js(&ctx, e.into()))
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "canShowMenuTranslate",
        Function::new(ctx.clone(), move || st.bridge.can_show_menu_translate()).map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "showMenuTranslate",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, handler_id: HandlerId| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.showMenuTranslate")
                    .map_err(|e| throw_js(&ctx, e))?;
                if st.is_staging() {
                    st.pending.lock().decorators.menu_translate = Some(handler_id);
                    return Ok(());
                }
                st.bridge
                    .show_menu_translate(&st.plugin_id, handler_id)
                    .map_err(|e| throw_js(&ctx, e.into()))
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state.clone();
    gui.set(
        "hideMenuTranslate",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, handler_id: HandlerId| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.hideMenuTranslate")
                    .map_err(|e| throw_js(&ctx, e))?;
                if st.is_staging() {
                    let shown = &mut st.pending.lock().decorators.menu_translate;
                    shown.take_if(|shown| *shown == handler_id);
                    return Ok(());
                }
                st.bridge
                    .hide_menu_translate(&st.plugin_id, handler_id)
                    .map_err(|e| throw_js(&ctx, e.into()))
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    let st = state;
    gui.set(
        "removeDecorator",
        Function::new(
            ctx.clone(),
            move |ctx: Ctx<'js>, handler_id: HandlerId| -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.removeDecorator")
                    .map_err(|e| throw_js(&ctx, e))?;
                if st.is_staging() {
                    let mut pending = st.pending.lock();
                    pending.decorators.decorators.retain(|added| added.handler_id != handler_id);
                    return Ok(());
                }
                st.bridge
                    .remove_decorator(&st.plugin_id, handler_id)
                    .map_err(|e| throw_js(&ctx, e.into()))?;
                st.decorator_quotas
                    .lock()
                    .record_removed(&st.plugin_id, handler_id);
                Ok(())
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    Ok(())
}
