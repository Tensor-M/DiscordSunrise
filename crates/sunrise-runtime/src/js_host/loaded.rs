use super::*;

pub(super) fn add_to<'js>(
    _ctx: &Ctx<'js>,
    _messages: &Object<'js>,
    _state: Arc<PluginHostState>,
) -> Result<(), RuntimeError> {
    Ok(())
}
