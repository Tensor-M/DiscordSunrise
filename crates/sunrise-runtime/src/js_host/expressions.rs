use serde::Deserialize;
use sunrise_abi::{AddExpression, Expression, ExpressionKind, ExpressionMenuItem, HandlerId};

use super::*;

#[derive(Deserialize)]
struct RawExpression {
    kind: String,
    id: String,
    #[serde(default)]
    animated: bool,
}

impl RawExpression {
    fn parse(json: &str) -> Result<Expression, RuntimeError> {
        let raw: Self = serde_json::from_str(json)?;
        let kind = ExpressionKind::parse(&raw.kind)
            .ok_or_else(|| RuntimeError::InvalidArgument(format!("not a kind: {}", raw.kind)))?;
        Ok(Expression {
            kind,
            id: parse_snowflake(&raw.id)?,
            is_animated: raw.animated,
        })
    }
}

fn require(ctx: &Ctx<'_>, state: &PluginHostState, name: &str) -> rquickjs::Result<()> {
    state
        .broker
        .require(PluginPermission::ADD_EXPRESSIONS, name)
        .map_err(|e| throw_js(ctx, e))
}

pub(super) fn build<'js>(
    ctx: &Ctx<'js>,
    state: Arc<PluginHostState>,
) -> Result<Object<'js>, RuntimeError> {
    let make_err = |e: QjsError| RuntimeError::QuickJs(e.to_string());
    let expressions = Object::new(ctx.clone()).map_err(make_err)?;

    let st = state.clone();
    let show = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, emoji_label: String, sticker_label: String, handler_id: HandlerId| {
            require(&ctx, &st, "expressions.showMenuItem")?;
            let item = ExpressionMenuItem {
                plugin_id: st.plugin_id.clone(),
                emoji_label,
                sticker_label,
                handler_id,
            };
            *st.expression_menu_handler.lock() = Some(handler_id);
            if st.is_staging() {
                st.pending.lock().expression_menu_item = Some(item);
                return Ok(());
            }
            let shown = st.bridge.show_expression_menu_item(item);
            shown.map_err(|e| throw_js(&ctx, e.into()))
        },
    )
    .map_err(make_err)?;
    expressions.set("showMenuItem", show).map_err(make_err)?;

    let st = state.clone();
    let hide = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        require(&ctx, &st, "expressions.hideMenuItem")?;
        *st.expression_menu_handler.lock() = None;
        st.pending.lock().expression_menu_item = None;
        st.bridge.hide_expression_menu_item(&st.plugin_id);
        rquickjs::Result::Ok(())
    })
    .map_err(make_err)?;
    expressions.set("hideMenuItem", hide).map_err(make_err)?;

    let st = state.clone();
    let servers = Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
        require(&ctx, &st, "expressions.servers")?;
        serde_json::to_string(&st.bridge.expression_servers()).map_err(|e| throw_js(&ctx, e.into()))
    })
    .map_err(make_err)?;
    expressions.set("servers", servers).map_err(make_err)?;

    let st = state.clone();
    let icons = Function::new(ctx.clone(), move |ctx: Ctx<'js>, handler_id: HandlerId| {
        require(&ctx, &st, "expressions.loadServerIcons")?;
        st.bridge.load_server_icons(&st.plugin_id, handler_id);
        rquickjs::Result::Ok(())
    })
    .map_err(make_err)?;
    expressions.set("loadServerIcons", icons).map_err(make_err)?;

    let st = state.clone();
    let load = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, expression: String, handler_id: HandlerId| {
            require(&ctx, &st, "expressions.load")?;
            let expression = RawExpression::parse(&expression).map_err(|e| throw_js(&ctx, e))?;
            let asked = st.bridge.load_expression(&st.plugin_id, handler_id, expression);
            asked.map_err(|e| throw_js(&ctx, e.into()))
        },
    )
    .map_err(make_err)?;
    expressions.set("load", load).map_err(make_err)?;

    let add = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, server: String, expression: String, name: String, handler_id: HandlerId| {
            require(&ctx, &state, "expressions.add")?;
            account::take_click(&ctx, &state, "expressions.add")?;
            let parsed = || -> Result<AddExpression, RuntimeError> {
                Ok(AddExpression {
                    plugin_id: state.plugin_id.clone(),
                    handler_id,
                    server: parse_snowflake(&server)?,
                    expression: RawExpression::parse(&expression)?,
                    name: name.clone(),
                })
            };
            let request = parsed().map_err(|e| throw_js(&ctx, e))?;
            let asked = state.bridge.add_expression(request);
            asked.map_err(|e| throw_js(&ctx, e.into()))
        },
    )
    .map_err(make_err)?;
    expressions.set("add", add).map_err(make_err)?;

    Ok(expressions)
}
