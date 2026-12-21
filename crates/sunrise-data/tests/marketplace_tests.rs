use std::fs;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ed25519_dalek::SigningKey;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::pki_types::CertificateDer;
use sunrise_data::{
    DataError, DeveloperIdentity, MARKETPLACE_SCHEMA_VERSION, MarketplaceAsset, MarketplaceAuthor,
    MarketplaceCategory, MarketplaceClient, MarketplaceConfig, MarketplaceEntry,
    MarketplaceEntryPatch, MarketplaceIndex, MarketplaceSource, ReportReason,
    ReportSubmissionOutcome, compute_sha256_hex, filter_entries, sanitize_discord_invite,
    sign_entry_ed25519, validate_plugin_id, validate_relative_path, verify_entry_signature,
    verify_sha256_hex, version_satisfies,
};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

fn test_signing_key() -> SigningKey {
    SigningKey::from_bytes(&[7u8; 32])
}

fn make_entry(
    id: &str,
    name: &str,
    category: MarketplaceCategory,
    bundle_bytes: &[u8],
    assets: Vec<MarketplaceAsset>,
    bundle_loc: &str,
    signing_key: Option<&SigningKey>,
) -> MarketplaceEntry {
    let mut entry = MarketplaceEntry {
        id: id.to_owned(),
        name: name.to_owned(),
        version: "1.2.0".to_owned(),
        author: "Sunrise".to_owned(),
        authors: vec![MarketplaceAuthor {
            name: "Sunrise".to_owned(),
            role: Some("Maintainer".to_owned()),
        }],
        description: format!("{name} utility plugin"),
        readme_markdown: format!("# {name}\n\n## Features\n- Fast\n\n> Local note\n"),
        category,
        permissions: vec!["UI_SLOTS".to_owned()],
        subscribed_events: vec!["MESSAGE_CREATE".to_owned()],
        sha256: compute_sha256_hex(bundle_bytes),
        signature_ed25519: None,
        owner_pubkey: signing_key.map(|k| hex::encode(k.verifying_key().to_bytes())),
        discord_server: Some("https://discord.gg/sunrise-plugins".to_owned()),
        bundle_path_or_url: bundle_loc.to_owned(),
        assets,
        min_sunrise_version: "0.1.0".to_owned(),
    };
    if let Some(key) = signing_key {
        entry.signature_ed25519 = Some(sign_entry_ed25519(&entry, key));
    }
    entry
}

fn write_local_catalog(
    catalog_dir: &std::path::Path,
    plugins: Vec<MarketplaceEntry>,
    files: &[(&str, &[u8])],
) {
    fs::create_dir_all(catalog_dir).unwrap();
    for (rel, bytes) in files {
        let target = catalog_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(target, bytes).unwrap();
    }
    let index = MarketplaceIndex {
        schema_version: MARKETPLACE_SCHEMA_VERSION,
        registry_name: "Sunrise Test Catalog".to_owned(),
        updated_at: Some("2026-12-21T00:00:00Z".to_owned()),
        plugins,
    };
    fs::write(
        catalog_dir.join("index.json"),
        serde_json::to_vec_pretty(&index).unwrap(),
    )
    .unwrap();
}

#[test]
fn validation_and_search_helpers_work() {
    assert!(validate_plugin_id("silent-typing").is_ok());
    assert!(validate_plugin_id("plugin_2").is_ok());
    assert!(validate_plugin_id("../escape").is_err());
    assert!(validate_plugin_id("-leading").is_err());
    assert!(validate_plugin_id("a/b").is_err());
    assert!(validate_relative_path("assets/icon.svg").is_ok());
    assert!(validate_relative_path("../secret").is_err());
    assert!(validate_relative_path("C:\\Windows\\win.ini").is_err());
    assert!(validate_relative_path("/etc/passwd").is_err());
    assert!(version_satisfies("0.2.0", "0.1.0"));
    assert!(version_satisfies("1.0.0", "1.0.0"));
    assert!(!version_satisfies("0.1.0", "0.2.0"));

    assert!(sanitize_discord_invite("https://discord.gg/sunrise-plugins").is_ok());
    assert!(sanitize_discord_invite("https://discord.com/invite/abc123").is_ok());
    assert!(sanitize_discord_invite("https://www.discord.com/invite/abc-123").is_ok());
    assert!(sanitize_discord_invite("https://evil.com/invite/abc123").is_err());
    assert!(sanitize_discord_invite("http://discord.gg/sunrise").is_err());
    assert!(sanitize_discord_invite("https://discord.gg/").is_err());
    assert!(sanitize_discord_invite("https://discord.gg/abc_123").is_err());
    assert!(sanitize_discord_invite("https://discord.gg/abc?next=evil").is_err());
    assert!(sanitize_discord_invite("https://discord.gg/abc#frag").is_err());
    assert!(sanitize_discord_invite("https://discord.gg/abc/extra").is_err());
    assert!(sanitize_discord_invite("https://user@discord.gg/abc").is_err());
    assert!(sanitize_discord_invite("javascript:void(0)").is_err());
    assert!(sanitize_discord_invite("file:///C:/Windows/win.ini").is_err());

    let b = b"export default {};";
    let entries = vec![
        make_entry("clear-urls", "ClearURLs", MarketplaceCategory::Privacy, b, vec![], "clear-urls.js", None),
        make_entry("member-count", "MemberCount", MarketplaceCategory::Utility, b, vec![], "member-count.js", None),
        make_entry("quick-css", "QuickCSS", MarketplaceCategory::Appearance, b, vec![], "quick-css.js", None),
        make_entry("send-timestamps", "SendTimestamps", MarketplaceCategory::Chat, b, vec![], "send-timestamps.js", None),
    ];
    assert_eq!(filter_entries(&entries, "", None).len(), 4);
    assert_eq!(filter_entries(&entries, "", Some(MarketplaceCategory::Privacy)).len(), 1);
    assert_eq!(filter_entries(&entries, "css", None)[0].id, "quick-css");
    assert_eq!(filter_entries(&entries, "TIMESTAMPS", Some(MarketplaceCategory::Chat)).len(), 1);
    assert!(filter_entries(&entries, "clear", Some(MarketplaceCategory::Chat)).is_empty());
}

#[test]
fn local_install_verify_and_uninstall_lifecycle() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let catalog_dir = data_dir.join("marketplace");
    let bundle = b"export default { id: 'demo-plugin' };";
    let icon = b"<svg viewBox=\"0 0 24 24\"></svg>";
    let key = test_signing_key();
    let pubkey_hex = hex::encode(key.verifying_key().to_bytes());

    let entry = make_entry(
        "demo-plugin",
        "DemoPlugin",
        MarketplaceCategory::Utility,
        bundle,
        vec![MarketplaceAsset {
            path: "assets/demo.svg".to_owned(),
            sha256: compute_sha256_hex(icon),
            source: "plugins/demo-plugin/demo.svg".to_owned(),
        }],
        "plugins/demo-plugin.js",
        Some(&key),
    );
    let mut no_attr = make_entry(
        "anon-plugin",
        "AnonPlugin",
        MarketplaceCategory::Chat,
        bundle,
        vec![],
        "plugins/anon.js",
        Some(&key),
    );
    no_attr.author.clear();
    no_attr.authors.clear();
    no_attr.discord_server = None;
    no_attr.signature_ed25519 = Some(sign_entry_ed25519(&no_attr, &key));
    assert!(no_attr.display_authors().is_empty());

    write_local_catalog(
        &catalog_dir,
        vec![entry, no_attr],
        &[
            ("plugins/demo-plugin.js", bundle),
            ("plugins/demo-plugin/demo.svg", icon),
            ("plugins/anon.js", bundle),
        ],
    );

    let mut cfg = MarketplaceConfig::new(&data_dir);
    cfg.trusted_publisher_pubkey_hex = Some(pubkey_hex);
    let client = MarketplaceClient::new(cfg).unwrap();

    let index = client.load_index().unwrap();
    assert_eq!(client.last_source(), Some(MarketplaceSource::Local));
    assert_eq!(index.plugins.len(), 2);
    assert_eq!(client.search("demo", Some(MarketplaceCategory::Utility)).len(), 1);
    assert!(!client.is_installed("demo-plugin").unwrap());

    let pkg = client.install("demo-plugin").unwrap();
    assert!(pkg.entry_path.is_file());
    assert!(pkg.manifest_path.is_file());
    assert_eq!(pkg.asset_paths.len(), 1);
    assert!(pkg.asset_paths[0].is_file());
    assert_eq!(fs::read(&pkg.entry_path).unwrap(), bundle);
    assert_eq!(fs::read(&pkg.asset_paths[0]).unwrap(), icon);

    let disk_manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&pkg.manifest_path).unwrap()).unwrap();
    assert_eq!(disk_manifest["id"], "demo-plugin");
    assert_eq!(disk_manifest["entry"], "plugin.js");
    assert_eq!(disk_manifest["authors"][0], "Sunrise");
    assert_eq!(disk_manifest["discord_server"], "https://discord.gg/sunrise-plugins");

    let anon_pkg = client.install("anon-plugin").unwrap();
    let anon_manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(&anon_pkg.manifest_path).unwrap()).unwrap();
    assert_eq!(anon_manifest["authors"].as_array().unwrap().len(), 0);

    assert!(client.is_installed("demo-plugin").unwrap());
    assert!(client.verify_installed_integrity("demo-plugin").unwrap());
    assert_eq!(client.list_installed().unwrap().len(), 2);
    assert!(client.installed_state_path().is_file());

    let leftovers: Vec<_> = fs::read_dir(client.installed_root())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".staging-"))
        .collect();
    assert!(leftovers.is_empty());

    assert!(client.uninstall("demo-plugin").unwrap());
    assert!(!client.uninstall("demo-plugin").unwrap());
    assert!(!client.is_installed("demo-plugin").unwrap());
    assert!(!client.installed_root().join("demo-plugin").exists());
    assert_eq!(client.list_installed().unwrap().len(), 1);
}

#[test]
fn rejects_tampered_sha256_bad_ed25519_and_unsafe_links() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let catalog_dir = data_dir.join("marketplace");
    let original = b"export default { name: 'Clean' };";
    let tampered = b"export default { name: 'Evil' };";
    let key = test_signing_key();
    let other_key = SigningKey::from_bytes(&[9u8; 32]);
    let pubkey_bytes = key.verifying_key().to_bytes();
    let pubkey_hex = hex::encode(pubkey_bytes);

    let sha_tampered_entry = make_entry(
        "bad-hash",
        "BadHash",
        MarketplaceCategory::Privacy,
        original,
        vec![],
        "bad-hash.js",
        Some(&key),
    );
    let unsigned_entry = make_entry(
        "unsigned",
        "Unsigned",
        MarketplaceCategory::Utility,
        original,
        vec![],
        "unsigned.js",
        None,
    );
    let wrong_sig_entry = make_entry(
        "wrong-sig",
        "WrongSig",
        MarketplaceCategory::Chat,
        original,
        vec![],
        "wrong-sig.js",
        Some(&other_key),
    );
    let mut meta_tampered_entry = make_entry(
        "meta-tampered",
        "MetaTampered",
        MarketplaceCategory::Appearance,
        original,
        vec![],
        "meta-tampered.js",
        Some(&key),
    );
    meta_tampered_entry.discord_server = Some("https://discord.gg/phish".to_owned());

    let bad_asset_entry = make_entry(
        "bad-asset",
        "BadAsset",
        MarketplaceCategory::Utility,
        original,
        vec![MarketplaceAsset {
            path: "assets/icon.svg".to_owned(),
            sha256: compute_sha256_hex(b"<svg>ok</svg>"),
            source: "icon-tampered.svg".to_owned(),
        }],
        "bad-asset.js",
        Some(&key),
    );

    assert!(verify_sha256_hex(original, &sha_tampered_entry.sha256).is_ok());
    assert!(verify_sha256_hex(tampered, &sha_tampered_entry.sha256).is_err());
    assert!(verify_entry_signature(&sha_tampered_entry, &pubkey_bytes).is_ok());
    assert!(verify_entry_signature(&wrong_sig_entry, &pubkey_bytes).is_err());
    assert!(verify_entry_signature(&meta_tampered_entry, &pubkey_bytes).is_err());

    write_local_catalog(
        &catalog_dir,
        vec![
            sha_tampered_entry,
            unsigned_entry,
            wrong_sig_entry,
            meta_tampered_entry,
            bad_asset_entry,
        ],
        &[
            ("bad-hash.js", tampered),
            ("unsigned.js", original),
            ("wrong-sig.js", original),
            ("meta-tampered.js", original),
            ("bad-asset.js", original),
            ("icon-tampered.svg", b"<svg>evil</svg>"),
        ],
    );

    let mut cfg = MarketplaceConfig::new(&data_dir);
    cfg.trusted_publisher_pubkey_hex = Some(pubkey_hex);
    let client = MarketplaceClient::new(cfg).unwrap();
    client.load_index().unwrap();

    for id in ["bad-hash", "unsigned", "wrong-sig", "meta-tampered", "bad-asset"] {
        assert!(client.install(id).is_err(), "expected {id} to fail verification");
        assert!(!client.installed_root().join(id).exists());
        assert!(!client.is_installed(id).unwrap());
    }

    let bad_link_dir = tmp.path().join("bad-links");
    fs::create_dir_all(&bad_link_dir).unwrap();
    let mut bad_link_entry = make_entry(
        "bad-link",
        "BadLink",
        MarketplaceCategory::Utility,
        original,
        vec![],
        "bad-link.js",
        None,
    );
    bad_link_entry.discord_server = Some("javascript:alert(1)".to_owned());
    write_local_catalog(&bad_link_dir, vec![bad_link_entry], &[("bad-link.js", original)]);
    let mut bad_cfg = MarketplaceConfig::new(tmp.path().join("bad-data"));
    bad_cfg.local_catalog_dir = Some(bad_link_dir);
    let bad_client = MarketplaceClient::new(bad_cfg).unwrap();
    assert!(bad_client.load_local_index().is_err());
}

#[test]
fn developer_ownership_edit_listing_and_submission_packaging() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let catalog_dir = data_dir.join("marketplace");
    let owner_key = test_signing_key();
    let other_key = SigningKey::from_bytes(&[11u8; 32]);
    let bundle = b"export default { id: 'owned-plugin' };";

    let owned = make_entry(
        "owned-plugin",
        "OwnedPlugin",
        MarketplaceCategory::Utility,
        bundle,
        vec![],
        "owned-plugin.js",
        Some(&owner_key),
    );
    let foreign = make_entry(
        "foreign-plugin",
        "ForeignPlugin",
        MarketplaceCategory::Chat,
        bundle,
        vec![],
        "foreign-plugin.js",
        Some(&other_key),
    );
    write_local_catalog(
        &catalog_dir,
        vec![owned, foreign],
        &[("owned-plugin.js", bundle), ("foreign-plugin.js", bundle)],
    );

    let client = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    let generated = client.ensure_developer_identity(Some("LocalDev".to_owned())).unwrap();
    assert_eq!(
        client.ensure_developer_identity(None).unwrap().pubkey_hex,
        generated.pubkey_hex
    );

    let dev_id = DeveloperIdentity::from_signing_key(&owner_key, Some("Tensor".to_owned()));
    client.save_developer_identity(&dev_id).unwrap();

    let index = client.load_local_index().unwrap();
    assert!(client.is_owned_by_local_user(&index.plugins[0]));
    assert!(!client.is_owned_by_local_user(&index.plugins[1]));

    let non_owner_err = client.update_owned_listing(MarketplaceEntryPatch {
        id: "foreign-plugin".to_owned(),
        description: Some("hijack".to_owned()),
        ..Default::default()
    });
    assert!(matches!(non_owner_err, Err(DataError::DisallowedHost(_))));

    let bad_url_err = client.update_owned_listing(MarketplaceEntryPatch {
        id: "owned-plugin".to_owned(),
        discord_server: Some(Some("https://evil.example/not-discord".to_owned())),
        ..Default::default()
    });
    assert!(bad_url_err.is_err());

    let updated = client
        .update_owned_listing(MarketplaceEntryPatch {
            id: "owned-plugin".to_owned(),
            description: Some("Updated description".to_owned()),
            readme_markdown: Some("# OwnedPlugin\n\n## Updated\n- Fresh README".to_owned()),
            discord_server: Some(Some("https://discord.com/invite/newcode".to_owned())),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(updated.description, "Updated description");
    assert_eq!(
        updated.discord_server.as_deref(),
        Some("https://discord.com/invite/newcode")
    );
    assert!(verify_entry_signature(&updated, &owner_key.verifying_key().to_bytes()).is_ok());

    let offline_report = client
        .submit_report(
            "foreign-plugin",
            ReportReason::BrokenCrashes,
            "Crashes when opening settings drawer.",
        )
        .unwrap();
    assert!(matches!(offline_report, ReportSubmissionOutcome::QueuedOffline { .. }));
    let queued = client.load_pending_reports().unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].plugin_id, "foreign-plugin");
    assert_eq!(queued[0].reason, ReportReason::BrokenCrashes);

    let sub_dir = tmp.path().join("my-submission");
    fs::create_dir_all(sub_dir.join("assets")).unwrap();
    fs::write(sub_dir.join("plugin.js"), b"export default { name: 'Sub' };").unwrap();
    fs::write(sub_dir.join("README.md"), "# Sub\n\n## Features\n- Packaged cleanly").unwrap();
    fs::write(sub_dir.join("assets/badge.svg"), b"<svg viewBox=\"0 0 16 16\"></svg>").unwrap();
    fs::write(
        sub_dir.join("sunrise.manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "id": "sub-plugin",
            "name": "SubPlugin",
            "version": "1.0.0",
            "description": "Submission demo plugin",
            "category": "Utility",
            "authors": [{ "name": "Tensor", "role": "Author" }],
            "permissions": ["UI_SLOTS"],
            "discord_server": "https://discord.gg/sub-demo",
            "assets": ["assets/badge.svg"]
        }))
        .unwrap(),
    )
    .unwrap();

    let pkg = client.validate_and_package_submission(&sub_dir).unwrap();
    assert_eq!(pkg.entry.id, "sub-plugin");
    assert_eq!(pkg.entry.assets.len(), 1);
    assert!(pkg.output_dir.join("entry.json").is_file());
    assert!(pkg.output_dir.join("sub-plugin.js").is_file());
    assert!(pkg.output_dir.join("README.md").is_file());
    assert!(pkg.output_dir.join("assets/badge.svg").is_file());
    assert!(verify_entry_signature(&pkg.entry, &owner_key.verifying_key().to_bytes()).is_ok());

    let bad_sub_dir = tmp.path().join("bad-submission");
    fs::create_dir_all(&bad_sub_dir).unwrap();
    fs::write(bad_sub_dir.join("plugin.js"), b"export default {};").unwrap();
    fs::write(
        bad_sub_dir.join("sunrise.manifest.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "id": "bad-sub",
            "name": "BadSub",
            "version": "1.0.0",
            "description": "Bad link test",
            "category": "Utility",
            "discord_server": "https://not-discord.example/invite/abc"
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(client.validate_and_package_submission(&bad_sub_dir).is_err());
}

#[test]
fn rejects_insecure_registry_url_and_path_traversal_bundle() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let mut insecure_cfg = MarketplaceConfig::new(&data_dir);
    insecure_cfg.registry_url = Some("http://example.com/index.json".to_owned());
    assert!(matches!(
        MarketplaceClient::new(insecure_cfg),
        Err(DataError::DisallowedHost(_))
    ));

    let secret_outside = tmp.path().join("outside.js");
    fs::write(&secret_outside, b"export default {};").unwrap();
    let catalog_dir = data_dir.join("marketplace");
    let entry = make_entry(
        "escape-attempt",
        "EscapeAttempt",
        MarketplaceCategory::Utility,
        b"export default {};",
        vec![],
        "../../outside.js",
        None,
    );
    write_local_catalog(&catalog_dir, vec![entry], &[]);

    let client = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    client.load_index().unwrap();
    assert!(client.install("escape-attempt").is_err());
    assert!(!client.is_installed("escape-attempt").unwrap());
}

#[tokio::test]
async fn https_registry_fetch_reports_and_offline_local_fallback() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let catalog_dir = data_dir.join("marketplace");
    let local_bundle = b"export default { from: 'local' };";
    let remote_bundle = b"export default { from: 'remote' };";

    let local_entry = make_entry(
        "local-plugin",
        "LocalPlugin",
        MarketplaceCategory::Utility,
        local_bundle,
        vec![],
        "local-plugin.js",
        None,
    );
    write_local_catalog(&catalog_dir, vec![local_entry], &[("local-plugin.js", local_bundle)]);

    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der());

    #[allow(deprecated)]
    let server_cfg = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert_der.clone()], key_der.into())
    .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();

    let remote_entry = make_entry(
        "remote-plugin",
        "RemotePlugin",
        MarketplaceCategory::Chat,
        remote_bundle,
        vec![],
        &format!("https://localhost:{}/plugins/remote-plugin.js", addr.port()),
        None,
    );
    let remote_index_json = serde_json::to_vec(&MarketplaceIndex {
        schema_version: MARKETPLACE_SCHEMA_VERSION,
        registry_name: "Remote Test".to_owned(),
        updated_at: None,
        plugins: vec![remote_entry],
    })
    .unwrap();

    let received_reports: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let reports_sink = Arc::clone(&received_reports);

    let server_task = tokio::spawn(async move {
        for _ in 0..3 {
            let (stream, _) = listener.accept().await.unwrap();
            let tls_stream = acceptor.accept(stream).await.unwrap();
            let io = TokioIo::new(tls_stream);
            let idx_body = remote_index_json.clone();
            let bundle_body = remote_bundle.to_vec();
            let reports_sink = Arc::clone(&reports_sink);
            let svc = service_fn(move |req: Request<Incoming>| {
                let idx_body = idx_body.clone();
                let bundle_body = bundle_body.clone();
                let reports_sink = Arc::clone(&reports_sink);
                async move {
                    let resp = match (req.method().as_str(), req.uri().path()) {
                        ("GET", "/index.json") => Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "application/json")
                            .body(Full::new(Bytes::from(idx_body)))
                            .unwrap(),
                        ("GET", "/plugins/remote-plugin.js") => Response::builder()
                            .status(StatusCode::OK)
                            .body(Full::new(Bytes::from(bundle_body)))
                            .unwrap(),
                        ("POST", "/reports") => {
                            let body = req.into_body().collect().await.unwrap().to_bytes();
                            reports_sink
                                .lock()
                                .unwrap()
                                .push(String::from_utf8_lossy(&body).into_owned());
                            Response::builder()
                                .status(StatusCode::CREATED)
                                .body(Full::new(Bytes::from_static(b"{\"ok\":true}")))
                                .unwrap()
                        }
                        _ => Response::builder()
                            .status(StatusCode::NOT_FOUND)
                            .body(Full::new(Bytes::new()))
                            .unwrap(),
                    };
                    Ok::<_, hyper::Error>(resp)
                }
            });
            let _ = http1::Builder::new().serve_connection(io, svc).await;
        }
    });

    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der).unwrap();
    #[allow(deprecated)]
    let client_tls = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_root_certificates(roots)
    .with_no_client_auth();

    let mut cfg = MarketplaceConfig::new(&data_dir);
    cfg.registry_url = Some(format!("https://localhost:{}/index.json", addr.port()));
    cfg.tls_config = Some(Arc::new(client_tls));
    cfg.request_timeout = Duration::from_secs(5);
    let client = MarketplaceClient::new(cfg).unwrap();

    let remote_idx = client.load_index_async().await.unwrap();
    assert_eq!(client.last_source(), Some(MarketplaceSource::Remote));
    assert_eq!(remote_idx.plugins[0].id, "remote-plugin");

    let pkg = client.install_async("remote-plugin").await.unwrap();
    assert_eq!(fs::read(pkg.entry_path).unwrap(), remote_bundle);

    let report_out = client
        .submit_report_async(
            "remote-plugin",
            ReportReason::MalwareSuspicious,
            "Unexpected outbound request reported.",
        )
        .await
        .unwrap();
    assert_eq!(report_out, ReportSubmissionOutcome::SentRemote { status: 201 });
    assert_eq!(received_reports.lock().unwrap().len(), 1);
    server_task.await.unwrap();

    client
        .set_registry_url(Some(format!("https://localhost:{}/unreachable.json", addr.port())))
        .unwrap();
    let fallback_idx = client.load_index_async().await.unwrap();
    assert_eq!(client.last_source(), Some(MarketplaceSource::LocalFallback));
    assert_eq!(fallback_idx.plugins[0].id, "local-plugin");
}

#[test]
fn real_repo_marketplace_catalog_loads_verifies_and_installs() {
    let repo_catalog = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("marketplace");
    assert!(repo_catalog.join("index.json").is_file());

    let tmp = TempDir::new().unwrap();
    let mut cfg = MarketplaceConfig::new(tmp.path().join("data"));
    cfg.local_catalog_dir = Some(repo_catalog);
    let client = MarketplaceClient::new(cfg).unwrap();

    let index = client.load_index().unwrap();
    assert_eq!(index.plugins.len(), 20);
    assert!(index.plugins.iter().all(|p| p.id != "silent-typing" && p.id != "no-track"));
    assert!(index.plugins.iter().any(|p| p.display_authors().is_empty()));
    assert!(index.plugins.iter().any(|p| p.discord_server.is_some()));

    for entry in &index.plugins {
        assert!(entry.readme_markdown.contains("# "));
        assert!(entry.readme_markdown.contains("## Features"));
        assert!(entry.readme_markdown.contains("- "));
        assert!(entry.readme_markdown.contains("`"));
        assert!(entry.readme_markdown.contains("> "));
        assert!(entry.readme_markdown.contains("```"));
        assert!(!entry.readme_markdown.contains("http://"));
        assert!(!entry.readme_markdown.contains("https://"));
        let pkg = client.install(&entry.id).unwrap();
        assert!(pkg.entry_path.is_file());
        assert!(pkg.manifest_path.is_file());
        assert!(client.verify_installed_integrity(&entry.id).unwrap());
    }
    assert_eq!(client.list_installed().unwrap().len(), 20);
    assert!(client.uninstall("clear-urls").unwrap());
    assert_eq!(client.list_installed().unwrap().len(), 19);
}
