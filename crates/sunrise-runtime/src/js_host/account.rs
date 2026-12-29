use super::*;
use sunrise_abi::{AccountAction, MarkAllRead};

const ACTIVITY_LISTENERS: &str = "__sunrise_activity_listeners";

thread_local! {
    static CLICKED: RefCell<Option<String>> = const { RefCell::new(None) };
    static MODAL_GESTURE: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub(super) struct ClickPass(());

impl ClickPass {
    pub(super) fn for_ui_event(
        plugin_id: &str,
        event: &UiEvent,
        is_expression_menu_click: bool,
    ) -> Self {
        let is_click =
            matches!(event, UiEvent::Click | UiEvent::Toggle(_) | UiEvent::MenuClick(_));
        CLICKED.set(is_click.then(|| plugin_id.to_owned()));
        let is_modal_gesture =
            is_click || (is_expression_menu_click && matches!(event, UiEvent::Submit(_)));
        MODAL_GESTURE.set(is_modal_gesture.then(|| plugin_id.to_owned()));
        Self(())
    }

    pub(super) fn for_command(plugin_id: &str) -> Self {
        CLICKED.set(None);
        MODAL_GESTURE.set(Some(plugin_id.to_owned()));
        Self(())
    }
}

impl Drop for ClickPass {
    fn drop(&mut self) {
        CLICKED.set(None);
        MODAL_GESTURE.set(None);
    }
}

fn use_click(plugin_id: &str) -> bool {
    CLICKED.with_borrow_mut(|clicked| clicked.take_if(|id| id == plugin_id).is_some())
}

fn use_modal_gesture(plugin_id: &str) -> bool {
    MODAL_GESTURE.with_borrow_mut(|gesture| gesture.take_if(|id| id == plugin_id).is_some())
}

fn require(ctx: &Ctx<'_>, state: &PluginHostState, name: &str) -> rquickjs::Result<()> {
    state
        .broker
        .require(PluginPermission::ACCOUNT_ACTIONS, name)
        .map_err(|e| throw_js(ctx, e))
}

impl JsHost {
    pub fn notify_shows_activity(&self, state: Option<bool>) {
        let listeners: Vec<_> = self
            .plugins
            .lock()
            .iter()
            .filter(|(_, plugin)| {
                let permissions = plugin.broker.permissions();
                permissions.contains(PluginPermission::ACCOUNT_ACTIONS)
            })
            .map(|(id, plugin)| (id.clone(), plugin.as_ref_handle()))
            .collect();
        let state = serde_json::json!(state).to_string();
        for (id, plugin) in listeners {
            if let Err(err) = plugin.call_dispatcher("shows_activity", &state, None) {
                tracing::warn!(plugin = %id, error = %err, "activity listener failed");
            }
        }
    }
}

fn check_click<'js>(ctx: &Ctx<'js>, state: &PluginHostState, name: &str) -> rquickjs::Result<()> {
    require(ctx, state, name)?;
    take_click(ctx, state, name)
}

pub(super) fn take_click<'js>(
    ctx: &Ctx<'js>,
    state: &PluginHostState,
    name: &str,
) -> rquickjs::Result<()> {
    if !use_click(&state.plugin_id) {
        let message = format!("{name} only works once for each click, while the click is handled");
        return Err(throw_js(ctx, RuntimeError::PermissionDenied(message)));
    }
    Ok(())
}

pub(super) fn take_modal_gesture<'js>(
    ctx: &Ctx<'js>,
    state: &PluginHostState,
    name: &str,
) -> rquickjs::Result<()> {
    if !use_modal_gesture(&state.plugin_id) {
        let message = format!(
            "{name} requires a user click gesture when opening a new modal outside Sunrise settings"
        );
        return Err(throw_js(ctx, RuntimeError::PermissionDenied(message)));
    }
    Ok(())
}

fn run<'js>(
    ctx: &Ctx<'js>,
    state: &PluginHostState,
    name: &str,
    action: AccountAction,
) -> rquickjs::Result<()> {
    check_click(ctx, state, name)?;
    state
        .bridge
        .run_account_action(action)
        .map_err(|e| throw_js(ctx, e.into()))
}

pub(super) fn build<'js>(ctx: &Ctx<'js>, state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());
    let account = Object::new(ctx.clone()).map_err(make_err)?;

    let st = state.clone();
    let set_show_activity = Function::new(ctx.clone(), move |ctx: Ctx<'js>, on: bool| {
        run(&ctx, &st, "account.setShowActivity", AccountAction::ShowActivity(on))
    })
    .map_err(make_err)?;
    account.set("setShowActivity", set_show_activity).map_err(make_err)?;

    let st = state.clone();
    let mark_all_read = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, dms: bool, muted_servers: bool, handler_id: u32| {
            check_click(&ctx, &st, "account.markAllRead")?;
            let request = MarkAllRead {
                plugin_id: st.plugin_id.clone(),
                dms,
                muted_servers,
                handler_id,
            };
            let asked = st.bridge.mark_all_read(request);
            asked.map_err(|e| throw_js(&ctx, e.into()))
        },
    )
    .map_err(make_err)?;
    account.set("markAllRead", mark_all_read).map_err(make_err)?;

    let st = state.clone();
    let get_show_activity = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        require(&ctx, &st, "account.getShowActivity")?;
        rquickjs::Result::Ok(st.bridge.shows_activity())
    })
    .map_err(make_err)?;
    account.set("getShowActivity", get_show_activity).map_err(make_err)?;

    let listeners = Object::new(ctx.clone()).map_err(make_err)?;
    ctx.globals().set(ACTIVITY_LISTENERS, listeners).map_err(make_err)?;
    let on_change = Function::new(ctx.clone(), move |ctx: Ctx<'js>, listener: Function<'js>| {
        require(&ctx, &state, "account.onShowActivityChange")?;
        let id = state.next_listener_id.fetch_add(1, Ordering::Relaxed);
        let listeners: Object = ctx.globals().get(ACTIVITY_LISTENERS)?;
        listeners.set(id.to_string(), listener)?;
        rquickjs::Result::Ok(id)
    })
    .map_err(make_err)?;
    account.set("onShowActivityChange", on_change).map_err(make_err)?;

    let off_change = Function::new(ctx.clone(), move |ctx: Ctx<'js>, id: u32| {
        let listeners: Object = ctx.globals().get(ACTIVITY_LISTENERS)?;
        listeners.remove(id.to_string())
    })
    .map_err(make_err)?;
    account.set("offShowActivityChange", off_change).map_err(make_err)?;

    Ok(account)
}
