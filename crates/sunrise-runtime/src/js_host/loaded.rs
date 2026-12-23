use super::*;

/// Never the name of a gateway event, so only these listeners get what is sent to it.
const LOADED_MESSAGES: &str = "@loaded-messages";

pub(super) fn add_to<'js>(
    ctx: &Ctx<'js>,
    messages: &Object<'js>,
    state: Arc<PluginHostState>,
) -> Result<(), RuntimeError> {
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    let loaded = move |ctx: Ctx<'js>, channel_id: rquickjs::function::Opt<Value<'js>>| -> rquickjs::Result<String> {
        st.broker
            .require(PluginPermission::STORE_READ, "messages.loaded")
            .map_err(|e| throw_js(&ctx, e))?;
        let channel_id = opt_null_string(channel_id)?
            .map(|id| parse_snowflake(&id))
            .transpose()
            .map_err(|e| throw_js(&ctx, e))?;
        let messages = st
            .bridge
            .loaded_messages(channel_id)
            .map_err(|e| throw_js(&ctx, e.into()))?;
        Ok(json_array(&messages))
    };
    messages
        .set("loaded", Function::new(ctx.clone(), loaded).map_err(make_err)?)
        .map_err(make_err)?;

    let st = state.clone();
    let get = move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<Option<String>> {
        st.broker
            .require(PluginPermission::STORE_READ, "messages.get")
            .map_err(|e| throw_js(&ctx, e))?;
        let id = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
        Ok(st.bridge.loaded_message(id).map(|json| json.to_string()))
    };
    messages
        .set("get", Function::new(ctx.clone(), get).map_err(make_err)?)
        .map_err(make_err)?;

    let st = state.clone();
    let keep = move |ctx: Ctx<'js>, id: String| -> rquickjs::Result<bool> {
        st.broker
            .require(PluginPermission::GATEWAY_MUTATE, "messages.keep")
            .map_err(|e| throw_js(&ctx, e))?;
        let id = parse_snowflake(&id).map_err(|e| throw_js(&ctx, e))?;
        Ok(st.bridge.keep_message(&st.plugin_id, id))
    };
    messages
        .set("keep", Function::new(ctx.clone(), keep).map_err(make_err)?)
        .map_err(make_err)?;

    let st = state.clone();
    let forget = move |ctx: Ctx<'js>, id: rquickjs::function::Opt<Value<'js>>| -> rquickjs::Result<()> {
        st.broker
            .require(PluginPermission::GATEWAY_MUTATE, "messages.forget")
            .map_err(|e| throw_js(&ctx, e))?;
        let id = opt_null_string(id)?
            .map(|id| parse_snowflake(&id))
            .transpose()
            .map_err(|e| throw_js(&ctx, e))?;
        st.bridge.forget_messages(&st.plugin_id, id);
        Ok(())
    };
    messages
        .set("forget", Function::new(ctx.clone(), forget).map_err(make_err)?)
        .map_err(make_err)?;

    let st = state.clone();
    let on_loaded = move |ctx: Ctx<'js>, callback: Function<'js>| -> rquickjs::Result<u32> {
        st.broker
            .require(PluginPermission::STORE_READ, "messages.onLoaded")
            .map_err(|e| throw_js(&ctx, e))?;
        let id = st.record_gateway_listener(LOADED_MESSAGES.to_owned());
        let listeners: Object = ctx.globals().get("__sunrise_gw_listeners")?;
        listeners.set(id.to_string(), callback)?;
        Ok(id)
    };
    messages
        .set("onLoaded", Function::new(ctx.clone(), on_loaded).map_err(make_err)?)
        .map_err(make_err)?;

    let off_loaded = move |ctx: Ctx<'js>, id: u32| -> rquickjs::Result<()> {
        state.remove_gateway_listener(id);
        let listeners: Object = ctx.globals().get("__sunrise_gw_listeners")?;
        listeners.remove(id.to_string())
    };
    messages
        .set("offLoaded", Function::new(ctx.clone(), off_loaded).map_err(make_err)?)
        .map_err(make_err)
}

fn json_array(messages: &[Arc<str>]) -> String {
    format!("[{}]", messages.join(","))
}

impl JsHost {
    /// Tells the plugins about messages that Discord has loaded, as the JSON that Discord got.
    pub fn dispatch_loaded_messages(&self, messages: &[Arc<str>]) {
        let mut targets: Vec<(String, JsPluginRef, Vec<u32>)> = self
            .plugins
            .lock()
            .iter()
            .filter(|(_, plugin)| plugin.broker.has(PluginPermission::STORE_READ))
            .map(|(id, plugin)| {
                let listeners = plugin.host_state.gateway_listeners.lock();
                let listeners = listeners.iter().filter(|(_, event)| event == LOADED_MESSAGES);
                (id.clone(), plugin.as_ref_handle(), listeners.map(|(id, _)| *id).collect())
            })
            .collect();
        targets.retain(|(_, _, listeners)| !listeners.is_empty());
        if targets.is_empty() || messages.is_empty() {
            return;
        }
        targets.sort_by(|a, b| a.0.cmp(&b.0));
        let messages = json_array(messages);
        for (plugin_id, handle, listeners) in targets {
            for id in listeners {
                if let Err(err) = handle.call_dispatcher("gateway_listener", &id.to_string(), Some(&messages)) {
                    let err = err.to_string();
                    self.bridge.log_plugin(&plugin_id, "error", &err);
                    if let Some(plugin) = self.plugins.lock().get_mut(&plugin_id) {
                        plugin.last_error = Some(err);
                    }
                }
            }
        }
    }
}
