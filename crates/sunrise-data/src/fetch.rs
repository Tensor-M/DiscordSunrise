//! Requests that plugins send to other services. Discord's own requests do not come through here.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures_util::future::select_ok;
use http::{HeaderName, HeaderValue, Method, Uri, header};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::error::DataError;
use crate::marketplace::default_tls_config;

pub const FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
const MAX_REDIRECTS: usize = 5;

/// Set here, so that a request always says what it is and what it carries.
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
        let uri: Uri = url.trim().parse().map_err(|_| invalid())?;
        let is_https = match uri.scheme_str() {
            Some("https") => true,
            Some("http") => false,
            _ => return Err(invalid()),
        };
        let host = uri.host().filter(|host| !host.is_empty()).ok_or_else(invalid)?;
        Ok(Self {
            is_https,
            host: host.trim_matches(['[', ']']).to_ascii_lowercase(),
            port: uri.port_u16().unwrap_or(if is_https { 443 } else { 80 }),
            path: uri.path_and_query().map_or("/", |path| path.as_str()).to_owned(),
        })
    }

    /// Where a redirect leads, if that is on the same server.
    fn follow(&self, location: &str) -> Option<Self> {
        if location.starts_with('/') && !location.starts_with("//") {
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

    /// Without encryption, everyone on the way can read along. So that only goes to this PC and
    /// to the home network, whatever the name of the server says.
    async fn addresses(&self) -> Result<Vec<SocketAddr>, DataError> {
        let found = tokio::net::lookup_host((self.host.as_str(), self.port))
            .await
            .map_err(|_| DataError::Proxy(format!("{} was not found", self.host)))?;
        let addresses: Vec<SocketAddr> = found
            .filter(|address| self.is_https || is_at_home(address.ip()))
            .collect();
        match addresses.is_empty() {
            true => Err(DataError::DisallowedHost(format!(
                "{} needs an address that starts with https://",
                self.host
            ))),
            false => Ok(addresses),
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

pub struct PluginHttp {
    tls_config: Arc<rustls::ClientConfig>,
    timeout: Duration,
}

impl PluginHttp {
    pub fn new(timeout: Duration) -> Result<Self, DataError> {
        Ok(Self {
            tls_config: default_tls_config()?,
            timeout,
        })
    }

    /// Redirects are only followed on the same server. Otherwise the reply is the redirect.
    pub async fn send(&self, url: &str, options: &FetchOptions) -> Result<FetchReply, DataError> {
        let mut target = Target::parse(url)?;
        let host = target.host.clone();
        let method = options.method.as_deref().unwrap_or("GET").to_ascii_uppercase();
        let method = Method::from_bytes(method.as_bytes())
            .map_err(|_| DataError::InvalidArgument("unknown method".to_owned()))?;
        let exchange = async {
            for _ in 0..MAX_REDIRECTS {
                let reply = self.send_once(&target, &method, options).await?;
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
            Err(DataError::Proxy(format!("{host} redirects in circles")))
        };
        tokio::time::timeout(self.timeout, exchange)
            .await
            .unwrap_or_else(|_| {
                let seconds = self.timeout.as_secs();
                Err(DataError::Proxy(format!("{host} did not answer within {seconds} seconds")))
            })
    }

    async fn send_once(
        &self,
        target: &Target,
        method: &Method,
        options: &FetchOptions,
    ) -> Result<FetchReply, DataError> {
        let failed = |_| DataError::Proxy(format!("the connection to {} broke", target.host));
        // Windows takes two seconds to notice that nothing listens on an address of this PC, and
        // `localhost` has two. So both kinds are tried at the same time.
        let (v4, v6): (Vec<_>, Vec<_>) =
            target.addresses().await?.into_iter().partition(SocketAddr::is_ipv4);
        let attempts = [v4, v6].map(|addresses| {
            Box::pin(async move { TcpStream::connect(&addresses[..]).await })
        });
        let (tcp, _) = select_ok(attempts)
            .await
            .map_err(|_| DataError::Proxy(format!("{} cannot be reached", target.host)))?;
        let (mut sender, connection) = if target.is_https {
            let name = ServerName::try_from(target.host.clone())
                .map_err(|err| DataError::Tls(err.to_string()))?;
            let tls = TlsConnector::from(self.tls_config.clone())
                .connect(name, tcp)
                .await
                .map_err(|err| DataError::Tls(err.to_string()))?;
            let (sender, connection) = http1::handshake(TokioIo::new(tls)).await.map_err(failed)?;
            (sender, tokio::spawn(async move { connection.await.is_ok() }))
        } else {
            let (sender, connection) = http1::handshake(TokioIo::new(tcp)).await.map_err(failed)?;
            (sender, tokio::spawn(async move { connection.await.is_ok() }))
        };
        // Also closes the connection if this future is dropped, for example after the time limit.
        let _connection = AbortOnDrop(connection);

        let mut request = hyper::Request::builder()
            .method(method)
            .uri(&target.path)
            .header(header::HOST, target.host_header())
            .header(header::USER_AGENT, concat!("Sunrise/", env!("CARGO_PKG_VERSION")));
        for (name, value) in &options.headers {
            let name = HeaderName::try_from(name)
                .map_err(|_| DataError::InvalidArgument("invalid header name".to_owned()))?;
            let mut value = HeaderValue::from_str(value)
                .map_err(|_| DataError::InvalidArgument(format!("invalid value for {name}")))?;
            value.set_sensitive(true);
            if !OWN_HEADERS.contains(&name) {
                request = request.header(name, value);
            }
        }
        let body = Bytes::from(options.body.clone().unwrap_or_default());
        let request = request
            .body(Full::new(body))
            .map_err(|err| DataError::InvalidArgument(err.to_string()))?;
        let response = sender.send_request(request).await.map_err(failed)?;
        read_reply(&target.host, response).await
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<bool>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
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
        .map_err(|_| DataError::Proxy(format!("the answer of {host} is broken or too long")))?;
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

    /// Answers with `replies`, one connection each, and returns what it was sent.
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
        let reply = http().send(&url, &options).await.unwrap();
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
        assert_eq!(http().send(&url, &get).await.unwrap().body, "b");
        assert_eq!(http().send(&url, &get).await.unwrap().status, 302);
        let post = FetchOptions {
            method: Some("POST".to_owned()),
            ..FetchOptions::default()
        };
        assert_eq!(http().send(&url, &post).await.unwrap().status, 302);
        assert_eq!(server.await.unwrap().len(), 4);
        assert!(!other.is_finished(), "the other server was asked");
        other.abort();
    }

    #[tokio::test]
    async fn gives_up_after_the_time_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let http = PluginHttp::new(Duration::from_millis(100)).unwrap();
        let err = http.send(&url, &FetchOptions::default()).await.unwrap_err();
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
        let err = http().send("http://8.8.8.8/", &get).await.unwrap_err();
        assert!(matches!(err, DataError::DisallowedHost(_)), "{err}");
        for url in ["ftp://localhost/", "localhost", "https://", ""] {
            let err = http().send(url, &get).await.unwrap_err();
            assert!(matches!(err, DataError::InvalidArgument(_)), "{url}: {err}");
        }
    }
}
