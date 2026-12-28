use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::pki_types::CertificateDer;
use sunrise_data::{DataError, PooledDownloader};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_rustls::TlsAcceptor;

fn make_local_tls() -> (Arc<rustls::ServerConfig>, Arc<rustls::ClientConfig>) {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["127.0.0.1".to_owned(), "localhost".to_owned()]).unwrap();
    let cert_der: CertificateDer<'static> = cert.der().clone();
    let key_der = rustls::pki_types::PrivateKeyDer::try_from(signing_key.serialize_der()).unwrap();

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());

    #[allow(deprecated)]
    let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der)
        .unwrap();

    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der).unwrap();
    #[allow(deprecated)]
    let client_cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();

    (Arc::new(server_cfg), Arc::new(client_cfg))
}

async fn spawn_http_keepalive_server() -> (
    SocketAddr,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let accepted_c = Arc::clone(&accepted);
    let requests_c = Arc::clone(&requests);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            accepted_c.fetch_add(1, Ordering::Relaxed);
            let requests_c = Arc::clone(&requests_c);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |req: Request<Incoming>| {
                    let requests_c = Arc::clone(&requests_c);
                    async move {
                        requests_c.fetch_add(1, Ordering::Relaxed);
                        let path = req.uri().path().to_owned();
                        let body = format!("icon:{path}");
                        Ok::<_, hyper::Error>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("content-length", body.len())
                                .body(Full::new(Bytes::from(body)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });

    (addr, accepted, requests, handle)
}

async fn spawn_https_keepalive_server(
    server_cfg: Arc<rustls::ServerConfig>,
    payload: Bytes,
) -> (
    SocketAddr,
    Arc<AtomicUsize>,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = TlsAcceptor::from(server_cfg);
    let accepted = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(AtomicUsize::new(0));
    let accepted_c = Arc::clone(&accepted);
    let requests_c = Arc::clone(&requests);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let acceptor = acceptor.clone();
            let accepted_c = Arc::clone(&accepted_c);
            let requests_c = Arc::clone(&requests_c);
            let payload = payload.clone();
            tokio::spawn(async move {
                let Ok(tls) = acceptor.accept(stream).await else {
                    return;
                };
                accepted_c.fetch_add(1, Ordering::Relaxed);
                let io = TokioIo::new(tls);
                let svc = service_fn(move |_req: Request<Incoming>| {
                    let requests_c = Arc::clone(&requests_c);
                    let payload = payload.clone();
                    async move {
                        requests_c.fetch_add(1, Ordering::Relaxed);
                        Ok::<_, hyper::Error>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("content-length", payload.len())
                                .body(Full::new(payload))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });

    (addr, accepted, requests, handle)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pooled_downloader_reuses_loopback_http_connections() {
    let (addr, accepted, requests, server_handle) = spawn_http_keepalive_server().await;
    let downloader = PooledDownloader::with_loopback_http(true).unwrap();

    const TOTAL_ICONS: usize = 64;
    const CONCURRENCY: usize = 6;
    let sem = Arc::new(Semaphore::new(CONCURRENCY));
    let mut tasks = Vec::with_capacity(TOTAL_ICONS);

    for i in 0..TOTAL_ICONS {
        let downloader = downloader.clone();
        let sem = Arc::clone(&sem);
        let url = format!("http://{addr}/icons/{i}/hash{i}.png?size=64");
        tasks.push(tokio::spawn(async move {
            let _permit = sem.acquire().await.unwrap();
            let body = downloader
                .download(&url, 1024 * 1024, Duration::from_secs(5))
                .await
                .unwrap();
            assert_eq!(body, format!("icon:/icons/{i}/hash{i}.png").as_bytes());
        }));
    }

    for task in tasks {
        task.await.unwrap();
    }
    server_handle.abort();

    let total_reqs = requests.load(Ordering::Relaxed);
    let total_conns = accepted.load(Ordering::Relaxed);
    assert_eq!(total_reqs, TOTAL_ICONS);
    assert!(
        total_conns <= CONCURRENCY * 2,
        "expected pooled keep-alive reuse (<= {} TCP connections), got {total_conns} for {total_reqs} requests",
        CONCURRENCY * 2
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pooled_downloader_preserves_redirects_retries_limits_and_timeouts() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let retry_429_attempts = Arc::new(AtomicUsize::new(0));
    let retry_503_attempts = Arc::new(AtomicUsize::new(0));
    let retry_429_c = Arc::clone(&retry_429_attempts);
    let retry_503_c = Arc::clone(&retry_503_attempts);

    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let retry_429_c = Arc::clone(&retry_429_c);
            let retry_503_c = Arc::clone(&retry_503_c);
            tokio::spawn(async move {
                let io = TokioIo::new(stream);
                let svc = service_fn(move |req: Request<Incoming>| {
                    let retry_429_c = Arc::clone(&retry_429_c);
                    let retry_503_c = Arc::clone(&retry_503_c);
                    async move {
                        let resp = match req.uri().path() {
                            "/redirect" => Response::builder()
                                .status(StatusCode::FOUND)
                                .header("location", "/final")
                                .body(Full::new(Bytes::new()))
                                .unwrap(),
                            "/final" => Response::builder()
                                .status(StatusCode::OK)
                                .body(Full::new(Bytes::from_static(b"reached")))
                                .unwrap(),
                            "/loop" => Response::builder()
                                .status(StatusCode::FOUND)
                                .header("location", "/loop")
                                .body(Full::new(Bytes::new()))
                                .unwrap(),
                            "/retry-429" => {
                                if retry_429_c.fetch_add(1, Ordering::Relaxed) == 0 {
                                    Response::builder()
                                        .status(StatusCode::TOO_MANY_REQUESTS)
                                        .body(Full::new(Bytes::from_static(b"slow down")))
                                        .unwrap()
                                } else {
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .body(Full::new(Bytes::from_static(b"ok-429")))
                                        .unwrap()
                                }
                            }
                            "/retry-503" => {
                                if retry_503_c.fetch_add(1, Ordering::Relaxed) == 0 {
                                    Response::builder()
                                        .status(StatusCode::SERVICE_UNAVAILABLE)
                                        .body(Full::new(Bytes::from_static(b"busy")))
                                        .unwrap()
                                } else {
                                    Response::builder()
                                        .status(StatusCode::OK)
                                        .body(Full::new(Bytes::from_static(b"ok-503")))
                                        .unwrap()
                                }
                            }
                            "/too-large" => Response::builder()
                                .status(StatusCode::OK)
                                .header("content-length", "1024")
                                .body(Full::new(Bytes::from(vec![b'x'; 1024])))
                                .unwrap(),
                            "/slow" => {
                                tokio::time::sleep(Duration::from_millis(400)).await;
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .body(Full::new(Bytes::from_static(b"late")))
                                    .unwrap()
                            }
                            _ => Response::builder()
                                .status(StatusCode::NOT_FOUND)
                                .body(Full::new(Bytes::from_static(b"missing")))
                                .unwrap(),
                        };
                        Ok::<_, hyper::Error>(resp)
                    }
                });
                let _ = http1::Builder::new()
                    .keep_alive(true)
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });

    // Default downloader rejects loopback HTTP.
    let https_only = PooledDownloader::new().unwrap();
    let err = https_only
        .download(&format!("http://{addr}/final"), 1024, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(matches!(err, DataError::DisallowedHost(_)));

    // Loopback-enabled downloader follows relative redirects.
    let downloader = PooledDownloader::with_loopback_http(true).unwrap();
    let body = downloader
        .download(
            &format!("http://{addr}/redirect"),
            1024,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(body, b"reached");

    // Redirect loop stops after MAX_ADDRESSES.
    let err = downloader
        .download(&format!("http://{addr}/loop"), 1024, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("too many redirects"));

    // 429 and 503 are retried.
    let body = downloader
        .download(
            &format!("http://{addr}/retry-429"),
            1024,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(body, b"ok-429");
    assert_eq!(retry_429_attempts.load(Ordering::Relaxed), 2);

    let body = downloader
        .download(
            &format!("http://{addr}/retry-503"),
            1024,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
    assert_eq!(body, b"ok-503");
    assert_eq!(retry_503_attempts.load(Ordering::Relaxed), 2);

    // 404 is not retried.
    let err = downloader
        .download(
            &format!("http://{addr}/missing"),
            1024,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("HTTP 404"));

    // max_bytes limit is enforced.
    let err = downloader
        .download(
            &format!("http://{addr}/too-large"),
            128,
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(matches!(err, DataError::QuotaExceeded(_)));

    // Timeout is enforced.
    let err = downloader
        .download(
            &format!("http://{addr}/slow"),
            1024,
            Duration::from_millis(80),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timed out"));

    server.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pooled_downloader_reuses_https_connections() {
    let (server_cfg, client_cfg) = make_local_tls();
    let payload = Bytes::from_static(b"png-bytes");
    let (addr, accepted, requests, server_handle) =
        spawn_https_keepalive_server(server_cfg, payload.clone()).await;

    let downloader = PooledDownloader::with_tls_config(client_cfg, false);
    for i in 0..16 {
        let url = format!("https://127.0.0.1:{}/icons/{i}.png", addr.port());
        let body = downloader
            .download(&url, 1024, Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(body, payload.as_ref());
    }
    server_handle.abort();

    assert_eq!(requests.load(Ordering::Relaxed), 16);
    let conns = accepted.load(Ordering::Relaxed);
    assert!(
        conns <= 4,
        "sequential HTTPS requests should reuse TLS connections (expected <= 4 for 16 requests, got {conns})"
    );
}
