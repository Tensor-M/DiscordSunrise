use serde::Serialize;
use sunrise_abi::{
    GatewayEventRef, GatewayInterceptOutcome, HostBridge, RestRequest, RestResponse,
};

use crate::error::RuntimeError;

pub(crate) enum RequestAnswer {
    Pass,
    Cancel,
    Change(RestRequest),
}

pub(crate) struct Listener<Call> {
    pub plugin_id: String,
    pub can_change: bool,
    pub call: Call,
}

pub(crate) type GatewayCall<'a> = Box<
    dyn Fn(
            &GatewayEventRef<'_>,
            &mut Option<String>,
        ) -> Result<GatewayInterceptOutcome, RuntimeError>
        + 'a,
>;
pub(crate) type RequestCall<'a> =
    Box<dyn Fn(&RestRequest, &mut Option<String>) -> Result<RequestAnswer, RuntimeError> + 'a>;
pub(crate) type ResponseCall<'a> = Box<
    dyn Fn(
            (&RestRequest, &mut Option<String>),
            (&RestResponse, &mut Option<String>),
        ) -> Result<Option<RestResponse>, RuntimeError>
        + 'a,
>;

pub(crate) fn json_of<'a, T: Serialize>(
    value: &T,
    json: &'a mut Option<String>,
) -> Result<&'a str, RuntimeError> {
    if json.is_none() {
        *json = Some(crate::js_host::serialize_dispatch_payload(value)?);
    }
    Ok(json.as_deref().unwrap_or_default())
}

pub(crate) fn run_gateway(
    bridge: &dyn HostBridge,
    mut listeners: Vec<Listener<GatewayCall<'_>>>,
    event: GatewayEventRef<'_>,
) -> GatewayInterceptOutcome {
    listeners.sort_by(|a, b| a.plugin_id.cmp(&b.plugin_id));
    let mut changed: Option<String> = None;
    let mut json = None;
    for listener in listeners {
        let payload_json = changed.as_deref().unwrap_or(event.payload_json);
        let current = GatewayEventRef { payload_json, ..event };
        match (listener.call)(&current, &mut json) {
            Ok(GatewayInterceptOutcome::Drop) if listener.can_change => {
                return GatewayInterceptOutcome::Drop;
            }
            Ok(GatewayInterceptOutcome::MutateJson(next)) if listener.can_change => {
                changed = Some(next);
                json = None;
            }
            Ok(_) => {}
            Err(err) => bridge.log_plugin(&listener.plugin_id, "error", &err.to_string()),
        }
    }
    changed.map_or(GatewayInterceptOutcome::Pass, GatewayInterceptOutcome::MutateJson)
}

pub(crate) fn run_request(
    bridge: &dyn HostBridge,
    mut listeners: Vec<Listener<RequestCall<'_>>>,
    request: &RestRequest,
) -> Option<RestRequest> {
    if sunrise_abi::is_sensitive_rest_path(&request.path) {
        return Some(request.clone());
    }
    listeners.sort_by(|a, b| a.plugin_id.cmp(&b.plugin_id));
    let mut current = request.clone().scrubbed();
    let mut json = None;
    for listener in listeners {
        match (listener.call)(&current, &mut json) {
            Ok(RequestAnswer::Pass) => {}
            Ok(RequestAnswer::Cancel) => return None,
            Ok(RequestAnswer::Change(next)) => {
                change_request(bridge, &listener.plugin_id, &mut current, next);
                json = None;
            }
            Err(err) => bridge.log_plugin(&listener.plugin_id, "error", &err.to_string()),
        }
    }
    Some(current)
}

pub(crate) fn run_response(
    bridge: &dyn HostBridge,
    mut listeners: Vec<Listener<ResponseCall<'_>>>,
    request: &RestRequest,
    response: &RestResponse,
) -> RestResponse {
    if sunrise_abi::is_sensitive_rest_path(&request.path) {
        return response.clone();
    }
    listeners.sort_by(|a, b| a.plugin_id.cmp(&b.plugin_id));
    let request = request.clone().scrubbed();
    let mut current = response.clone().scrubbed();
    let (mut request_json, mut json) = (None, None);
    for listener in listeners {
        match (listener.call)((&request, &mut request_json), (&current, &mut json)) {
            Ok(None) => {}
            Ok(Some(next)) => {
                current = next.scrubbed();
                json = None;
            }
            Err(err) => bridge.log_plugin(&listener.plugin_id, "error", &err.to_string()),
        }
    }
    current
}

fn change_request(
    bridge: &dyn HostBridge,
    plugin_id: &str,
    current: &mut RestRequest,
    next: RestRequest,
) {
    if next.method != current.method || next.path != current.path {
        let message = format!(
            "permission violation: a plugin cannot turn {} {} into {} {}",
            current.method.as_str(),
            current.path,
            next.method.as_str(),
            next.path
        );
        return bridge.log_plugin(plugin_id, "warn", &message);
    }
    let mut next = next.scrubbed();
    next.headers.retain(|name, _| !name.eq_ignore_ascii_case("host"));
    let host = current.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("host"));
    next.headers.extend(host.map(|(name, value)| (name.clone(), value.clone())));
    *current = next;
}
