use super::promises::PluginPromises;
use super::*;
use rquickjs::Promise;

const MAX_REQUESTS: usize = 8;

/// Gets the answer as JSON, or what went wrong. Can be called from any thread.
pub type FetchDone = Box<dyn FnOnce(Result<String, String>) + Send>;

pub trait ExternalFetchHandler: Send + Sync {
    /// Has to return right away, because a plugin is running.
    fn fetch(&self, plugin_id: &str, url: &str, options_json: Option<&str>, done: FetchDone);
}

pub(super) fn add_to<'js>(
    ctx: &Ctx<'js>,
    host: &Object<'js>,
    state: Arc<PluginHostState>,
) -> rquickjs::Result<()> {
    let running = Arc::new(());
    let fetch = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>,
              url: String,
              options: rquickjs::function::Opt<Value<'js>>|
              -> rquickjs::Result<Promise<'js>> {
            let options = opt_null_string(options)?;
            let id = state.alloc_listener_id();
            let promise = PluginPromises::start(&ctx, id)?;
            let refused = match state.broker.check_network_url(&url) {
                Err(err) => Some(err.to_string()),
                Ok(_) if Arc::strong_count(&running) > MAX_REQUESTS => {
                    Some(format!("a plugin can have {MAX_REQUESTS} requests at a time"))
                }
                Ok(_) => None,
            };
            match (&state.external_fetch, refused) {
                (Some(handler), None) => {
                    let (promises, running) = (state.promises.clone(), running.clone());
                    let done = move |answer| {
                        drop(running);
                        promises.answer(id, answer);
                    };
                    handler.fetch(&state.plugin_id, &url, options.as_deref(), Box::new(done));
                }
                (_, refused) => {
                    let why = refused.unwrap_or_else(|| "there is no network here".to_owned());
                    state.promises.answer(id, Err(why));
                }
            }
            Ok(promise)
        },
    )?;
    host.set("fetch", fetch)
}
