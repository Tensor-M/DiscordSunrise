use serde::Deserialize;
use sunrise_abi::{
    Decoration, DecorationPlace, DecoratorSpec, HandlerId, MAX_DECORATOR_PLACE_JSON_BYTES,
    MAX_DECORATORS_PER_PLUGIN, NodeId, StyleProps,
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
    ) -> Result<(), RuntimeError> {
        for decorator in self.decorators {
            bridge.add_decorator(decorator)?;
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
                let place = match (place.0.flatten(), beside.0.flatten().as_deref()) {
                    (Some(place), _) => {
                        if place.len() > MAX_DECORATOR_PLACE_JSON_BYTES {
                            return Err(throw_js(
                                &ctx,
                                RuntimeError::InvalidArgument(format!(
                                    "decorator place JSON exceeds maximum size of {MAX_DECORATOR_PLACE_JSON_BYTES} bytes"
                                )),
                            ));
                        }
                        serde_json::from_str(&place).map_err(|e| throw_js(&ctx, e.into()))?
                    }
                    (None, Some("name")) => DecorationPlace::Name,
                    _ => DecorationPlace::End,
                };
                let decorator = DecoratorSpec {
                    plugin_id: st.plugin_id.clone(),
                    handler_id,
                    prefix,
                    place,
                };
                decorator
                    .validate()
                    .map_err(|e| throw_js(&ctx, RuntimeError::InvalidArgument(e)))?;
                if st.is_staging() {
                    {
                        let mut pending = st.pending.lock();
                        let decorators = &mut pending.decorators.decorators;
                        if let Some(existing) =
                            decorators.iter_mut().find(|d| d.handler_id == decorator.handler_id)
                        {
                            *existing = decorator;
                            return Ok(());
                        }
                        if decorators.len() < MAX_DECORATORS_PER_PLUGIN {
                            decorators.push(decorator);
                            return Ok(());
                        }
                    }
                    return Err(throw_js(
                        &ctx,
                        RuntimeError::InvalidArgument(format!(
                            "a plugin can have {MAX_DECORATORS_PER_PLUGIN} decorators"
                        )),
                    ));
                }
                st.bridge
                    .add_decorator(decorator)
                    .map_err(|e| throw_js(&ctx, e.into()))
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
                if st.is_staging() {
                    return Ok(());
                }
                let refresh = || -> Result<(), RuntimeError> {
                    let ids = parse_ids(ids.as_deref())?;
                    Ok(st.bridge.refresh_decorations(&st.plugin_id, handler_id, ids)?)
                };
                refresh().map_err(|e| throw_js(&ctx, e))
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
                    .map_err(|e| throw_js(&ctx, e.into()))
            },
        )
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    Ok(())
}
