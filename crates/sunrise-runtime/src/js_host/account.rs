use super::*;
use sunrise_abi::{AccountAction, MarkAllRead};

thread_local! {
    /// The plugin that is handling a click on this thread, until it has used that click.
    static CLICKED: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Kept while a plugin handles something the user did. A click is good for one account action.
pub(super) struct ClickPass(());

impl ClickPass {
    pub(super) fn new(plugin_id: &str, event: &UiEvent) -> Self {
        let is_click = matches!(event, UiEvent::Click | UiEvent::Toggle(_));
        CLICKED.set(is_click.then(|| plugin_id.to_owned()));
        Self(())
    }
}

impl Drop for ClickPass {
    fn drop(&mut self) {
        CLICKED.set(None);
    }
}

fn use_click(plugin_id: &str) -> bool {
    CLICKED.with_borrow_mut(|clicked| clicked.take_if(|id| id == plugin_id).is_some())
}

fn check_click<'js>(ctx: &Ctx<'js>, state: &PluginHostState, name: &str) -> rquickjs::Result<()> {
    state
        .broker
        .require(PluginPermission::ACCOUNT_ACTIONS, name)
        .map_err(|e| throw_js(ctx, e))?;
    if !use_click(&state.plugin_id) {
        let message = format!("{name} only works once for each click, while the click is handled");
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

    Ok(account)
}
