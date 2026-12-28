use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Empty, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::pki_types::{CertificateDer, ServerName};
use sunrise_data::{DataError, PooledDownloader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio_rustls::{TlsAcceptor, TlsConnector};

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

/// Mirrors the unpooled baseline (`sunrise_data::download`): a fresh Tokio runtime,
/// fresh `RootCertStore` copy, and unpooled TCP+TLS handshake per request.
fn unpooled_https_download(
    addr: SocketAddr,
    path: &str,
    cert_der: &CertificateDer<'static>,
) -> Vec<u8> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        roots.add(cert_der.clone()).unwrap();
        #[allow(deprecated)]
        let tls_cfg = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();

        let tcp = TcpStream::connect(addr).await.unwrap();
        let server_name = ServerName::try_from("localhost".to_owned()).unwrap();
        let tls = TlsConnector::from(Arc::new(tls_cfg))
            .connect(server_name, tcp)
            .await
            .unwrap();
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(tls))
            .await
            .unwrap();
        let conn_handle = tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method(http::Method::GET)
            .uri(path)
            .header(http::header::HOST, format!("localhost:{}", addr.port()))
            .header(http::header::USER_AGENT, "Sunrise")
            .body(Empty::<Bytes>::new())
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        conn_handle.abort();
        body.to_vec()
    })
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

#[test]
fn pooled_downloader_https_64_icon_batch_reuses_connections_and_is_faster() {
    const TOTAL_ICONS: usize = 64;
    const CONCURRENCY: usize = 6;

    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["127.0.0.1".to_owned(), "localhost".to_owned()]).unwrap();
    let cert_der: CertificateDer<'static> = cert.der().clone();
    let key_der = rustls::pki_types::PrivateKeyDer::try_from(signing_key.serialize_der()).unwrap();

    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    #[allow(deprecated)]
    let server_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(Arc::clone(&provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der)
            .unwrap(),
    );
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der.clone()).unwrap();
    #[allow(deprecated)]
    let client_cfg = Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );

    let server_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let payload = Bytes::from(vec![0x89u8; 2048]);
    let (addr, accepted, requests, server_handle) =
        server_rt.block_on(spawn_https_keepalive_server(server_cfg, payload.clone()));

    // 1. Unpooled baseline: 6 OS threads, fresh Tokio runtime + RootCertStore + TCP+TLS per icon.
    let unpooled_start = Instant::now();
    let next_idx = Arc::new(AtomicUsize::new(0));
    let mut threads = Vec::with_capacity(CONCURRENCY);
    for _ in 0..CONCURRENCY {
        let next_idx = Arc::clone(&next_idx);
        let cert_der = cert_der.clone();
        let expected_len = payload.len();
        threads.push(std::thread::spawn(move || {
            loop {
                let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                if idx >= TOTAL_ICONS {
                    break;
                }
                let bytes = unpooled_https_download(addr, &format!("/icons/{idx}.png"), &cert_der);
                assert_eq!(bytes.len(), expected_len);
            }
        }));
    }
    for t in threads {
        t.join().unwrap();
    }
    let unpooled_elapsed = unpooled_start.elapsed();
    let unpooled_conns = accepted.swap(0, Ordering::Relaxed);
    let unpooled_reqs = requests.swap(0, Ordering::Relaxed);

    // 2. Pooled: shared 2-thread http_rt + shared PooledDownloader + bounded concurrency 6.
    let http_rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("sunrise-http-bench")
        .enable_all()
        .build()
        .unwrap();
    let downloader = PooledDownloader::with_tls_config(client_cfg, false);

    let pooled_start = Instant::now();
    http_rt.block_on(async {
        let next_idx = Arc::new(AtomicUsize::new(0));
        let mut workers = Vec::with_capacity(CONCURRENCY);
        for _ in 0..CONCURRENCY {
            let downloader = downloader.clone();
            let next_idx = Arc::clone(&next_idx);
            let expected_len = payload.len();
            let port = addr.port();
            workers.push(tokio::spawn(async move {
                loop {
                    let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                    if idx >= TOTAL_ICONS {
                        break;
                    }
                    let url = format!("https://localhost:{port}/icons/{idx}.png");
                    let bytes = downloader
                        .download(&url, 1024 * 1024, Duration::from_secs(15))
                        .await
                        .unwrap();
                    assert_eq!(bytes.len(), expected_len);
                }
            }));
        }
        for worker in workers {
            worker.await.unwrap();
        }
    });
    let pooled_elapsed = pooled_start.elapsed();
    let pooled_conns = accepted.load(Ordering::Relaxed);
    let pooled_reqs = requests.load(Ordering::Relaxed);

    server_handle.abort();

    eprintln!(
        "64-icon HTTPS batch: unpooled={:?} ({unpooled_conns} conns/{unpooled_reqs} reqs), pooled={:?} ({pooled_conns} conns/{pooled_reqs} reqs), speedup={:.2}x",
        unpooled_elapsed,
        pooled_elapsed,
        unpooled_elapsed.as_secs_f64() / pooled_elapsed.as_secs_f64().max(1e-9),
    );

    assert_eq!(unpooled_reqs, TOTAL_ICONS);
    assert_eq!(unpooled_conns, TOTAL_ICONS);
    assert_eq!(pooled_reqs, TOTAL_ICONS);
    assert!(
        pooled_conns < TOTAL_ICONS / 3,
        "expected far fewer pooled HTTPS connections than {TOTAL_ICONS}, got {pooled_conns}"
    );
    assert!(
        pooled_elapsed < unpooled_elapsed,
        "expected pooled batch ({pooled_elapsed:?}) to be faster than unpooled ({unpooled_elapsed:?})"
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
        let url = format!("https://localhost:{}/icons/{i}.png", addr.port());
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
