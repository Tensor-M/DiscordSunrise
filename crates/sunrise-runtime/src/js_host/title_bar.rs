use super::*;
use sunrise_abi::{BridgeError, TitleBarButtonSpec};

pub(super) enum TitleBarChange {
    Upsert(TitleBarButtonSpec),
    Remove(String),
}

impl TitleBarChange {
    pub(super) fn apply(self, bridge: &dyn HostBridge, plugin_id: &str) -> Result<(), BridgeError> {
        match self {
            Self::Upsert(button) => bridge.upsert_title_bar_button(button),
            Self::Remove(button_id) => bridge.remove_title_bar_button(plugin_id, &button_id),
        }
    }
}

fn change<'js>(ctx: &Ctx<'js>, state: &PluginHostState, change: TitleBarChange) -> rquickjs::Result<()> {
    if state.is_staging() {
        state.pending.lock().title_bar_changes.push(change);
        return Ok(());
    }
    change
        .apply(&*state.bridge, &state.plugin_id)
        .map_err(|e| throw_js(ctx, e.into()))
}

pub(super) fn add_to<'js>(
    ctx: &Ctx<'js>,
    gui: &Object<'js>,
    state: Arc<PluginHostState>,
) -> Result<(), RuntimeError> {
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());

    let st = state.clone();
    gui.set(
        "addTitleBarButton",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, button_json: String| {
            st.broker
                .require(PluginPermission::UI_SLOTS, "gui.addTitleBarButton")
                .map_err(|e| throw_js(&ctx, e))?;
            let mut button: TitleBarButtonSpec =
                serde_json::from_str(&button_json).map_err(|e| throw_js(&ctx, e.into()))?;
            button.plugin_id = st.plugin_id.clone();
            change(&ctx, &st, TitleBarChange::Upsert(button))
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)?;

    gui.set(
        "removeTitleBarButton",
        Function::new(ctx.clone(), move |ctx: Ctx<'js>, button_id: String| {
            state
                .broker
                .require(PluginPermission::UI_SLOTS, "gui.removeTitleBarButton")
                .map_err(|e| throw_js(&ctx, e))?;
            change(&ctx, &state, TitleBarChange::Remove(button_id))
        })
        .map_err(make_err)?,
    )
    .map_err(make_err)
}
