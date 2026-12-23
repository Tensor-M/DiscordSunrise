use super::*;

pub(super) fn build<'js>(ctx: &Ctx<'js>, _state: Arc<PluginHostState>) -> Result<Object<'js>, RuntimeError> {
    Object::new(ctx.clone()).map_err(|e| RuntimeError::QuickJs(e.to_string()))
}
