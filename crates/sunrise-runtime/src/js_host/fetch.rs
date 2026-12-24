use super::promises::PluginPromises;
use super::*;
use rquickjs::Promise;

const MAX_REQUESTS: usize = 8;

pub type FetchDone = Box<dyn FnOnce(Result<String, String>) + Send>;

pub trait ExternalFetchHandler: Send + Sync {
    fn fetch(
        &self,
        plugin_id: &str,
        url: &str,
        options_json: Option<&str>,
        allow_private_ips: bool,
        done: FetchDone,
    );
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
            let decision = match state.broker.check_network_url_access(&url) {
                Err(err) => Err(err.to_string()),
                Ok(_) if Arc::strong_count(&running) > MAX_REQUESTS => {
                    Err(format!("a plugin can have {MAX_REQUESTS} requests at a time"))
                }
                Ok(access) => Ok(access),
            };
            match (&state.external_fetch, decision) {
                (Some(handler), Ok(access)) => {
                    let (promises, running) = (state.promises.clone(), running.clone());
                    let done = move |answer| {
                        drop(running);
                        promises.answer(id, answer);
                    };
                    handler.fetch(
                        &state.plugin_id,
                        &url,
                        options.as_deref(),
                        access.allow_private_ips,
                        Box::new(done),
                    );
                }
                (_, Err(why)) => {
                    state.promises.answer(id, Err(why));
                }
                (None, Ok(_)) => {
                    state
                        .promises
                        .answer(id, Err("there is no network here".to_owned()));
                }
            }
            Ok(promise)
        },
    )?;
    host.set("fetch", fetch)
}
