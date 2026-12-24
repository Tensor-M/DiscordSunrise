use serde::Deserialize;
use sunrise_abi::{
    Decoration, DecorationPlace, DecoratorSpec, HandlerId, NodeId, StyleProps,
};

use super::*;

#[derive(Default)]
pub(super) struct Pending(Vec<DecoratorSpec>);

impl Pending {
    pub(super) fn commit(self, bridge: &dyn HostBridge) -> Result<(), RuntimeError> {
        for decorator in self.0 {
            bridge.add_decorator(decorator)?;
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
                  beside: rquickjs::function::Opt<Option<String>>|
                  -> rquickjs::Result<()> {
                st.broker
                    .require(PluginPermission::UI_SLOTS, "gui.decorate")
                    .map_err(|e| throw_js(&ctx, e))?;
                let decorator = DecoratorSpec {
                    plugin_id: st.plugin_id.clone(),
                    handler_id,
                    prefix,
                    place: match beside.0.flatten().as_deref() {
                        Some("name") => DecorationPlace::Name,
                        _ => DecorationPlace::End,
                    },
                };
                if st.is_staging() {
                    st.pending.lock().decorators.0.push(decorator);
                    return Ok(());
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
                    let ids: Option<Vec<String>> =
                        ids.as_deref().map(serde_json::from_str).transpose()?;
                    let ids = ids
                        .map(|ids| ids.iter().map(|id| parse_id(id)).collect::<Result<_, _>>())
                        .transpose()?;
                    Ok(st.bridge.refresh_decorations(&st.plugin_id, handler_id, ids)?)
                };
                refresh().map_err(|e| throw_js(&ctx, e))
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
                    pending.decorators.0.retain(|added| added.handler_id != handler_id);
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
