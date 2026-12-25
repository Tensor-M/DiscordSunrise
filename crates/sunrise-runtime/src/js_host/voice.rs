use super::*;
use sunrise_abi::{HandlerId, VoiceSource, VolumeLimit};

struct RaisedLimit {
    bridge: Arc<dyn HostBridge>,
    id: Mutex<Option<u32>>,
}

impl RaisedLimit {
    fn replace(&self, id: Option<u32>) {
        let old = std::mem::replace(&mut *self.id.lock(), id);
        if let Some(old) = old {
            self.bridge.restore_volume_limit(old);
        }
    }
}

impl Drop for RaisedLimit {
    fn drop(&mut self) {
        self.replace(None);
    }
}

fn source(user_id: &str, is_stream: bool) -> Result<VoiceSource, RuntimeError> {
    let user_id = parse_snowflake(user_id)?;
    Ok(if is_stream {
        VoiceSource::Stream(user_id)
    } else {
        VoiceSource::Person(user_id)
    })
}

pub(super) fn build<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    build_object(ctx, state).map_err(|e| RuntimeError::QuickJs(e.to_string()))
}

fn build_object<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> rquickjs::Result<Object<'js>> {
    let voice = Object::new(ctx.clone())?;
    let raised = Arc::new(RaisedLimit {
        bridge: state.bridge.clone(),
        id: Mutex::new(None),
    });

    let st = state.clone();
    let get = move |user_id: &str, is_stream: bool| -> Result<Option<f32>, RuntimeError> {
        st.broker
            .require(PluginPermission::VOICE_VOLUME, "voice.getVolume")?;
        Ok(st.bridge.voice_volume(source(user_id, is_stream)?)?)
    };
    let get = Function::new(ctx.clone(), move |ctx: Ctx<'js>, user_id: String, is_stream: bool| {
        get(&user_id, is_stream).map_err(|e| throw_js(&ctx, e))
    })?;
    voice.set("getVolume", get)?;

    let st = state.clone();
    let set = move |user_id: &str, is_stream: bool, percent: f32| -> Result<(), RuntimeError> {
        st.broker
            .require(PluginPermission::VOICE_VOLUME, "voice.setVolume")?;
        Ok(st.bridge.set_voice_volume(source(user_id, is_stream)?, percent)?)
    };
    let set = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, user_id: String, is_stream: bool, percent: f64| {
            set(&user_id, is_stream, percent as f32).map_err(|e| throw_js(&ctx, e))
        },
    )?;
    voice.set("setVolume", set)?;

    let st = state.clone();
    let boosts = move || -> Result<String, RuntimeError> {
        st.broker
            .require(PluginPermission::VOICE_VOLUME, "voice.boosts")?;
        Ok(serde_json::to_string(&st.bridge.volume_boosts())?)
    };
    let boosts = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        boosts().map_err(|e| throw_js(&ctx, e))
    })?;
    voice.set("boosts", boosts)?;

    let limit = raised.clone();
    let raise = move |limit_json: &str, handler_id: HandlerId| -> Result<(), RuntimeError> {
        state
            .broker
            .require(PluginPermission::VOICE_VOLUME, "voice.raiseLimit")?;
        let wanted: VolumeLimit = serde_json::from_str(limit_json)?;
        let id = state
            .bridge
            .raise_volume_limit(&state.plugin_id, handler_id, wanted)?;
        limit.replace(Some(id));
        Ok(())
    };
    let raise = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, limit_json: String, handler_id: HandlerId, on_change: Function<'js>| -> rquickjs::Result<()> {
            let handlers: Object = ctx.globals().get("__sunrise_ui_handlers")?;
            handlers.set(handler_id.to_string(), on_change)?;
            raise(&limit_json, handler_id).map_err(|e| throw_js(&ctx, e))
        },
    )?;
    voice.set("raiseLimit", raise)?;

    let restore = Function::new(ctx.clone(), move || raised.replace(None))?;
    voice.set("restoreLimit", restore)?;

    Ok(voice)
}
