use std::error::Error as StdError;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http::{Request, Response, Uri};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::rt::{Read, ReadBufCursor, Write};
use hyper_util::client::legacy::connect::{Connect, Connected, Connection};
use hyper_util::client::legacy::{Client, Error as LegacyClientError};
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use rustls_pki_types::ServerName;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;
use tower_service::Service;

use crate::error::DataError;

pub(crate) const DEFAULT_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const DEFAULT_POOL_MAX_IDLE_PER_HOST: usize = 8;

pub(crate) type PooledClient<C> = Client<C, Full<Bytes>>;
pub(crate) type BoxConnectFuture =
    Pin<Box<dyn Future<Output = Result<MaybeTlsStream, DataError>> + Send>>;

pub(crate) enum MaybeTlsStream {
    Plain(TokioIo<TcpStream>),
    Tls(TokioIo<TlsStream<TcpStream>>),
}

impl MaybeTlsStream {
    pub(crate) fn plain(stream: TcpStream) -> Self {
        Self::Plain(TokioIo::new(stream))
    }

    pub(crate) fn tls(stream: TlsStream<TcpStream>) -> Self {
        Self::Tls(TokioIo::new(stream))
    }
}

impl Read for MaybeTlsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(io) => Pin::new(io).poll_read(cx, buf),
            Self::Tls(io) => Pin::new(io).poll_read(cx, buf),
        }
    }
}

impl Write for MaybeTlsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(io) => Pin::new(io).poll_write(cx, buf),
            Self::Tls(io) => Pin::new(io).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(io) => Pin::new(io).poll_flush(cx),
            Self::Tls(io) => Pin::new(io).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(io) => Pin::new(io).poll_shutdown(cx),
            Self::Tls(io) => Pin::new(io).poll_shutdown(cx),
        }
    }

    fn is_write_vectored(&self) -> bool {
        match self {
            Self::Plain(io) => io.is_write_vectored(),
            Self::Tls(io) => io.is_write_vectored(),
        }
    }

    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(io) => Pin::new(io).poll_write_vectored(cx, bufs),
            Self::Tls(io) => Pin::new(io).poll_write_vectored(cx, bufs),
        }
    }
}

impl Connection for MaybeTlsStream {
    fn connected(&self) -> Connected {
        Connected::new()
    }
}

pub(crate) fn build_pooled_client<C>(connector: C) -> PooledClient<C>
where
    C: Connect + Clone,
{
    build_pooled_client_with_pool(
        connector,
        DEFAULT_POOL_MAX_IDLE_PER_HOST,
        Some(DEFAULT_POOL_IDLE_TIMEOUT),
    )
}

pub(crate) fn build_pooled_client_with_pool<C>(
    connector: C,
    max_idle_per_host: usize,
    idle_timeout: Option<Duration>,
) -> PooledClient<C>
where
    C: Connect + Clone,
{
    Client::builder(TokioExecutor::new())
        .pool_timer(TokioTimer::new())
        .pool_idle_timeout(idle_timeout)
        .pool_max_idle_per_host(max_idle_per_host)
        .retry_canceled_requests(true)
        .build(connector)
}

pub(crate) fn format_authority(host: &str, port: u16, is_https: bool) -> String {
    let bracketed = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    match (is_https, port) {
        (true, 443) | (false, 80) => bracketed,
        (_, port) => format!("{bracketed}:{port}"),
    }
}

pub(crate) async fn send_with_stale_retry<C, F, M>(
    client: &PooledClient<C>,
    build_request: F,
    map_transport_err: M,
) -> Result<Response<Incoming>, DataError>
where
    C: Connect + Clone + Send + Sync + 'static,
    F: Fn() -> Result<Request<Full<Bytes>>, DataError>,
    M: Fn(&LegacyClientError) -> DataError,
{
    let req = build_request()?;
    match client.request(req).await {
        Ok(resp) => Ok(resp),
        Err(err) if is_stale_connection_error(&err) => {
            let retry_req = build_request()?;
            client
                .request(retry_req)
                .await
                .map_err(|retry_err| map_client_error(&retry_err, &map_transport_err))
        }
        Err(err) => Err(map_client_error(&err, &map_transport_err)),
    }
}

fn is_stale_connection_error(err: &LegacyClientError) -> bool {
    if err.is_connect() {
        return false;
    }
    let mut cur = err.source();
    while let Some(source) = cur {
        if let Some(hyper_err) = source.downcast_ref::<hyper::Error>() {
            if hyper_err.is_incomplete_message()
                || hyper_err.is_closed()
                || hyper_err.is_canceled()
            {
                return true;
            }
        }
        if let Some(io_err) = source.downcast_ref::<io::Error>() {
            if matches!(
                io_err.kind(),
                io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::UnexpectedEof
            ) {
                return true;
            }
        }
        cur = source.source();
    }
    false
}

pub(crate) fn map_client_error<M>(err: &LegacyClientError, map_transport_err: M) -> DataError
where
    M: Fn(&LegacyClientError) -> DataError,
{
    let mut cur = err.source();
    while let Some(source) = cur {
        if let Some(data_err) = source.downcast_ref::<DataError>() {
            return clone_data_error(data_err);
        }
        cur = source.source();
    }
    map_transport_err(err)
}

fn clone_data_error(err: &DataError) -> DataError {
    match err {
        DataError::InvalidArgument(msg) => DataError::InvalidArgument(msg.clone()),
        DataError::DisallowedEndpoint(msg) => DataError::DisallowedEndpoint(msg.clone()),
        DataError::DisallowedHost(msg) => DataError::DisallowedHost(msg.clone()),
        DataError::RateLimited { retry_after_ms } => DataError::RateLimited {
            retry_after_ms: *retry_after_ms,
        },
        DataError::QuotaExceeded(msg) => DataError::QuotaExceeded(msg.clone()),
        DataError::WrongThread => DataError::WrongThread,
        DataError::QueueFull => DataError::QueueFull,
        DataError::Codec(msg) => DataError::Codec(msg.clone()),
        DataError::Tls(msg) => DataError::Tls(msg.clone()),
        DataError::Proxy(msg) => DataError::Proxy(msg.clone()),
        DataError::Storage(msg) => DataError::Storage(msg.clone()),
        DataError::Vault(msg) => DataError::Vault(msg.clone()),
        DataError::Json(e) => DataError::Proxy(e.to_string()),
        DataError::Io(e) => DataError::Io(io::Error::new(e.kind(), e.to_string())),
    }
}

#[derive(Clone)]
pub(crate) struct TlsConnectorService {
    tls_config: Arc<rustls::ClientConfig>,
}

impl TlsConnectorService {
    pub(crate) fn new(tls_config: Arc<rustls::ClientConfig>) -> Self {
        Self { tls_config }
    }
}

impl Service<Uri> for TlsConnectorService {
    type Response = MaybeTlsStream;
    type Error = DataError;
    type Future = BoxConnectFuture;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let tls_config = Arc::clone(&self.tls_config);
        Box::pin(async move {
            let host = uri
                .host()
                .ok_or_else(|| DataError::Proxy("missing host in request uri".to_string()))?
                .trim_matches(['[', ']'])
                .to_string();
            let port = uri.port_u16().unwrap_or(443);
            let tcp = TcpStream::connect((host.as_str(), port)).await?;
            let server_name =
                ServerName::try_from(host).map_err(|err| DataError::Tls(err.to_string()))?;
            let connector = TlsConnector::from(tls_config);
            let tls = connector
                .connect(server_name, tcp)
                .await
                .map_err(|err| DataError::Tls(err.to_string()))?;
            Ok(MaybeTlsStream::tls(tls))
        })
    }
}
