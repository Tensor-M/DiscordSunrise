use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Instant;

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{HeaderMap, HeaderName, HeaderValue, Method, Request, Response, StatusCode, Uri, header};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rustls::pki_types::ServerName;
use sunrise_abi::{HttpMethod, RestRequest, RestResponse};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;
use tokio_tungstenite::WebSocketStream;
use tower_service::Service;

use crate::ca::{EphemeralCa, is_allowed_proxy_host, normalize_dns_host};
use crate::error::DataError;
use crate::http_client::{
    BoxConnectFuture, MaybeTlsStream, PooledClient, build_pooled_client, format_authority,
    send_with_stale_retry,
};
use crate::proto::GatewayPipeline;
use crate::rest::{RateLimitTracker, RestHookOutcome, RestPipeline, is_scrubbed_header, route_bucket_key};
use crate::shadow_store::ShadowStore;
use crate::stream_codec::{GatewayCompression, GatewayStreamRelay};
use crate::telemetry_blocker::TelemetryBlocker;

pub struct LoopbackProxyConfig {
    pub bind_addr: SocketAddr,
    pub ca: Arc<EphemeralCa>,
    pub gateway_pipeline: Arc<GatewayPipeline>,
    pub rest_pipeline: Arc<RestPipeline>,
    pub rate_limits: Arc<RateLimitTracker>,
    pub telemetry_blocker: Arc<TelemetryBlocker>,
    pub shadow_store: Option<Arc<ShadowStore>>,
    pub upstream_tls: Arc<rustls::ClientConfig>,
    pub upstream_override: Option<UpstreamOverride>,
}

#[derive(Clone)]
pub struct UpstreamOverride {
    pub target_addr: SocketAddr,
    pub use_tls: bool,
    pub sni_host: Option<String>,
}

impl LoopbackProxyConfig {
    pub fn new(
        ca: Arc<EphemeralCa>,
        gateway_pipeline: Arc<GatewayPipeline>,
        rest_pipeline: Arc<RestPipeline>,
        rate_limits: Arc<RateLimitTracker>,
    ) -> Result<Self, DataError> {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        #[allow(deprecated)]
        let tls = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|err| DataError::Tls(err.to_string()))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let telemetry_blocker = Arc::clone(rest_pipeline.telemetry_blocker());
        Ok(Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
            ca,
            gateway_pipeline,
            rest_pipeline,
            rate_limits,
            telemetry_blocker,
            shadow_store: None,
            upstream_tls: Arc::new(tls),
            upstream_override: None,
        })
    }

    pub fn with_shadow_store(mut self, store: Arc<ShadowStore>) -> Self {
        self.shadow_store = Some(store);
        self
    }

    pub fn with_upstream_override(mut self, target: UpstreamOverride) -> Self {
        self.upstream_override = Some(target);
        self
    }
}

#[derive(Clone)]
struct ProxyUpstreamConnector {
    upstream_tls: Arc<rustls::ClientConfig>,
    upstream_override: Option<UpstreamOverride>,
}

impl Service<Uri> for ProxyUpstreamConnector {
    type Response = MaybeTlsStream;
    type Error = DataError;
    type Future = BoxConnectFuture;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let upstream_tls = Arc::clone(&self.upstream_tls);
        let upstream_override = self.upstream_override.clone();
        Box::pin(async move {
            let host = uri
                .host()
                .ok_or_else(|| DataError::Proxy("missing host in upstream uri".to_string()))?
                .trim_matches(['[', ']'])
                .to_string();
            let default_port = if uri.scheme_str() == Some("http") {
                80
            } else {
                443
            };
            let port = uri.port_u16().unwrap_or(default_port);

            let (target_addr, use_tls, sni_host) = match upstream_override {
                Some(ov) => (ov.target_addr, ov.use_tls, ov.sni_host.unwrap_or(host)),
                None => {
                    let addr = tokio::net::lookup_host((host.as_str(), port))
                        .await?
                        .next()
                        .ok_or_else(|| DataError::Proxy(format!("dns failed for {host}")))?;
                    (addr, true, host)
                }
            };

            let tcp = TcpStream::connect(target_addr).await?;
            if use_tls {
                let server_name = ServerName::try_from(sni_host)
                    .map_err(|err| DataError::Tls(err.to_string()))?;
                let connector = TlsConnector::from(upstream_tls);
                let tls = connector
                    .connect(server_name, tcp)
                    .await
                    .map_err(|err| DataError::Tls(err.to_string()))?;
                Ok(MaybeTlsStream::tls(tls))
            } else {
                Ok(MaybeTlsStream::plain(tcp))
            }
        })
    }
}

struct ProxyState {
    config: Arc<LoopbackProxyConfig>,
    upstream_client: PooledClient<ProxyUpstreamConnector>,
}

pub struct LoopbackProxy {
    local_addr: SocketAddr,
    ca: Arc<EphemeralCa>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

impl LoopbackProxy {
    pub async fn start(config: LoopbackProxyConfig) -> Result<Self, DataError> {
        if !config.bind_addr.ip().is_loopback() {
            return Err(DataError::Proxy(
                "loopback proxy must bind strictly to a loopback address".to_string(),
            ));
        }
        let listener = TcpListener::bind(config.bind_addr).await?;
        let local_addr = listener.local_addr()?;
        let ca = Arc::clone(&config.ca);
        let upstream_connector = ProxyUpstreamConnector {
            upstream_tls: Arc::clone(&config.upstream_tls),
            upstream_override: config.upstream_override.clone(),
        };
        let shared = Arc::new(ProxyState {
            config: Arc::new(config),
            upstream_client: build_pooled_client(upstream_connector),
        });
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = &mut shutdown_rx => {
                        break;
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, _peer)) = accepted else {
                            continue;
                        };
                        let state = Arc::clone(&shared);
                        tokio::spawn(async move {
                            let _ = serve_client_connection(stream, state).await;
                        });
                    }
                }
            }
        });

        Ok(Self {
            local_addr,
            ca,
            shutdown_tx: Some(shutdown_tx),
            task: Some(task),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    pub fn proxy_url(&self) -> String {
        format!("http://{}", self.local_addr)
    }

    pub fn ca_thumbprint_sha256(&self) -> [u8; 32] {
        self.ca.ca_thumbprint_sha256()
    }

    pub fn ca_thumbprint_hex(&self) -> &str {
        self.ca.ca_thumbprint_hex()
    }

    pub fn ca_cert_pem(&self) -> &str {
        self.ca.ca_cert_pem()
    }

    pub async fn shutdown(mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for LoopbackProxy {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn serve_client_connection(
    stream: TcpStream,
    state: Arc<ProxyState>,
) -> Result<(), DataError> {
    let io = TokioIo::new(stream);
    let svc = service_fn(move |req: Request<Incoming>| {
        let state = Arc::clone(&state);
        async move {
            if req.method() == Method::CONNECT {
                handle_connect(req, state).await
            } else {
                handle_direct_http(req, state).await
            }
        }
    });
    http1::Builder::new()
        .preserve_header_case(true)
        .title_case_headers(true)
        .serve_connection(io, svc)
        .with_upgrades()
        .await
        .map_err(|err| DataError::Proxy(err.to_string()))
}

fn parse_authority(authority: &str, default_port: u16) -> Result<(String, u16), DataError> {
    let trimmed = authority.trim();
    if let Some((host, port_str)) = trimmed.rsplit_once(':') {
        let port = port_str
            .parse::<u16>()
            .map_err(|_| DataError::DisallowedHost(trimmed.to_string()))?;
        Ok((normalize_dns_host(host), port))
    } else {
        Ok((normalize_dns_host(trimmed), default_port))
    }
}

fn empty_response(status: StatusCode, body: &'static str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from_static(body.as_bytes())))
        .expect("static response")
}

async fn handle_connect(
    req: Request<Incoming>,
    state: Arc<ProxyState>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let ctx = &state.config;
    let Some(authority) = req.uri().authority().map(|a| a.as_str().to_string()) else {
        return Ok(empty_response(StatusCode::BAD_REQUEST, "missing authority"));
    };
    let Ok((host, port)) = parse_authority(&authority, 443) else {
        return Ok(empty_response(StatusCode::BAD_REQUEST, "invalid authority"));
    };
    if ctx.telemetry_blocker.check_connect_host(&host).is_some() {
        return Ok(Response::builder()
            .status(StatusCode::FORBIDDEN)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .header("x-sunrise-blocked", "telemetry")
            .body(Full::new(Bytes::from_static(b"telemetry host blocked")))
            .expect("blocked connect response"));
    }
    if !is_allowed_proxy_host(&host) {
        return Ok(empty_response(StatusCode::FORBIDDEN, "host not permitted"));
    }
    let Ok(leaf) = ctx.ca.issue_leaf_for_host(&host) else {
        return Ok(empty_response(StatusCode::FORBIDDEN, "certificate denied"));
    };

    let target_host = host.clone();
    tokio::spawn(async move {
        let Ok(upgraded) = hyper::upgrade::on(req).await else {
            return;
        };
        let acceptor = TlsAcceptor::from(Arc::clone(&leaf.server_config));
        let Ok(client_tls) = acceptor.accept(TokioIo::new(upgraded)).await else {
            return;
        };
        let inner_io = TokioIo::new(client_tls);
        let state_inner = Arc::clone(&state);
        let host_inner = target_host.clone();
        let svc = service_fn(move |inner_req: Request<Incoming>| {
            let state = Arc::clone(&state_inner);
            let host = host_inner.clone();
            async move { handle_tunnel_request(inner_req, host, port, state).await }
        });
        let _ = http1::Builder::new()
            .serve_connection(inner_io, svc)
            .with_upgrades()
            .await;
    });

    Ok(Response::builder()
        .status(StatusCode::OK)
        .body(Full::new(Bytes::new()))
        .expect("connect ok"))
}

async fn handle_direct_http(
    req: Request<Incoming>,
    state: Arc<ProxyState>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    let ctx = &state.config;
    let host = req
        .uri()
        .host()
        .map(normalize_dns_host)
        .or_else(|| {
            req.headers()
                .get(header::HOST)
                .and_then(|v| v.to_str().ok())
                .and_then(|h| parse_authority(h, 80).ok())
                .map(|(h, _)| h)
        })
        .unwrap_or_default();
    let direct_method = HttpMethod::parse(req.method().as_str());
    let direct_headers = headers_to_btree(req.headers());
    if let Some(blocked_resp) = ctx.telemetry_blocker.check_request_full(
        Some(&host),
        direct_method,
        req.uri()
            .path_and_query()
            .map(|pq| pq.as_str())
            .unwrap_or("/"),
        &direct_headers,
    ) {
        return Ok(btree_to_response(blocked_resp));
    }
    if !is_allowed_proxy_host(&host) {
        return Ok(empty_response(StatusCode::FORBIDDEN, "host not permitted"));
    }
    let port = req.uri().port_u16().unwrap_or(443);
    handle_tunnel_request(req, host, port, state).await
}

fn is_ws_upgrade(headers: &HeaderMap) -> bool {
    headers
        .get(header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("websocket"))
        .unwrap_or(false)
}

async fn handle_tunnel_request(
    req: Request<Incoming>,
    host: String,
    port: u16,
    state: Arc<ProxyState>,
) -> Result<Response<Full<Bytes>>, std::convert::Infallible> {
    if is_ws_upgrade(req.headers()) {
        return Ok(handle_ws_upgrade(req, host, port, Arc::clone(&state.config)).await);
    }
    match forward_http_request(req, &host, port, &state).await {
        Ok(resp) => Ok(resp),
        Err(_) => Ok(empty_response(StatusCode::BAD_GATEWAY, "upstream error")),
    }
}

fn headers_to_btree(headers: &HeaderMap) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (name, value) in headers {
        if let Ok(text) = value.to_str() {
            map.insert(name.as_str().to_string(), text.to_string());
        }
    }
    map
}

fn btree_to_response(resp: RestResponse) -> Response<Full<Bytes>> {
    let status = StatusCode::from_u16(resp.status).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut builder = Response::builder().status(status);
    for (name, value) in resp.headers {
        if name.eq_ignore_ascii_case("content-length")
            || name.eq_ignore_ascii_case("transfer-encoding")
        {
            continue;
        }
        if let (Ok(hn), Ok(hv)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(&value),
        ) {
            builder = builder.header(hn, hv);
        }
    }
    builder
        .body(Full::new(Bytes::from(resp.body)))
        .unwrap_or_else(|_| empty_response(StatusCode::BAD_GATEWAY, "bad response"))
}

async fn forward_http_request(
    req: Request<Incoming>,
    host: &str,
    port: u16,
    state: &ProxyState,
) -> Result<Response<Full<Bytes>>, DataError> {
    let ctx = &state.config;
    let method_str = req.method().as_str().to_string();
    let http_method = HttpMethod::parse(&method_str).unwrap_or(HttpMethod::Get);
    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let original_headers = req.headers().clone();
    let body_bytes = req
        .into_body()
        .collect()
        .await
        .map_err(|err| DataError::Proxy(err.to_string()))?
        .to_bytes();
    let body_opt = if body_bytes.is_empty() {
        None
    } else {
        Some(String::from_utf8_lossy(&body_bytes).into_owned())
    };

    let raw_req = RestRequest {
        method: http_method,
        path: path_and_query.clone(),
        headers: headers_to_btree(&original_headers),
        body: body_opt.clone(),
    };

    let mut out_method = method_str;
    let mut out_path = path_and_query.clone();
    let mut out_headers = original_headers.clone();
    let mut out_body = body_bytes;

    if let Some(blocked_resp) = ctx.telemetry_blocker.check_request_full(
        Some(host),
        Some(http_method),
        &path_and_query,
        &raw_req.headers,
    ) {
        return Ok(btree_to_response(blocked_resp));
    }

    match ctx
        .rest_pipeline
        .run_request_hooks_for_host("proxy", Some(host), &raw_req)
    {
        RestHookOutcome::Pass => {}
        RestHookOutcome::Cancel(cancel_resp) => {
            return Ok(btree_to_response(cancel_resp));
        }
        RestHookOutcome::MutateRequest(mutated) => {
            out_method = mutated.method.as_str().to_string();
            out_path = mutated.path;
            out_body = mutated.body.map(Bytes::from).unwrap_or_default();
            let mut merged = HeaderMap::new();
            for (name, val) in &mutated.headers {
                if is_scrubbed_header(name.as_str()) {
                    continue;
                }
                if let (Ok(hn), Ok(hv)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_str(val),
                ) {
                    merged.insert(hn, hv);
                }
            }
            for (name, val) in &original_headers {
                if is_scrubbed_header(name.as_str()) {
                    merged.insert(name.clone(), val.clone());
                }
            }
            out_headers = merged;
        }
    }

    let use_tls = ctx.upstream_override.as_ref().map_or(true, |ov| ov.use_tls);
    let scheme = if use_tls { "https" } else { "http" };
    let authority = format_authority(host, port, use_tls);
    let full_uri = format!("{scheme}://{authority}{out_path}");

    let resp: Response<Incoming> = send_with_stale_retry(
        &state.upstream_client,
        || {
            let mut req_builder = hyper::Request::builder()
                .method(out_method.as_str())
                .uri(full_uri.as_str());
            for (name, val) in &out_headers {
                if name == header::CONTENT_LENGTH || name == header::TRANSFER_ENCODING {
                    continue;
                }
                req_builder = req_builder.header(name, val);
            }
            if !out_headers.contains_key(header::HOST) {
                req_builder = req_builder.header(header::HOST, host);
            }
            req_builder
                .body(Full::new(out_body.clone()))
                .map_err(|err| DataError::Proxy(err.to_string()))
        },
        |err| DataError::Proxy(err.to_string()),
    )
    .await?;

    let status = resp.status().as_u16();
    let resp_headers = headers_to_btree(resp.headers());
    let resp_bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|err| DataError::Proxy(err.to_string()))?
        .to_bytes();
    let raw_resp = RestResponse {
        status,
        headers: resp_headers,
        body: String::from_utf8_lossy(&resp_bytes).into_owned(),
    };
    let route_key = route_bucket_key(http_method, &out_path);
    ctx.rate_limits.update_from_response(
        &route_key,
        raw_resp.status,
        &raw_resp.headers,
        &raw_resp.body,
        Instant::now(),
    );

    let effective_resp = ctx
        .rest_pipeline
        .run_response_hooks("proxy", &raw_req, &raw_resp);
    Ok(btree_to_response(effective_resp))
}

async fn handle_ws_upgrade(
    req: Request<Incoming>,
    host: String,
    port: u16,
    ctx: Arc<LoopbackProxyConfig>,
) -> Response<Full<Bytes>> {
    let Some(ws_key) = req
        .headers()
        .get(header::SEC_WEBSOCKET_KEY)
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned)
    else {
        return empty_response(StatusCode::BAD_REQUEST, "missing websocket key");
    };
    let accept = derive_accept_key(ws_key.as_bytes());
    let path_and_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let compression = GatewayCompression::from_uri_query(req.uri().query());

    let Ok(mut relay) = GatewayStreamRelay::new(compression) else {
        return empty_response(StatusCode::INTERNAL_SERVER_ERROR, "codec init failed");
    };

    tokio::spawn(async move {
        let Ok(upgraded) = hyper::upgrade::on(req).await else {
            return;
        };
        let client_ws =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, None).await;

        let (target_addr, use_tls, sni_host) = match &ctx.upstream_override {
            Some(ov) => (
                ov.target_addr,
                ov.use_tls,
                ov.sni_host.clone().unwrap_or_else(|| host.clone()),
            ),
            None => {
                let Ok(mut addrs) = tokio::net::lookup_host((host.as_str(), port)).await else {
                    return;
                };
                let Some(addr) = addrs.next() else {
                    return;
                };
                (addr, true, host.clone())
            }
        };

        let scheme = if use_tls { "wss" } else { "ws" };
        let upstream_uri = format!("{scheme}://{host}{path_and_query}");
        let Ok(tcp) = TcpStream::connect(target_addr).await else {
            return;
        };

        if use_tls {
            let Ok(server_name) = ServerName::try_from(sni_host) else {
                return;
            };
            let connector = TlsConnector::from(Arc::clone(&ctx.upstream_tls));
            let Ok(tls) = connector.connect(server_name, tcp).await else {
                return;
            };
            let Ok((upstream_ws, _)) = tokio_tungstenite::client_async(&upstream_uri, tls).await
            else {
                return;
            };
            relay_ws_bidi(client_ws, upstream_ws, &mut relay, &ctx).await;
        } else {
            let Ok((upstream_ws, _)) = tokio_tungstenite::client_async(&upstream_uri, tcp).await
            else {
                return;
            };
            relay_ws_bidi(client_ws, upstream_ws, &mut relay, &ctx).await;
        }
    });

    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(header::UPGRADE, "websocket")
        .header(header::CONNECTION, "Upgrade")
        .header(header::SEC_WEBSOCKET_ACCEPT, accept)
        .body(Full::new(Bytes::new()))
        .expect("ws upgrade response")
}

async fn relay_ws_bidi<C, U>(
    mut client_ws: WebSocketStream<C>,
    mut upstream_ws: WebSocketStream<U>,
    relay: &mut GatewayStreamRelay,
    ctx: &LoopbackProxyConfig,
) where
    C: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    U: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        tokio::select! {
            upstream_msg = upstream_ws.next() => {
                let Some(Ok(msg)) = upstream_msg else {
                    let _ = client_ws.close(None).await;
                    break;
                };
                match msg {
                    WsMessage::Binary(bin) => {
                        let Ok(res) = relay.process_inbound_chunk(&bin, &ctx.gateway_pipeline) else {
                            break;
                        };
                        if let (Some(ev), Some(store)) = (res.effective_event, &ctx.shadow_store) {
                            let _ = store.ingest_gateway_event(&ev);
                        }
                        if let Some(bytes) = res.wire_bytes {
                            if client_ws.send(WsMessage::Binary(bytes.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    WsMessage::Text(text) => {
                        let Ok(res) = relay.process_inbound_chunk(text.as_bytes(), &ctx.gateway_pipeline) else {
                            break;
                        };
                        if let (Some(ev), Some(store)) = (res.effective_event, &ctx.shadow_store) {
                            let _ = store.ingest_gateway_event(&ev);
                        }
                        if let Some(bytes) = res.wire_bytes {
                            if let Ok(out_text) = String::from_utf8(bytes) {
                                if client_ws.send(WsMessage::Text(out_text.into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    WsMessage::Ping(p) => {
                        if client_ws.send(WsMessage::Ping(p)).await.is_err() {
                            break;
                        }
                    }
                    WsMessage::Pong(p) => {
                        if client_ws.send(WsMessage::Pong(p)).await.is_err() {
                            break;
                        }
                    }
                    WsMessage::Close(c) => {
                        let _ = client_ws.send(WsMessage::Close(c)).await;
                        break;
                    }
                    WsMessage::Frame(_) => {}
                }
            }
            client_msg = client_ws.next() => {
                let Some(Ok(msg)) = client_msg else {
                    let _ = upstream_ws.close(None).await;
                    break;
                };
                match msg {
                    WsMessage::Text(text) => {
                        let Ok(outcome) = relay.process_outbound_json(&text, &ctx.gateway_pipeline) else {
                            break;
                        };
                        if let Some(out_text) = outcome {
                            if upstream_ws.send(WsMessage::Text(out_text.into())).await.is_err() {
                                break;
                            }
                        }
                    }
                    WsMessage::Binary(bin) => {
                        if upstream_ws.send(WsMessage::Binary(bin)).await.is_err() {
                            break;
                        }
                    }
                    WsMessage::Ping(p) => {
                        if upstream_ws.send(WsMessage::Ping(p)).await.is_err() {
                            break;
                        }
                    }
                    WsMessage::Pong(p) => {
                        if upstream_ws.send(WsMessage::Pong(p)).await.is_err() {
                            break;
                        }
                    }
                    WsMessage::Close(c) => {
                        let _ = upstream_ws.send(WsMessage::Close(c)).await;
                        break;
                    }
                    WsMessage::Frame(_) => {}
                }
            }
        }
    }
}
