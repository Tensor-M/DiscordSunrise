use super::*;
use sunrise_abi::{
    BridgeError, MAX_MEDIA_WATCHERS_PER_PLUGIN, MediaApp, MediaCommand, RepeatMode,
};

static NEXT_WATCH: AtomicU32 = AtomicU32::new(0x4000_0000);

struct Watches {
    state: Arc<PluginHostState>,
    started: Mutex<Vec<(MediaApp, u32)>>,
}

impl Watches {
    fn app(&self, ctx: &Ctx<'_>, name: &str, op: &str) -> rquickjs::Result<MediaApp> {
        self.state
            .broker
            .require(PluginPermission::MEDIA_CONTROL, &format!("media.{op}"))
            .map_err(|e| throw_js(ctx, e))?;
        MediaApp::from_name(name).ok_or_else(|| {
            let message = format!("Sunrise does not know a player called '{name}'");
            throw_js(ctx, RuntimeError::InvalidArgument(message))
        })
    }

    fn start<'js>(
        &self,
        ctx: &Ctx<'js>,
        app: MediaApp,
        run: Option<Function<'js>>,
    ) -> rquickjs::Result<u32> {
        if self.started.lock().len() >= MAX_MEDIA_WATCHERS_PER_PLUGIN {
            return Err(throw_js(
                ctx,
                BridgeError::QuotaExceeded(format!(
                    "plugin {} exceeded max media watcher count of {MAX_MEDIA_WATCHERS_PER_PLUGIN}",
                    self.state.plugin_id
                ))
                .into(),
            ));
        }
        let watch = NEXT_WATCH.fetch_add(1, Ordering::Relaxed);
        let run = match run {
            Some(run) => run,
            None => {
                let bridge = self.state.bridge.clone();
                let plugin_id = self.state.plugin_id.clone();
                Function::new(ctx.clone(), move || bridge.media_heard(&plugin_id, watch))?
            }
        };
        let handlers: Object = ctx.globals().get("__sunrise_ui_handlers")?;
        let key = watch.to_string();
        handlers.set(&key, run)?;
        if self.state.is_staging() {
            self.state.pending.lock().media_watches.push((app, watch));
        } else if let Err(err) = self.state.bridge.watch_media(app, &self.state.plugin_id, watch) {
            let _ = handlers.remove(&key);
            return Err(throw_js(ctx, err.into()));
        }
        self.started.lock().push((app, watch));
        Ok(watch)
    }

    fn ensure(&self, ctx: &Ctx<'_>, app: MediaApp) -> rquickjs::Result<()> {
        if self.started.lock().iter().any(|(known, _)| *known == app) {
            return Ok(());
        }
        self.start(ctx, app, None).map(|_| ())
    }

    fn stop(&self, ctx: &Ctx<'_>, watch: u32) -> rquickjs::Result<()> {
        self.started.lock().retain(|(_, known)| *known != watch);
        if self.state.is_staging() {
            self.state
                .pending
                .lock()
                .media_watches
                .retain(|(_, known)| *known != watch);
        } else {
            self.state.bridge.unwatch_media(watch);
        }
        let handlers: Object = ctx.globals().get("__sunrise_ui_handlers")?;
        handlers.remove(watch.to_string())
    }
}

impl Drop for Watches {
    fn drop(&mut self) {
        let watches: Vec<_> = self.started.lock().drain(..).collect();
        if !self.state.is_staging() {
            for (_, watch) in watches {
                self.state.bridge.unwatch_media(watch);
            }
        }
    }
}

fn parse_command(name: &str, value: Option<f64>) -> Option<MediaCommand> {
    let value = value.filter(|value| value.is_finite());
    Some(match (name, value) {
        ("play", _) => MediaCommand::Play,
        ("pause", _) => MediaCommand::Pause,
        ("next", _) => MediaCommand::Next,
        ("previous", _) => MediaCommand::Previous,
        ("open", _) => MediaCommand::Open,
        ("seek", Some(ms)) => MediaCommand::Seek(ms.max(0.0)),
        ("shuffle", Some(on)) => MediaCommand::Shuffle(on != 0.0),
        ("repeat", Some(mode)) => MediaCommand::Repeat(match mode as u8 {
            0 => RepeatMode::Off,
            1 => RepeatMode::One,
            _ => RepeatMode::All,
        }),
        ("volume", Some(volume)) => MediaCommand::Volume(volume.clamp(0.0, 1.0) as f32),
        _ => return None,
    })
}

pub(super) fn build<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());
    let media = Object::new(ctx.clone()).map_err(make_err)?;
    let watches = Arc::new(Watches {
        state,
        started: Mutex::new(Vec::new()),
    });

    let all = watches.clone();
    let current = Function::new(ctx.clone(), move |ctx: Ctx<'js>, app: String| {
        let app = all.app(&ctx, &app, "current")?;
        all.ensure(&ctx, app)?;
        let playing = all.state.bridge.media_state(app);
        let json = playing.map(|playing| serde_json::to_string(&playing)).transpose();
        json.map_err(|e| throw_js(&ctx, e.into()))
    })
    .map_err(make_err)?;
    media.set("current", current).map_err(make_err)?;

    let all = watches.clone();
    let watch = Function::new(ctx.clone(), move |ctx: Ctx<'js>, app: String, run: Function<'js>| {
        let app = all.app(&ctx, &app, "onChange")?;
        all.start(&ctx, app, Some(run))
    })
    .map_err(make_err)?;
    media.set("watch", watch).map_err(make_err)?;

    let all = watches.clone();
    let unwatch = Function::new(ctx.clone(), move |ctx: Ctx<'js>, watch: u32| {
        let is_own = all.started.lock().iter().any(|(_, known)| *known == watch);
        if is_own { all.stop(&ctx, watch) } else { Ok(()) }
    })
    .map_err(make_err)?;
    media.set("unwatch", unwatch).map_err(make_err)?;

    let all = watches.clone();
    let heard = Function::new(ctx.clone(), move |ctx: Ctx<'js>, watch: u32| {
        all.state
            .broker
            .require(PluginPermission::MEDIA_CONTROL, "media.heard")
            .map_err(|e| throw_js(&ctx, e))?;
        let is_own = all.started.lock().iter().any(|(_, known)| *known == watch);
        if is_own {
            all.state.bridge.media_heard(&all.state.plugin_id, watch);
        }
        Ok::<(), QjsError>(())
    })
    .map_err(make_err)?;
    media.set("heard", heard).map_err(make_err)?;

    let all = watches;
    let control = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, app: String, command: String, value: rquickjs::function::Opt<f64>| {
            let app = all.app(&ctx, &app, &command)?;
            let Some(command) = parse_command(&command, value.0) else {
                let message = format!("media.{command} needs a number");
                return Err(throw_js(&ctx, BridgeError::InvalidArgument(message).into()));
            };
            all.ensure(&ctx, app)?;
            all.state
                .bridge
                .control_media(app, command)
                .map_err(|e| throw_js(&ctx, e.into()))
        },
    )
    .map_err(make_err)?;
    media.set("control", control).map_err(make_err)?;

    Ok(media)
}
