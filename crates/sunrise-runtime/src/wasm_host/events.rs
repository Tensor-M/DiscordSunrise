use super::*;
use crate::events::{GatewayCall, Listener, RequestAnswer, RequestCall, ResponseCall, json_of};
use crate::js_host::parse_gateway_outcome;
use sunrise::plugin::types as wit;
use sunrise_abi::{
    GatewayEventRef, GatewayInterceptOutcome, MenuTarget, MenuType, RestResponse,
};
use wasmtime::Val;

const MAX_WAIT: Duration = Duration::from_millis(50);

pub(super) struct Hears {
    events: Vec<String>,
    can_change_events: bool,
    hears_rest: bool,
}

impl Hears {
    pub(super) fn new(broker: &PermissionBroker, events: &[String]) -> Self {
        let can_listen = broker.has(PluginPermission::GATEWAY_LISTEN);
        Self {
            events: if can_listen { events.to_vec() } else { Vec::new() },
            can_change_events: broker.has(PluginPermission::GATEWAY_MUTATE),
            hears_rest: broker.has(PluginPermission::REST_INTERCEPT),
        }
    }
}

impl PluginSlot {
    fn tell<T>(
        &self,
        call: impl FnOnce(&mut LoadedWasmPlugin) -> Result<T, RuntimeError>,
    ) -> Option<Result<T, RuntimeError>> {
        if self.is_waiting.load(Ordering::Acquire) || self.has_crashed.load(Ordering::Acquire) {
            return None;
        }
        let mut plugin = self.plugin.try_lock_for(MAX_WAIT)?;
        let answer = call(plugin.as_mut()?);
        self.has_crashed.store(answer.is_err(), Ordering::Release);
        Some(answer)
    }
}

impl WasmHost {
    pub fn is_loaded(&self, plugin_id: &str) -> bool {
        self.plugins.lock().contains_key(plugin_id)
    }

    fn hearing(&self, hears: impl Fn(&Hears) -> bool) -> Vec<(String, Arc<PluginSlot>)> {
        self.plugins
            .lock()
            .iter()
            .filter(|(_, slot)| hears(&slot.hears))
            .map(|(plugin_id, slot)| (plugin_id.clone(), slot.clone()))
            .collect()
    }

    pub(crate) fn gateway_listeners(&self, name: &str) -> Vec<Listener<GatewayCall<'_>>> {
        let wants = |hears: &Hears| {
            hears.events.iter().any(|event| event == "*" || event.eq_ignore_ascii_case(name))
        };
        let listener = |(plugin_id, slot): (String, Arc<PluginSlot>)| {
            let can_change = slot.hears.can_change_events;
            let call: GatewayCall<'_> = Box::new(move |event, json| {
                slot.tell(|plugin| plugin.on_gateway_event(event, json))
                    .unwrap_or(Ok(GatewayInterceptOutcome::Pass))
            });
            Listener { plugin_id, can_change, call }
        };
        self.hearing(wants).into_iter().map(listener).collect()
    }

    pub(crate) fn request_listeners(&self) -> Vec<Listener<RequestCall<'_>>> {
        let listener = |(plugin_id, slot): (String, Arc<PluginSlot>)| {
            let call: RequestCall<'_> = Box::new(move |request, json| {
                slot.tell(|plugin| plugin.on_rest_request(request, json))
                    .unwrap_or(Ok(RequestAnswer::Pass))
            });
            Listener { plugin_id, can_change: true, call }
        };
        self.hearing(|hears| hears.hears_rest).into_iter().map(listener).collect()
    }

    pub(crate) fn response_listeners(&self, sender: &str) -> Vec<Listener<ResponseCall<'_>>> {
        let listener = |(plugin_id, slot): (String, Arc<PluginSlot>)| {
            let call: ResponseCall<'_> = Box::new(move |request, response| {
                slot.tell(|plugin| plugin.on_rest_response(request, response)).unwrap_or(Ok(None))
            });
            Listener { plugin_id, can_change: true, call }
        };
        let hearing = self.hearing(|hears| hears.hears_rest);
        hearing.into_iter().filter(|(plugin_id, _)| plugin_id != sender).map(listener).collect()
    }

    pub fn fit_menu_item(
        &self,
        item: ContextMenuItemSpec,
        target: MenuTarget,
    ) -> Result<Option<ContextMenuItemSpec>, RuntimeError> {
        let plugin_id = item.plugin_id.clone();
        self.fit_menu_items(&plugin_id, vec![item], target, Instant::now() + MAX_WAIT)?
            .into_iter()
            .next()
            .unwrap_or(Ok(None))
    }

    pub fn fit_menu_items(
        &self,
        plugin_id: &str,
        items: Vec<ContextMenuItemSpec>,
        target: MenuTarget,
        deadline: Instant,
    ) -> Result<Vec<Result<Option<ContextMenuItemSpec>, RuntimeError>>, RuntimeError> {
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let slot = find_plugin(&self.plugins, plugin_id)?;
        let total = items.len();
        if slot.is_waiting.load(Ordering::Acquire) || slot.has_crashed.load(Ordering::Acquire) {
            return Ok((0..total).map(|_| Ok(None)).collect());
        }
        let wait = deadline.saturating_duration_since(Instant::now());
        #[cfg(test)]
        wasm_menu_metrics::record_lock_attempt();
        let Some(mut guard) = slot.plugin.try_lock_for(wait) else {
            return Ok((0..total).map(|_| Ok(None)).collect());
        };
        let Some(plugin) = guard.as_mut() else {
            return Ok((0..total).map(|_| Ok(None)).collect());
        };
        let mut out = Vec::with_capacity(total);
        for mut item in items {
            match plugin.fit_menu_item(&item.item_id, target) {
                Ok(Some(look)) if !look.label.trim().is_empty() => {
                    item.label = look.label;
                    item.icon = look.icon;
                    item.danger = look.danger;
                    item.disabled = look.disabled;
                    out.push(Ok(Some(item)));
                }
                Ok(_) => out.push(Ok(None)),
                Err(err) => {
                    slot.has_crashed.store(true, Ordering::Release);
                    out.push(Err(err));
                    while out.len() < total {
                        out.push(Ok(None));
                    }
                    break;
                }
            }
        }
        Ok(out)
    }
}

impl LoadedWasmPlugin {
    fn on_gateway_event(
        &mut self,
        event: &GatewayEventRef<'_>,
        json: &mut Option<String>,
    ) -> Result<GatewayInterceptOutcome, RuntimeError> {
        let Self::Component { store, bindings, epoch_deadline_ticks, .. } = self else {
            let answer = self.call_core("sunrise_on_gateway_event", &[json_of(event, json)?])?;
            let outcome = answer.map(|answer| parse_gateway_outcome(&answer));
            return Ok(outcome.unwrap_or(GatewayInterceptOutcome::Pass));
        };
        start_time_limit(store, *epoch_deadline_ticks);
        let event = wit::GatewayEvent {
            name: event.name.to_owned(),
            domain_id: event.domain_id,
            payload_json: event.payload_json.to_owned(),
            seq: event.seq,
            synthetic: event.synthetic,
        };
        let outcome = bindings
            .sunrise_plugin_events()
            .call_on_gateway_event(store, &event)
            .map_err(explain_trap)?;
        Ok(match outcome {
            wit::GatewayOutcome::Pass => GatewayInterceptOutcome::Pass,
            wit::GatewayOutcome::MutateJson(json) => GatewayInterceptOutcome::MutateJson(json),
            wit::GatewayOutcome::DropEvent => GatewayInterceptOutcome::Drop,
        })
    }

    fn on_rest_request(
        &mut self,
        request: &RestRequest,
        json: &mut Option<String>,
    ) -> Result<RequestAnswer, RuntimeError> {
        let Self::Component { store, bindings, epoch_deadline_ticks, .. } = self else {
            let answer = self.call_core("sunrise_on_rest_request", &[json_of(request, json)?])?;
            return Ok(match answer.as_deref() {
                None => RequestAnswer::Pass,
                Some("false") => RequestAnswer::Cancel,
                Some(changed) => RequestAnswer::Change(serde_json::from_str(changed)?),
            });
        };
        start_time_limit(store, *epoch_deadline_ticks);
        let outcome = bindings
            .sunrise_plugin_events()
            .call_on_rest_request(store, &to_wit_request(request))
            .map_err(explain_trap)?;
        Ok(match outcome {
            wit::RequestOutcome::Pass => RequestAnswer::Pass,
            wit::RequestOutcome::Change(changed) => RequestAnswer::Change(
                from_wit_request(changed).map_err(RuntimeError::InvalidArgument)?,
            ),
            wit::RequestOutcome::Cancel => RequestAnswer::Cancel,
        })
    }

    fn on_rest_response(
        &mut self,
        (request, request_json): (&RestRequest, &mut Option<String>),
        (response, response_json): (&RestResponse, &mut Option<String>),
    ) -> Result<Option<RestResponse>, RuntimeError> {
        let Self::Component { store, bindings, epoch_deadline_ticks, .. } = self else {
            let both = [json_of(request, request_json)?, json_of(response, response_json)?];
            let answer = self.call_core("sunrise_on_rest_response", &both)?;
            return Ok(answer.map(|answer| serde_json::from_str(&answer)).transpose()?);
        };
        start_time_limit(store, *epoch_deadline_ticks);
        let changed = bindings
            .sunrise_plugin_events()
            .call_on_rest_response(store, &to_wit_request(request), &to_wit_response(response))
            .map_err(explain_trap)?;
        Ok(changed.map(|changed| RestResponse {
            status: changed.status,
            headers: changed.headers.into_iter().map(|pair| (pair.name, pair.value)).collect(),
            body: changed.body,
        }))
    }

    fn fit_menu_item(
        &mut self,
        item_id: &str,
        target: MenuTarget,
    ) -> Result<Option<wit::MenuItemLook>, RuntimeError> {
        let Self::Component { store, bindings, epoch_deadline_ticks, .. } = self else {
            return Ok(None);
        };
        start_time_limit(store, *epoch_deadline_ticks);
        bindings
            .sunrise_plugin_events()
            .call_fit_menu_item(store, item_id, to_wit_target(target))
            .map_err(explain_trap)
    }

    fn call_core(&mut self, export: &str, args: &[&str]) -> Result<Option<String>, RuntimeError> {
        let Self::Core { store, instance, epoch_deadline_ticks } = self else {
            return Ok(None);
        };
        let Some(func) = instance.get_func(&mut *store, export) else {
            return Ok(None);
        };
        store.set_epoch_deadline(*epoch_deadline_ticks);
        let mut params = Vec::with_capacity(args.len() * 2);
        for arg in args {
            let (ptr, len) = write_guest_bytes(store, instance, arg.as_bytes())?;
            params.extend([Val::I32(ptr), Val::I32(len)]);
        }
        let mut answer = [Val::I64(0)];
        func.call(&mut *store, &params, &mut answer).map_err(explain_trap)?;
        for pair in params.chunks(2) {
            free_guest_bytes(store, instance, pair[0].unwrap_i32(), pair[1].unwrap_i32());
        }
        let packed = answer[0].i64().unwrap_or(0);
        read_and_free_packed_string(store, instance, packed as u64)
    }
}

pub(super) fn to_wit_target(target: MenuTarget) -> wit::MenuTarget {
    wit::MenuTarget {
        menu: match target.menu {
            MenuType::Message => wit::MenuType::Message,
            MenuType::User => wit::MenuType::User,
            MenuType::Channel => wit::MenuType::Channel,
            MenuType::Guild => wit::MenuType::Guild,
        },
        message_id: target.message_id,
        channel_id: target.channel_id,
        user_id: target.user_id,
        guild_id: target.guild_id,
    }
}

pub(super) fn from_wit_menu(menu: wit::MenuType) -> MenuType {
    match menu {
        wit::MenuType::Message => MenuType::Message,
        wit::MenuType::User => MenuType::User,
        wit::MenuType::Channel => MenuType::Channel,
        wit::MenuType::Guild => MenuType::Guild,
    }
}

fn to_wit_headers(headers: &BTreeMap<String, String>) -> Vec<wit::HeaderPair> {
    headers
        .iter()
        .map(|(name, value)| wit::HeaderPair { name: name.clone(), value: value.clone() })
        .collect()
}

fn to_wit_request(request: &RestRequest) -> wit::RestRequest {
    wit::RestRequest {
        method: request.method.as_str().to_owned(),
        path: request.path.clone(),
        headers: to_wit_headers(&request.headers),
        body: request.body.clone(),
    }
}

pub(super) fn from_wit_request(request: wit::RestRequest) -> Result<RestRequest, String> {
    Ok(RestRequest {
        method: HttpMethod::parse(&request.method)
            .ok_or_else(|| format!("bad method {}", request.method))?,
        path: request.path,
        headers: request.headers.into_iter().map(|pair| (pair.name, pair.value)).collect(),
        body: request.body,
    })
}

pub(super) fn to_wit_response(response: &RestResponse) -> wit::RestResponse {
    wit::RestResponse {
        status: response.status,
        headers: to_wit_headers(&response.headers),
        body: response.body.clone(),
    }
}

#[cfg(test)]
pub(super) mod wasm_menu_metrics {
    use std::sync::atomic::{AtomicUsize, Ordering};

    static LOCK_ATTEMPTS: AtomicUsize = AtomicUsize::new(0);

    pub(crate) fn reset() {
        LOCK_ATTEMPTS.store(0, Ordering::SeqCst);
    }

    pub(super) fn record_lock_attempt() {
        LOCK_ATTEMPTS.fetch_add(1, Ordering::SeqCst);
    }

    pub(crate) fn lock_attempts() -> usize {
        LOCK_ATTEMPTS.load(Ordering::SeqCst)
    }
}
