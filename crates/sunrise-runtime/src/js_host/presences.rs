use sunrise_abi::{BridgeError, HandlerId, MAX_PRESENCE_WATCHERS_PER_PLUGIN};

use super::exact_json::to_exact_json;
use super::*;

pub(super) fn add_to<'js>(
    ctx: &Ctx<'js>,
    store: &Object<'js>,
    state: Arc<PluginHostState>,
) -> Result<(), RuntimeError> {
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    store
        .set(
            "listPresences",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>,
                      ids: rquickjs::function::Opt<Option<String>>|
                      -> rquickjs::Result<String> {
                    let list = || -> Result<String, RuntimeError> {
                        st.broker
                            .require(PluginPermission::STORE_READ, "store.listPresences")?;
                        let Some(ids) = ids.0.flatten() else {
                            return Ok(to_exact_json(&st.bridge.list_presences())?);
                        };
                        let ids: Vec<String> = serde_json::from_str(&ids)?;
                        let mut presences = Vec::new();
                        for id in &ids {
                            presences.extend(st.bridge.get_presence(parse_snowflake(id)?));
                        }
                        Ok(to_exact_json(&presences)?)
                    };
                    list().map_err(|e| throw_js(&ctx, e))
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "watchPresences",
            Function::new(
                ctx.clone(),
                move |ctx: Ctx<'js>, handler_id: HandlerId| -> rquickjs::Result<()> {
                    let watch = || -> Result<(), RuntimeError> {
                        st.broker
                            .require(PluginPermission::STORE_READ, "store.onPresences")?;
                        if st.is_staging() {
                            let mut pending = st.pending.lock();
                            if pending.presence_handlers.contains(&handler_id) {
                                return Ok(());
                            }
                            if pending.presence_handlers.len() >= MAX_PRESENCE_WATCHERS_PER_PLUGIN {
                                return Err(BridgeError::QuotaExceeded(format!(
                                    "plugin {} exceeded max presence watcher count of {MAX_PRESENCE_WATCHERS_PER_PLUGIN}",
                                    st.plugin_id
                                ))
                                .into());
                            }
                            pending.presence_handlers.push(handler_id);
                            return Ok(());
                        }
                        {
                            let active = st.presence_handlers.lock();
                            if active.contains(&handler_id) {
                                return Ok(());
                            }
                            if active.len() >= MAX_PRESENCE_WATCHERS_PER_PLUGIN {
                                return Err(BridgeError::QuotaExceeded(format!(
                                    "plugin {} exceeded max presence watcher count of {MAX_PRESENCE_WATCHERS_PER_PLUGIN}",
                                    st.plugin_id
                                ))
                                .into());
                            }
                        }
                        st.bridge.watch_presences(&st.plugin_id, handler_id)?;
                        st.presence_handlers.lock().insert(handler_id);
                        Ok(())
                    };
                    watch().map_err(|e| throw_js(&ctx, e))
                },
            )
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state.clone();
    store
        .set(
            "takeChangedPresences",
            Function::new(ctx.clone(), move |handler_id: HandlerId| -> Vec<String> {
                let changed = st.bridge.take_changed_presences(&st.plugin_id, handler_id);
                changed.iter().map(ToString::to_string).collect()
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    let st = state;
    store
        .set(
            "unwatchPresences",
            Function::new(ctx.clone(), move |handler_id: HandlerId| {
                if st.is_staging() {
                    let mut pending = st.pending.lock();
                    pending.presence_handlers.retain(|waiting| *waiting != handler_id);
                    return;
                }
                st.presence_handlers.lock().remove(&handler_id);
                st.bridge.unwatch_presences(&st.plugin_id, handler_id);
            })
            .map_err(make_err)?,
        )
        .map_err(make_err)?;

    Ok(())
}
