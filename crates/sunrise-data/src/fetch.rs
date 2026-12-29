use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::select_ok;
use http::{HeaderName, HeaderValue, Method, Uri, header};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use sunrise_abi::is_forbidden_plugin_header;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tower_service::Service;

use crate::error::DataError;
use crate::http_client::{
    BoxConnectFuture, MaybeTlsStream, PooledClient, build_pooled_client, send_request,
};
use crate::marketplace::default_tls_config;

pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

const OWN_HEADERS: [HeaderName; 7] = [
    header::HOST,
    header::USER_AGENT,
    header::CONNECTION,
    header::CONTENT_LENGTH,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
    header::ACCEPT_ENCODING,
];

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct FetchOptions {
    pub method: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FetchReply {
    pub status: u16,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

struct Target {
    is_https: bool,
    host: String,
    port: u16,
    path: String,
}

impl Target {
    fn parse(url: &str) -> Result<Self, DataError> {
        let invalid = || DataError::InvalidArgument("this is not a web address".to_owned());
        if url.chars().any(|c| c.is_ascii_control()) {
            return Err(invalid());
        }
        let trimmed = url.trim();
        if trimmed.is_empty()
            || trimmed
                .chars()
                .any(|c| c.is_whitespace() || c == '\\')
        {
            return Err(invalid());
        }
        let uri: Uri = trimmed.parse().map_err(|_| invalid())?;
        let is_https = match uri.scheme_str() {
            Some(scheme) if scheme.eq_ignore_ascii_case("https") => true,
            Some(scheme) if scheme.eq_ignore_ascii_case("http") => false,
            _ => return Err(invalid()),
        };
        let authority = uri.authority().ok_or_else(invalid)?;
        let authority_str = authority.as_str();
        if authority_str.contains('@') {
            return Err(invalid());
        }
        let raw_host = authority.host();
        let rest = authority_str.strip_prefix(raw_host).ok_or_else(invalid)?;
        let port = if rest.is_empty() {
            if is_https { 443 } else { 80 }
        } else {
            let port_str = rest.strip_prefix(':').ok_or_else(invalid)?;
            if port_str.is_empty() || !port_str.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            let port: u16 = port_str.parse().map_err(|_| invalid())?;
            if port == 0 {
                return Err(invalid());
            }
            port
        };
        if raw_host.is_empty()
            || raw_host.contains('*')
            || raw_host.starts_with('.')
            || raw_host.ends_with('.')
            || raw_host.contains("..")
        {
            return Err(invalid());
        }
        let host = if raw_host.starts_with('[') || raw_host.ends_with(']') {
            let inner = raw_host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .ok_or_else(invalid)?;
            let addr: Ipv6Addr = inner.parse().map_err(|_| invalid())?;
            addr.to_string()
        } else {
            raw_host.to_ascii_lowercase()
        };
        Ok(Self {
            is_https,
            host,
            port,
            path: uri.path_and_query().map_or("/", |path| path.as_str()).to_owned(),
        })
    }

    fn follow(&self, location: &str) -> Option<Self> {
        if location.starts_with('/') && !location.starts_with("//") {
            if location
                .chars()
                .any(|c| c.is_ascii_control() || c.is_whitespace() || c == '\\')
            {
                return None;
            }
            let path = location.split('#').next()?.to_owned();
            return Some(Self {
                path,
                host: self.host.clone(),
                ..*self
            });
        }
        let is_same = |next: &Self| {
            (next.is_https, &next.host, next.port) == (self.is_https, &self.host, self.port)
        };
        Self::parse(location).ok().filter(is_same)
    }

    fn host_header(&self) -> String {
        let host = match self.host.contains(':') {
            true => format!("[{}]", self.host),
            false => self.host.clone(),
        };
        match (self.is_https, self.port) {
            (true, 443) | (false, 80) => host,
            (_, port) => format!("{host}:{port}"),
        }
    }

    fn full_uri(&self) -> String {
        let scheme = if self.is_https { "https" } else { "http" };
        let authority = self.host_header();
        format!("{scheme}://{authority}{}", self.path)
    }
}

async fn resolve_addresses(
    host: &str,
    port: u16,
    is_https: bool,
    allow_private_ips: bool,
) -> Result<Vec<SocketAddr>, DataError> {
    if !allow_private_ips && !is_https {
        return Err(DataError::DisallowedHost(format!(
            "{host} needs an address that starts with https://"
        )));
    }
    let found = tokio::net::lookup_host((host, port))
        .await
        .map_err(|_| DataError::Network(format!("{host} was not found")))?;
    let addresses: Vec<SocketAddr> = found
        .filter(|address| {
            if allow_private_ips {
                is_https || is_at_home(address.ip())
            } else {
                is_https && is_public_ip(address.ip())
            }
        })
        .collect();
    match addresses.is_empty() {
        true if !allow_private_ips => Err(DataError::DisallowedHost(format!(
            "{host} resolves to a non-public address"
        ))),
        true => Err(DataError::DisallowedHost(format!(
            "{host} needs an address that starts with https://"
        ))),
        false => Ok(addresses),
    }
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            let is_unspecified_net = a == 0;
            let is_cgnat = a == 100 && (b & 0b1100_0000) == 64;
            let is_ietf_protocol = a == 192 && b == 0 && c == 0;
            let is_reserved_or_broadcast = a >= 240;
            !(is_unspecified_net
                || v4.is_private()
                || is_cgnat
                || v4.is_loopback()
                || v4.is_link_local()
                || is_ietf_protocol
                || v4.is_documentation()
                || v4.is_multicast()
                || v4.is_broadcast()
                || is_reserved_or_broadcast)
        }
        IpAddr::V6(v6) => {
            let s = v6.segments();
            if s[..6] == [0x0064, 0xff9b, 0, 0, 0, 0] {
                let v4 = Ipv4Addr::from((u32::from(s[6]) << 16) | u32::from(s[7]));
                return is_public_ip(IpAddr::V4(v4));
            }
            let is_ipv4_compatible = s[0..6] == [0, 0, 0, 0, 0, 0];
            let is_ipv4_translated = s[0..4] == [0, 0, 0, 0] && s[4] == 0xffff && s[5] == 0;
            let is_site_local = (s[0] & 0xffc0) == 0xfec0;
            let is_discard_only = s[0] == 0x0100 && s[1] == 0 && s[2] == 0 && s[3] == 0;
            let is_documentation = s[0] == 0x2001 && s[1] == 0x0db8;
            let is_benchmarking = s[0] == 0x2001 && s[1] == 0x0002 && s[2] == 0;
            let is_local_nat64 = s[..3] == [0x0064, 0xff9b, 1];
            !(v6.is_unspecified()
                || v6.is_loopback()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || is_ipv4_compatible
                || is_ipv4_translated
                || is_site_local
                || is_discard_only
                || is_documentation
                || is_benchmarking
                || is_local_nat64)
        }
    }
}

fn is_at_home(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => {
            ip == Ipv6Addr::LOCALHOST || ip.is_unique_local() || ip.is_unicast_link_local()
        }
    }
}

#[derive(Clone)]
struct PluginConnector {
    tls_config: Arc<rustls::ClientConfig>,
    allow_private_ips: bool,
}

impl Service<Uri> for PluginConnector {
    type Response = MaybeTlsStream;
    type Error = DataError;
    type Future = BoxConnectFuture;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let tls_config = Arc::clone(&self.tls_config);
        let allow_private_ips = self.allow_private_ips;
        Box::pin(async move {
            let is_https = match uri.scheme_str() {
                Some("https") => true,
                Some("http") => false,
                _ => {
                    return Err(DataError::InvalidArgument(
                        "this is not a web address".to_owned(),
                    ));
                }
            };
            let host = uri
                .host()
                .filter(|host| !host.is_empty())
                .ok_or_else(|| DataError::InvalidArgument("this is not a web address".to_owned()))?
                .trim_matches(['[', ']'])
                .to_ascii_lowercase();
            let port = uri.port_u16().unwrap_or(if is_https { 443 } else { 80 });
            let addresses = resolve_addresses(&host, port, is_https, allow_private_ips).await?;
            let (v4, v6): (Vec<_>, Vec<_>) = addresses.into_iter().partition(SocketAddr::is_ipv4);
            let attempts = [v4, v6].map(|addresses| {
                Box::pin(async move { TcpStream::connect(&addresses[..]).await })
            });
            let (tcp, _) = select_ok(attempts)
                .await
                .map_err(|_| DataError::Network(format!("{host} cannot be reached")))?;
            if is_https {
                let name = ServerName::try_from(host)
                    .map_err(|err| DataError::Tls(err.to_string()))?;
                let tls = TlsConnector::from(tls_config)
                    .connect(name, tcp)
                    .await
                    .map_err(|err| DataError::Tls(err.to_string()))?;
                Ok(MaybeTlsStream::tls(tls))
            } else {
                Ok(MaybeTlsStream::plain(tcp))
            }
        })
    }
}

pub struct PluginHttp {
    public_client: PooledClient<PluginConnector>,
    private_client: PooledClient<PluginConnector>,
    timeout: Duration,
}

impl PluginHttp {
    pub fn new(timeout: Duration) -> Result<Self, DataError> {
        let tls_config = default_tls_config()?;
        let public_client = build_pooled_client(PluginConnector {
            tls_config: Arc::clone(&tls_config),
            allow_private_ips: false,
        });
        let private_client = build_pooled_client(PluginConnector {
            tls_config,
            allow_private_ips: true,
        });
        Ok(Self {
            public_client,
            private_client,
            timeout,
        })
    }

    pub async fn send(
        &self,
        url: &str,
        options: &FetchOptions,
        allow_private_ips: bool,
    ) -> Result<FetchReply, DataError> {
        let mut target = Target::parse(url)?;
        let host = target.host.clone();
        if !target.is_https && !allow_private_ips {
            return Err(DataError::DisallowedHost(format!(
                "{host} needs an address that starts with https://"
            )));
        }
        let method = options.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
        let method = Method::from_bytes(method.as_bytes())
            .map_err(|_| DataError::InvalidArgument("unknown method".to_owned()))?;
        let exchange = async {
            for _ in 0..MAX_REDIRECTS {
                let reply = self
                    .send_once(&target, &method, options, allow_private_ips)
                    .await?;
                let next = reply
                    .headers
                    .get("location")
                    .filter(|_| (300..400).contains(&reply.status) && method == Method::GET)
                    .and_then(|location| target.follow(location));
                match next {
                    Some(next) => target = next,
                    None => return Ok(reply),
                }
            }
            Err(DataError::Network(format!("{host} redirects in circles")))
        };
        tokio::time::timeout(self.timeout, exchange)
            .await
            .unwrap_or_else(|_| {
                let seconds = self.timeout.as_secs();
                Err(DataError::Network(format!("{host} did not answer within {seconds} seconds")))
            })
    }

    async fn send_once(
        &self,
        target: &Target,
        method: &Method,
        options: &FetchOptions,
        allow_private_ips: bool,
    ) -> Result<FetchReply, DataError> {
        let client = if allow_private_ips {
            &self.private_client
        } else {
            &self.public_client
        };
        let mut request = hyper::Request::builder()
            .method(method)
            .uri(target.full_uri())
            .header(header::HOST, target.host_header())
            .header(header::USER_AGENT, concat!("Sunrise/", env!("CARGO_PKG_VERSION")));
        for (name, value) in &options.headers {
            let name = HeaderName::try_from(name)
                .map_err(|_| DataError::InvalidArgument("invalid header name".to_owned()))?;
            let mut value = HeaderValue::from_str(value)
                .map_err(|_| DataError::InvalidArgument(format!("invalid value for {name}")))?;
            value.set_sensitive(true);
            if !OWN_HEADERS.contains(&name) && !is_forbidden_plugin_header(name.as_str()) {
                request = request.header(name, value);
            }
        }
        let body = Bytes::from(options.body.clone().unwrap_or_default());
        let request = request
            .body(Full::new(body))
            .map_err(|err| DataError::InvalidArgument(err.to_string()))?;
        let response = send_request(client, request, |_| {
            DataError::Network(format!("the connection to {} broke", target.host))
        })
        .await?;
        read_reply(&target.host, response).await
    }
}

async fn read_reply(
    host: &str,
    response: hyper::Response<Incoming>,
) -> Result<FetchReply, DataError> {
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())))
        .collect();
    let body = Limited::new(response.into_body(), MAX_BODY_BYTES)
        .collect()
        .await
        .map_err(|_| DataError::Network(format!("the answer of {host} is broken or too long")))?;
    Ok(FetchReply {
        status,
        headers,
        body: String::from_utf8_lossy(&body.to_bytes()).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn serve(replies: Vec<String>) -> (u16, tokio::task::JoinHandle<Vec<String>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for reply in replies {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = vec![0; 4096];
                let len = socket.read(&mut request).await.unwrap();
                requests.push(String::from_utf8_lossy(&request[..len]).into_owned());
                socket.write_all(reply.as_bytes()).await.unwrap();
            }
            requests
        });
        (port, server)
    }

    fn ok(body: &str) -> String {
        format!("HTTP/1.1 200 OK\r\nx-made-up: 1\r\ncontent-length: {}\r\n\r\n{body}", body.len())
    }

    fn moved(to: &str) -> String {
        format!("HTTP/1.1 302 Found\r\nlocation: {to}\r\ncontent-length: 0\r\n\r\n")
    }

    fn http() -> PluginHttp {
        PluginHttp::new(Duration::from_millis(600)).unwrap()
    }

    #[tokio::test]
    async fn sends_what_the_plugin_wants_and_says_that_it_is_sunrise() {
        let (port, server) = serve(vec![ok("grüße")]).await;
        let options: FetchOptions = serde_json::from_value(serde_json::json!({
            "method": "post",
            "headers": { "X-Key": "k", "User-Agent": "Mozilla/5.0", "Host": "example.com" },
            "body": "ä",
        }))
        .unwrap();
        let url = format!("http://localhost:{port}/translate?to=de");
        let reply = http().send(&url, &options, true).await.unwrap();
        assert_eq!((reply.status, reply.body.as_str()), (200, "grüße"));
        assert_eq!(reply.headers["x-made-up"], "1");

        let request = server.await.unwrap().remove(0).to_lowercase();
        assert!(request.starts_with("post /translate?to=de http/1.1\r\n"), "{request}");
        assert!(request.contains(&format!("host: localhost:{port}\r\n")), "{request}");
        assert!(request.contains("x-key: k\r\n") && request.contains("content-length: 2\r\n"));
        assert!(request.contains("user-agent: sunrise/") && !request.contains("mozilla"));
    }

    #[tokio::test]
    async fn follows_redirects_on_the_same_server_only() {
        let (other_port, other) = serve(vec![ok("other")]).await;
        let elsewhere = moved(&format!("http://127.0.0.1:{other_port}/"));
        let (port, server) = serve(vec![moved("/b"), ok("b"), elsewhere, moved("/c")]).await;
        let url = format!("http://127.0.0.1:{port}/a");
        let get = FetchOptions::default();
        assert_eq!(http().send(&url, &get, true).await.unwrap().body, "b");
        assert_eq!(http().send(&url, &get, true).await.unwrap().status, 302);
        let post = FetchOptions {
            method: Some("POST".to_owned()),
            ..FetchOptions::default()
        };
        assert_eq!(http().send(&url, &post, true).await.unwrap().status, 302);
        assert_eq!(server.await.unwrap().len(), 4);
        assert!(!other.is_finished(), "the other server was asked");
        other.abort();
    }

    #[tokio::test]
    async fn gives_up_after_the_time_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let http = PluginHttp::new(Duration::from_millis(100)).unwrap();
        let err = http.send(&url, &FetchOptions::default(), true).await.unwrap_err();
        assert!(err.to_string().contains("did not answer"), "{err}");
    }

    #[tokio::test]
    async fn only_the_home_network_works_without_encryption() {
        for ip in ["127.0.0.1", "10.1.2.3", "192.168.0.9", "172.16.0.1", "::1", "fd00::1"] {
            assert!(is_at_home(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["8.8.8.8", "172.32.0.1", "2001:4860:4860::8888", "::ffff:8.8.8.8", "0.0.0.0"] {
            assert!(!is_at_home(ip.parse().unwrap()), "{ip}");
        }
        let get = FetchOptions::default();
        let err = http().send("http://8.8.8.8/", &get, true).await.unwrap_err();
        assert!(matches!(err, DataError::DisallowedHost(_)), "{err}");
        for url in [
            "ftp://localhost/",
            "localhost",
            "https://",
            "",
            "https://user@example.com/",
            "https://example.com\\evil.com/",
            "https://example.com:notaport/",
            "https://example.com:99999/",
            "https://example.com./",
        ] {
            let err = http().send(url, &get, true).await.unwrap_err();
            assert!(matches!(err, DataError::InvalidArgument(_)), "{url}: {err}");
        }
    }

    #[tokio::test]
    async fn a_name_on_the_internet_does_not_lead_into_the_home_network() {
        let (port, server) = serve(vec![ok("router")]).await;
        let url = format!("http://localhost:{port}/");
        let err = http().send(&url, &FetchOptions::default(), false).await.unwrap_err();
        assert!(matches!(err, DataError::DisallowedHost(_)), "{err}");
        assert!(!server.is_finished(), "the server was asked");
        server.abort();
    }

    #[tokio::test]
    async fn https_disallows_private_and_loopback_ips_when_private_ips_disabled() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_clone = Arc::clone(&accepts);
        let server = tokio::spawn(async move {
            loop {
                let Ok((_stream, _)) = listener.accept().await else {
                    break;
                };
                accepts_clone.fetch_add(1, Ordering::SeqCst);
            }
        });

        let client = http();
        let get = FetchOptions::default();

        let https_ip_res = client
            .send(&format!("https://127.0.0.1:{port}/"), &get, false)
            .await;
        let https_localhost_res = client
            .send(&format!("https://localhost:{port}/"), &get, false)
            .await;
        let https_v6_res = client
            .send(&format!("https://[::1]:{port}/"), &get, false)
            .await;

        assert_eq!(accepts.load(Ordering::SeqCst), 0);
        assert!(
            matches!(https_ip_res, Err(DataError::DisallowedHost(_))),
            "{https_ip_res:?}"
        );
        assert!(
            matches!(https_localhost_res, Err(DataError::DisallowedHost(_))),
            "{https_localhost_res:?}"
        );
        assert!(
            matches!(https_v6_res, Err(DataError::DisallowedHost(_))),
            "{https_v6_res:?}"
        );
        server.abort();
    }

    #[test]
    fn is_public_ip_rejects_non_public_and_accepts_public_addresses() {
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "240.0.0.1",
            "192.0.2.1",
            "::",
            "::1",
            "fc00::1",
            "fd00::1",
            "fe80::1",
            "ff02::1",
            "2001:db8::1",
            "::ffff:127.0.0.1",
            "::ffff:10.0.0.1",
            "::ffff:169.254.169.254",
            "::ffff:100.64.0.1",
            "64:ff9b::7f00:1",
            "64:ff9b::c0a8:101",
            "64:ff9b:1::808:808",
        ] {
            assert!(!is_public_ip(ip.parse().unwrap()), "expected non-public: {ip}");
        }
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "172.32.0.1",
            "100.128.0.1",
            "2001:4860:4860::8888",
            "::ffff:8.8.8.8",
            "64:ff9b::808:808",
            "198.18.0.1",
            "198.19.255.255",
        ] {
            assert!(is_public_ip(ip.parse().unwrap()), "expected public: {ip}");
        }
    }

    async fn serve_keep_alive() -> (u16, Arc<std::sync::atomic::AtomicUsize>, tokio::task::JoinHandle<()>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use hyper::server::conn::http1;
        use hyper::service::service_fn;
        use hyper_util::rt::TokioIo;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_clone = Arc::clone(&accepts);
        let server = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                accepts_clone.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let svc = service_fn(|req: hyper::Request<Incoming>| async move {
                        let resp = match req.uri().path() {
                            "/first" => hyper::Response::builder()
                                .status(200)
                                .body(Full::new(Bytes::from_static(b"one")))
                                .unwrap(),
                            "/second" => hyper::Response::builder()
                                .status(200)
                                .body(Full::new(Bytes::from_static(b"two")))
                                .unwrap(),
                            "/redirect" => hyper::Response::builder()
                                .status(302)
                                .header(header::LOCATION, "/final")
                                .body(Full::new(Bytes::new()))
                                .unwrap(),
                            "/final" => hyper::Response::builder()
                                .status(200)
                                .body(Full::new(Bytes::from_static(b"landed")))
                                .unwrap(),
                            _ => hyper::Response::builder()
                                .status(404)
                                .body(Full::new(Bytes::from_static(b"missing")))
                                .unwrap(),
                        };
                        Ok::<_, std::convert::Infallible>(resp)
                    });
                    let _ = http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc)
                        .await;
                });
            }
        });
        (port, accepts, server)
    }

    #[tokio::test]
    async fn reuses_connection_across_sequential_requests_and_same_origin_redirect() {
        use std::sync::atomic::Ordering;

        let (port, accepts, server) = serve_keep_alive().await;
        let client = PluginHttp::new(Duration::from_secs(2)).unwrap();
        let get = FetchOptions::default();

        let r1 = client
            .send(&format!("http://127.0.0.1:{port}/first"), &get, true)
            .await
            .unwrap();
        assert_eq!((r1.status, r1.body.as_str()), (200, "one"));

        let r2 = client
            .send(&format!("http://127.0.0.1:{port}/second"), &get, true)
            .await
            .unwrap();
        assert_eq!((r2.status, r2.body.as_str()), (200, "two"));

        let r3 = client
            .send(&format!("http://127.0.0.1:{port}/redirect"), &get, true)
            .await
            .unwrap();
        assert_eq!((r3.status, r3.body.as_str()), (200, "landed"));

        assert_eq!(
            accepts.load(Ordering::SeqCst),
            1,
            "expected a single TCP connection to be reused across requests and same-origin redirect"
        );
        server.abort();
    }

    #[tokio::test]
    async fn recovers_from_stale_closed_pooled_connection() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let accepts_clone = Arc::clone(&accepts);
        let server = tokio::spawn(async move {
            for body in ["first", "second"] {
                let (mut socket, _) = listener.accept().await.unwrap();
                accepts_clone.fetch_add(1, Ordering::SeqCst);
                let mut buf = vec![0u8; 4096];
                let _ = socket.read(&mut buf).await.unwrap();
                let reply = ok(body);
                socket.write_all(reply.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });

        let client = PluginHttp::new(Duration::from_secs(2)).unwrap();
        let url = format!("http://127.0.0.1:{port}/");
        let get = FetchOptions::default();

        let r1 = client.send(&url, &get, true).await.unwrap();
        assert_eq!(r1.body, "first");
        tokio::time::sleep(Duration::from_millis(25)).await;
        let r2 = client.send(&url, &get, true).await.unwrap();
        assert_eq!(r2.body, "second");
        assert_eq!(accepts.load(Ordering::SeqCst), 2);
        server.await.unwrap();
    }

    #[tokio::test]
    async fn what_a_server_could_have_done_already_is_not_sent_again() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let asked = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&asked);
        let server = tokio::spawn(async move {
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                socket.read(&mut [0; 4096]).await.unwrap();
                count.fetch_add(1, Ordering::SeqCst);
            }
        });
        for (method, times) in [("POST", 1), ("GET", 2)] {
            let options = FetchOptions {
                method: Some(method.to_owned()),
                ..FetchOptions::default()
            };
            http().send(&url, &options, true).await.unwrap_err();
            assert_eq!(asked.swap(0, Ordering::SeqCst), times, "{method}");
        }
        server.abort();
    }

    #[tokio::test]
    async fn regression_per_request_connections_fail_reuse_assertion() {
        use std::sync::atomic::Ordering;
        use crate::http_client::build_pooled_client_with_pool;

        let (port, accepts, server) = serve_keep_alive().await;
        let tls_config = default_tls_config().unwrap();
        let unpooled = PluginHttp {
            public_client: build_pooled_client_with_pool(
                PluginConnector {
                    tls_config: Arc::clone(&tls_config),
                    allow_private_ips: false,
                },
                0,
                Some(Duration::ZERO),
            ),
            private_client: build_pooled_client_with_pool(
                PluginConnector {
                    tls_config,
                    allow_private_ips: true,
                },
                0,
                Some(Duration::ZERO),
            ),
            timeout: Duration::from_secs(2),
        };
        let get = FetchOptions::default();
        for path in ["/first", "/second", "/first"] {
            let reply = unpooled
                .send(&format!("http://127.0.0.1:{port}{path}"), &get, true)
                .await
                .unwrap();
            assert_eq!(reply.status, 200);
        }
        let total_accepts = accepts.load(Ordering::SeqCst);
        assert_eq!(total_accepts, 3);
        assert_ne!(
            total_accepts, 1,
            "unpooled per-request connections must fail the single-connection reuse check"
        );
        server.abort();
    }
}
