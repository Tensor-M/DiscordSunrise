use std::fs;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use http::{Request, Response, StatusCode};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::pki_types::CertificateDer;
use sunrise_data::{
    DataError, DownloadOptions, MARKETPLACE_SCHEMA_VERSION, MarketplaceAsset, MarketplaceAuthor,
    MarketplaceCategory, MarketplaceClient, MarketplaceConfig, MarketplaceEntry, MarketplaceIndex,
    MarketplaceSource, compute_sha256_hex, download_with_options, filter_entries,
    sanitize_discord_invite, validate_plugin_id, validate_relative_path, verify_sha256_hex,
    version_satisfies,
};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_rustls::TlsAcceptor;

fn make_entry(
    id: &str,
    name: &str,
    category: MarketplaceCategory,
    bundle_bytes: &[u8],
    assets: Vec<MarketplaceAsset>,
    bundle_loc: &str,
) -> MarketplaceEntry {
    MarketplaceEntry {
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
        discord_server: Some("https://discord.gg/sunrise-plugins".to_owned()),
        bundle_path_or_url: bundle_loc.to_owned(),
        assets,
        min_sunrise_version: "0.1.0".to_owned(),
        source_path: format!("plugins/community/{id}"),
    }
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
    assert_eq!(MarketplaceConfig::new(".").sunrise_version, env!("CARGO_PKG_VERSION"));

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
        make_entry("clear-urls", "ClearURLs", MarketplaceCategory::Privacy, b, vec![], "clear-urls.js"),
        make_entry("member-count", "MemberCount", MarketplaceCategory::Utility, b, vec![], "member-count.js"),
        make_entry("quick-css", "QuickCSS", MarketplaceCategory::Appearance, b, vec![], "quick-css.js"),
        make_entry("send-timestamps", "SendTimestamps", MarketplaceCategory::Chat, b, vec![], "send-timestamps.js"),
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
    );
    let mut no_attr = make_entry(
        "anon-plugin",
        "AnonPlugin",
        MarketplaceCategory::Chat,
        bundle,
        vec![],
        "plugins/anon.js",
    );
    no_attr.author.clear();
    no_attr.authors.clear();
    no_attr.discord_server = None;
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

    let client = MarketplaceClient::from_data_dir(&data_dir).unwrap();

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

    // While one of its files is in use, removing it does nothing at all.
    let open_file = fs::File::open(&pkg.entry_path).unwrap();
    assert!(client.uninstall("demo-plugin").is_err());
    assert!(client.verify_installed_integrity("demo-plugin").unwrap());
    drop(open_file);

    assert!(client.uninstall("demo-plugin").unwrap());
    assert!(!client.uninstall("demo-plugin").unwrap());
    assert!(!client.is_installed("demo-plugin").unwrap());
    assert!(!client.installed_root().join("demo-plugin").exists());
    assert_eq!(client.list_installed().unwrap().len(), 1);
}

#[test]
fn rejects_changed_files_and_skips_broken_entries() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let catalog_dir = data_dir.join("marketplace");
    let original = b"export default { name: 'Clean' };";
    let tampered = b"export default { name: 'Evil' };";

    let sha_tampered_entry = make_entry(
        "bad-hash",
        "BadHash",
        MarketplaceCategory::Privacy,
        original,
        vec![],
        "bad-hash.js",
    );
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
    );

    assert!(verify_sha256_hex(original, &sha_tampered_entry.sha256).is_ok());
    assert!(verify_sha256_hex(tampered, &sha_tampered_entry.sha256).is_err());
    write_local_catalog(
        &catalog_dir,
        vec![sha_tampered_entry, bad_asset_entry],
        &[
            ("bad-hash.js", tampered),
            ("bad-asset.js", original),
            ("icon-tampered.svg", b"<svg>evil</svg>"),
        ],
    );

    let client = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    client.load_index().unwrap();

    for id in ["bad-hash", "bad-asset"] {
        assert!(client.install(id).is_err(), "expected {id} to fail verification");
        assert!(!client.installed_root().join(id).exists());
        assert!(!client.is_installed(id).unwrap());
    }

    let entry = |id: &str| {
        make_entry(
            id,
            id,
            MarketplaceCategory::Utility,
            original,
            vec![],
            "plugin.js",
        )
    };
    let mut bad_link = entry("bad-link");
    bad_link.discord_server = Some("javascript:alert(1)".to_owned());
    let mut unknown_category = serde_json::to_value(entry("from-the-future")).unwrap();
    unknown_category["category"] = "Games".into();
    let index = serde_json::json!({
        "schema_version": MARKETPLACE_SCHEMA_VERSION,
        "registry_name": "Test",
        "plugins": [bad_link, unknown_category, 5, entry("good"), entry("good")],
    });
    fs::write(catalog_dir.join("index.json"), index.to_string()).unwrap();
    let shown = client.load_local_index().unwrap();
    let ids: Vec<_> = shown.plugins.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["good"], "one broken entry must not hide the others");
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
    );
    write_local_catalog(&catalog_dir, vec![entry], &[]);

    let client = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    client.load_index().unwrap();
    assert!(client.install("escape-attempt").is_err());
    assert!(!client.is_installed("escape-attempt").unwrap());
}

/// Answers one HTTPS request after the other from `files`, until the client goes away.
async fn serve(files: Vec<(&'static str, Vec<u8>)>) -> (SocketAddr, Arc<rustls::ClientConfig>) {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der());
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_cfg = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert_der.clone()], key_der.into())
        .unwrap();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der).unwrap();
    let client_tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();

    let acceptor = TlsAcceptor::from(Arc::new(server_cfg));
    let listener = TcpListener::bind("localhost:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let Ok(tls_stream) = acceptor.accept(stream).await else {
                continue;
            };
            let service = service_fn(|req: Request<Incoming>| {
                let file = files.iter().find(|(path, _)| *path == req.uri().path());
                let (status, body) = match file {
                    Some((_, body)) => (StatusCode::OK, body.clone()),
                    None => (StatusCode::NOT_FOUND, Vec::new()),
                };
                let answer = Response::builder()
                    .status(status)
                    .body(Full::new(Bytes::from(body)))
                    .unwrap();
                std::future::ready(Ok::<_, hyper::Error>(answer))
            });
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(tls_stream), service)
                .await;
        }
    });
    (addr, Arc::new(client_tls))
}

#[tokio::test(flavor = "multi_thread")]
async fn reads_the_catalog_from_the_registry_and_keeps_it_for_later() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let local_bundle = b"export default { from: 'local' };";
    let remote_bundle = b"export default { from: 'remote' };";
    let entry = |id: &str, bundle: &[u8]| {
        make_entry(
            id,
            id,
            MarketplaceCategory::Chat,
            bundle,
            vec![],
            &format!("packages/{id}/1.js"),
        )
    };
    let local_catalog = data_dir.join("marketplace");
    write_local_catalog(
        &local_catalog,
        vec![entry("local-plugin", local_bundle)],
        &[
            ("packages/local-plugin/1.js", local_bundle),
            ("packages/changed-plugin/1.js", local_bundle),
        ],
    );
    let remote_index = MarketplaceIndex {
        schema_version: MARKETPLACE_SCHEMA_VERSION,
        registry_name: "Remote Test".to_owned(),
        plugins: vec![
            entry("remote-plugin", remote_bundle),
            entry("local-plugin", local_bundle),
            entry("changed-plugin", remote_bundle),
        ],
    };
    let (addr, tls) = serve(vec![
        (
            "/repo/catalog/index.json",
            serde_json::to_vec(&remote_index).unwrap(),
        ),
        (
            "/repo/catalog/packages/remote-plugin/1.js",
            remote_bundle.to_vec(),
        ),
        (
            "/repo/catalog/packages/changed-plugin/1.js",
            remote_bundle.to_vec(),
        ),
        ("/repo/broken/index.json", b"<html>".to_vec()),
    ])
    .await;
    let url = |branch: &str| {
        format!(
            "https://localhost:{}/repo/{branch}/index.json",
            addr.port()
        )
    };
    let client = |branch: &str| {
        let mut cfg = MarketplaceConfig::new(&data_dir);
        cfg.registry_url = Some(url(branch));
        cfg.allow_loopback_http = true;
        cfg.tls_config = Some(tls.clone());
        cfg.request_timeout = Duration::from_secs(5);
        MarketplaceClient::new(cfg).unwrap()
    };
    let first_id = |index: MarketplaceIndex| index.plugins[0].id.clone();

    // The registry has never answered, so there is only the catalog that came with Sunrise.
    let offline = client("missing");
    assert_eq!(first_id(offline.load_saved_index().unwrap()), "local-plugin");
    assert_eq!(first_id(offline.load_index().unwrap()), "local-plugin");
    assert_eq!(offline.last_source(), Some(MarketplaceSource::Local));
    let package = offline.install("local-plugin").unwrap();
    assert_eq!(fs::read(package.entry_path).unwrap(), local_bundle);

    let online = client("catalog");
    assert_eq!(first_id(online.load_index().unwrap()), "remote-plugin");
    assert_eq!(online.last_source(), Some(MarketplaceSource::Remote));
    let package = online.install("remote-plugin").unwrap();
    assert_eq!(fs::read(package.entry_path).unwrap(), remote_bundle);
    // The registry does not have this file, but it came with Sunrise.
    let package = online.install("local-plugin").unwrap();
    assert_eq!(fs::read(package.entry_path).unwrap(), local_bundle);
    let package = online.install("changed-plugin").unwrap();
    assert_eq!(fs::read(package.entry_path).unwrap(), remote_bundle);

    for branch in ["missing", "broken"] {
        let later = client(branch);
        assert_eq!(first_id(later.load_index().unwrap()), "remote-plugin");
        assert_eq!(later.last_source(), Some(MarketplaceSource::Saved));
    }
    let starting = client("catalog");
    assert_eq!(first_id(starting.load_saved_index().unwrap()), "remote-plugin");
    assert_eq!(starting.last_source(), Some(MarketplaceSource::Saved));
    assert!(starting.install("remote-plugin").is_ok());

    // A newer Sunrise came with a newer catalog.
    fs::File::options()
        .write(true)
        .open(local_catalog.join("index.json"))
        .and_then(|file| file.set_modified(SystemTime::now() + Duration::from_secs(60)))
        .unwrap();
    let updated = client("catalog");
    assert_eq!(first_id(updated.load_saved_index().unwrap()), "local-plugin");
    assert_eq!(updated.last_source(), Some(MarketplaceSource::Local));

    let mut without_registry = MarketplaceConfig::new(&data_dir);
    without_registry.registry_url = None;
    let local_only = MarketplaceClient::new(without_registry).unwrap();
    assert_eq!(first_id(local_only.load_index().unwrap()), "local-plugin");
}

#[test]
fn the_built_catalog_loads_and_installs() {
    let repo_catalog = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("marketplace-all");
    assert!(
        repo_catalog.join("index.json").is_file(),
        "run `bun run --cwd plugins build` first"
    );

    let tmp = TempDir::new().unwrap();
    let mut cfg = MarketplaceConfig::new(tmp.path().join("data"));
    cfg.local_catalog_dir = Some(repo_catalog);
    let client = MarketplaceClient::new(cfg).unwrap();

    let index = client.load_index().unwrap();
    let count = index.plugins.len();
    assert!(count >= 21);
    assert!(index.plugins.iter().all(|p| p.id != "no-track"));
    assert!(index.plugins.iter().any(|p| p.display_authors().is_empty()));

    for entry in &index.plugins {
        assert!(!entry.readme_markdown.trim().is_empty());
        assert!(entry.source_path.starts_with("plugins/"));
        let pkg = client.install(&entry.id).unwrap();
        assert!(pkg.entry_path.is_file());
        assert!(pkg.manifest_path.is_file());
        assert!(client.verify_installed_integrity(&entry.id).unwrap());
    }
    assert_eq!(client.list_installed().unwrap().len(), count);
    assert!(client.uninstall("clear-urls").unwrap());
    assert_eq!(client.list_installed().unwrap().len(), count - 1);
}

#[test]
fn rejects_reserved_and_duplicate_asset_paths() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let catalog_dir = data_dir.join("marketplace");
    let bundle = b"export default { safe: true };";
    let evil = b"export default { safe: false };";
    let icon = b"<svg></svg>";

    let asset = |path: &str, bytes: &[u8]| MarketplaceAsset {
        path: path.to_owned(),
        sha256: compute_sha256_hex(bytes),
        source: "asset.bin".to_owned(),
    };

    let bad_entries = vec![
        make_entry("collide-plugin", "CollidePlugin", MarketplaceCategory::Utility, bundle, vec![asset("plugin.js", evil)], "ok.js"),
        make_entry("collide-upper", "CollideUpper", MarketplaceCategory::Utility, bundle, vec![asset("PLUGIN.JS", evil)], "ok.js"),
        make_entry("collide-manifest", "CollideManifest", MarketplaceCategory::Utility, bundle, vec![asset("manifest.json", evil)], "ok.js"),
        make_entry("collide-manifest-mixed", "CollideManifestMixed", MarketplaceCategory::Utility, bundle, vec![asset("Manifest.JSON", evil)], "ok.js"),
        make_entry("collide-nested", "CollideNested", MarketplaceCategory::Utility, bundle, vec![asset("plugin.js/nested.txt", evil)], "ok.js"),
        make_entry(
            "dup-case",
            "DupCase",
            MarketplaceCategory::Utility,
            bundle,
            vec![asset("assets/Icon.svg", icon), asset("assets/icon.svg", icon)],
            "ok.js",
        ),
        make_entry(
            "dup-slash",
            "DupSlash",
            MarketplaceCategory::Utility,
            bundle,
            vec![asset("assets\\icon.svg", icon), asset("assets/ICON.SVG", icon)],
            "ok.js",
        ),
    ];
    let good_entry = make_entry(
        "good-plugin",
        "GoodPlugin",
        MarketplaceCategory::Utility,
        bundle,
        vec![asset("assets/icon.svg", icon)],
        "ok.js",
    );

    let mut all = bad_entries.clone();
    all.push(good_entry);
    write_local_catalog(
        &catalog_dir,
        all,
        &[("ok.js", bundle), ("asset.bin", icon)],
    );

    let client = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    for bad in &bad_entries {
        assert!(
            matches!(client.verify_entry(bad), Err(DataError::InvalidArgument(_))),
            "expected invalid asset path for {}",
            bad.id
        );
    }

    let index = client.load_local_index().unwrap();
    let ids: Vec<_> = index.plugins.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["good-plugin"]);
}

#[test]
fn rejects_unpinned_and_insecure_catalog_resource_urls() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let bundle = b"export default {};";
    let icon = b"<svg></svg>";

    let mut cfg = MarketplaceConfig::new(&data_dir);
    cfg.registry_url = Some("https://registry.example.test/catalog/index.json".to_owned());
    cfg.allowed_hosts = vec!["cdn.example.test".to_owned()];
    let client = MarketplaceClient::new(cfg).unwrap();

    let same_origin = make_entry(
        "same-origin",
        "SameOrigin",
        MarketplaceCategory::Utility,
        bundle,
        vec![MarketplaceAsset {
            path: "assets/icon.svg".to_owned(),
            sha256: compute_sha256_hex(icon),
            source: "https://registry.example.test/catalog/icon.svg".to_owned(),
        }],
        "https://registry.example.test/catalog/plugin.js",
    );
    assert!(client.verify_entry(&same_origin).is_ok());

    let allowlisted = make_entry(
        "allowlisted",
        "Allowlisted",
        MarketplaceCategory::Utility,
        bundle,
        vec![MarketplaceAsset {
            path: "assets/icon.svg".to_owned(),
            sha256: compute_sha256_hex(icon),
            source: "https://cdn.example.test/icon.svg".to_owned(),
        }],
        "https://cdn.example.test/plugin.js",
    );
    assert!(client.verify_entry(&allowlisted).is_ok());

    for bad_bundle_url in [
        "http://registry.example.test/catalog/plugin.js",
        "https://evil.example.test/plugin.js",
        "https://registry.example.test:8443/catalog/plugin.js",
        "ftp://registry.example.test/catalog/plugin.js",
    ] {
        let entry = make_entry(
            "bad-bundle",
            "BadBundle",
            MarketplaceCategory::Utility,
            bundle,
            vec![],
            bad_bundle_url,
        );
        assert!(
            matches!(client.verify_entry(&entry), Err(DataError::DisallowedHost(_))),
            "expected DisallowedHost for bundle url {bad_bundle_url}"
        );
    }

    let file_entry = make_entry(
        "file-bundle",
        "FileBundle",
        MarketplaceCategory::Utility,
        bundle,
        vec![],
        "file:///etc/passwd",
    );
    assert!(client.verify_entry(&file_entry).is_err());

    for bad_asset_url in [
        "https://evil.example.test/icon.svg",
        "http://cdn.example.test/icon.svg",
        "https://registry.example.test:8443/icon.svg",
    ] {
        let entry = make_entry(
            "bad-asset-url",
            "BadAssetUrl",
            MarketplaceCategory::Utility,
            bundle,
            vec![MarketplaceAsset {
                path: "assets/icon.svg".to_owned(),
                sha256: compute_sha256_hex(icon),
                source: bad_asset_url.to_owned(),
            }],
            "plugins/ok.js",
        );
        assert!(
            matches!(client.verify_entry(&entry), Err(DataError::DisallowedHost(_))),
            "expected DisallowedHost for asset source {bad_asset_url}"
        );
    }

    // Without a configured registry or allowed hosts, any URL-like resource is rejected.
    let local_client = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    assert!(matches!(
        local_client.verify_entry(&same_origin),
        Err(DataError::DisallowedHost(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn https_redirects_reject_cross_origin_protocol_relative_and_downgrades() {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
    let cert_der = CertificateDer::from(cert.der().to_vec());
    let key_der = rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der());
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let server_cfg = Arc::new(
        rustls::ServerConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert_der.clone()], key_der.into())
            .unwrap(),
    );
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert_der).unwrap();
    let client_tls = Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth(),
    );

    let listener_b = TcpListener::bind("localhost:0").await.unwrap();
    let port_b = listener_b.local_addr().unwrap().port();
    let acceptor_b = TlsAcceptor::from(Arc::clone(&server_cfg));
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener_b.accept().await {
            let Ok(tls_stream) = acceptor_b.accept(stream).await else {
                continue;
            };
            let service = service_fn(|_req: Request<Incoming>| {
                let answer = Response::builder()
                    .status(StatusCode::OK)
                    .body(Full::new(Bytes::from_static(b"other")))
                    .unwrap();
                std::future::ready(Ok::<_, hyper::Error>(answer))
            });
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(tls_stream), service)
                .await;
        }
    });

    let listener_a = TcpListener::bind("localhost:0").await.unwrap();
    let port_a = listener_a.local_addr().unwrap().port();
    let acceptor_a = TlsAcceptor::from(server_cfg);
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener_a.accept().await {
            let Ok(tls_stream) = acceptor_a.accept(stream).await else {
                continue;
            };
            let service = service_fn(move |req: Request<Incoming>| {
                let answer = match req.uri().path() {
                    "/ok" => Response::builder()
                        .status(StatusCode::OK)
                        .body(Full::new(Bytes::from_static(b"ok")))
                        .unwrap(),
                    "/same-origin" => Response::builder()
                        .status(StatusCode::FOUND)
                        .header(http::header::LOCATION, "/ok")
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                    "/proto-rel" => Response::builder()
                        .status(StatusCode::FOUND)
                        .header(http::header::LOCATION, "//evil.example/ok")
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                    "/downgrade" => Response::builder()
                        .status(StatusCode::FOUND)
                        .header(
                            http::header::LOCATION,
                            format!("http://localhost:{port_a}/ok"),
                        )
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                    "/cross-origin" => Response::builder()
                        .status(StatusCode::FOUND)
                        .header(
                            http::header::LOCATION,
                            format!("https://localhost:{port_b}/ok"),
                        )
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                    _ => Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Full::new(Bytes::new()))
                        .unwrap(),
                };
                std::future::ready(Ok::<_, hyper::Error>(answer))
            });
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(tls_stream), service)
                .await;
        }
    });

    // Without allow_loopback_http, even HTTPS to localhost is blocked post-DNS.
    let mut strict_opts = DownloadOptions::new(1024, Duration::from_secs(5));
    strict_opts.tls_config = Some(Arc::clone(&client_tls));
    assert!(matches!(
        download_with_options(&format!("https://localhost:{port_a}/ok"), &strict_opts),
        Err(DataError::DisallowedHost(_))
    ));

    let mut opts = DownloadOptions::new(1024, Duration::from_secs(5));
    opts.allow_loopback_http = true;
    opts.tls_config = Some(Arc::clone(&client_tls));

    assert_eq!(
        download_with_options(&format!("https://localhost:{port_a}/same-origin"), &opts).unwrap(),
        b"ok"
    );
    assert!(matches!(
        download_with_options(&format!("https://localhost:{port_a}/proto-rel"), &opts),
        Err(DataError::DisallowedHost(_))
    ));
    assert!(matches!(
        download_with_options(&format!("https://localhost:{port_a}/downgrade"), &opts),
        Err(DataError::DisallowedHost(_))
    ));
    assert!(matches!(
        download_with_options(&format!("https://localhost:{port_a}/cross-origin"), &opts),
        Err(DataError::DisallowedHost(_))
    ));

    // Explicitly allowlisting the redirect host permits HTTPS redirect.
    opts.allowed_redirect_hosts = vec!["localhost".to_owned()];
    assert_eq!(
        download_with_options(&format!("https://localhost:{port_a}/cross-origin"), &opts).unwrap(),
        b"other"
    );
}

#[test]
fn verify_installed_integrity_checks_assets_and_record_paths() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let catalog_dir = data_dir.join("marketplace");
    let bundle = b"export default { id: 'integrity-demo' };";
    let icon = b"<svg>clean</svg>";

    let with_asset = make_entry(
        "integrity-demo",
        "IntegrityDemo",
        MarketplaceCategory::Utility,
        bundle,
        vec![MarketplaceAsset {
            path: "assets/icon.svg".to_owned(),
            sha256: compute_sha256_hex(icon),
            source: "plugins/integrity-demo/icon.svg".to_owned(),
        }],
        "plugins/integrity-demo.js",
    );
    let no_asset = make_entry(
        "no-asset-demo",
        "NoAssetDemo",
        MarketplaceCategory::Utility,
        bundle,
        vec![],
        "plugins/no-asset.js",
    );
    write_local_catalog(
        &catalog_dir,
        vec![with_asset, no_asset],
        &[
            ("plugins/integrity-demo.js", bundle),
            ("plugins/integrity-demo/icon.svg", icon),
            ("plugins/no-asset.js", bundle),
        ],
    );

    let client = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    client.load_local_index().unwrap();
    let pkg = client.install("integrity-demo").unwrap();
    let _ = client.install("no-asset-demo").unwrap();
    assert!(client.verify_installed_integrity("integrity-demo").unwrap());
    assert_eq!(
        pkg.record.asset_sha256.get("assets/icon.svg").map(String::as_str),
        Some(compute_sha256_hex(icon).as_str())
    );

    // Tampering with an installed asset fails integrity verification.
    fs::write(&pkg.asset_paths[0], b"<svg>tampered</svg>").unwrap();
    assert!(!client.verify_installed_integrity("integrity-demo").unwrap());

    // Restoring the asset restores integrity.
    fs::write(&pkg.asset_paths[0], icon).unwrap();
    assert!(client.verify_installed_integrity("integrity-demo").unwrap());

    // Tampering with record.entry to traverse outside fails integrity verification.
    let state_path = client.installed_state_path();
    let original_state = fs::read(&state_path).unwrap();
    let mut state_json: serde_json::Value = serde_json::from_slice(&original_state).unwrap();
    state_json["plugins"]["integrity-demo"]["entry"] = "../../outside.js".into();
    fs::write(&state_path, serde_json::to_vec_pretty(&state_json).unwrap()).unwrap();
    let fresh = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    assert!(!fresh.verify_installed_integrity("integrity-demo").unwrap());

    // Tampering with record.id fails integrity verification.
    let mut state_json: serde_json::Value = serde_json::from_slice(&original_state).unwrap();
    state_json["plugins"]["integrity-demo"]["id"] = "../escape".into();
    fs::write(&state_path, serde_json::to_vec_pretty(&state_json).unwrap()).unwrap();
    let fresh = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    assert!(!fresh.verify_installed_integrity("integrity-demo").unwrap());

    // Legacy installed.json records without asset_sha256 deserialize cleanly.
    let mut legacy_json: serde_json::Value = serde_json::from_slice(&original_state).unwrap();
    legacy_json["plugins"]["integrity-demo"]
        .as_object_mut()
        .unwrap()
        .remove("asset_sha256");
    legacy_json["plugins"]["no-asset-demo"]
        .as_object_mut()
        .unwrap()
        .remove("asset_sha256");
    fs::write(&state_path, serde_json::to_vec_pretty(&legacy_json).unwrap()).unwrap();
    let fresh = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    let loaded = fresh.load_installed_registry().unwrap();
    assert!(loaded.plugins["integrity-demo"].asset_sha256.is_empty());
    // Missing asset hash fails closed for plugins with assets, while asset-less plugins still verify.
    assert!(!fresh.verify_installed_integrity("integrity-demo").unwrap());
    assert!(fresh.verify_installed_integrity("no-asset-demo").unwrap());
}

#[test]
fn installed_registry_is_cached_and_kept_consistent_on_mutations_and_failures() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    let catalog_dir = data_dir.join("marketplace");
    let bundle_a = b"export default { id: 'cache-a' };";
    let bundle_b = b"export default { id: 'cache-b' };";

    write_local_catalog(
        &catalog_dir,
        vec![
            make_entry(
                "cache-a",
                "CacheA",
                MarketplaceCategory::Utility,
                bundle_a,
                vec![],
                "plugins/cache-a.js",
            ),
            make_entry(
                "cache-b",
                "CacheB",
                MarketplaceCategory::Chat,
                bundle_b,
                vec![],
                "plugins/cache-b.js",
            ),
        ],
        &[
            ("plugins/cache-a.js", bundle_a),
            ("plugins/cache-b.js", bundle_b),
        ],
    );

    let client = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    let loaded_index = client.load_index().unwrap();
    let arc_a = client.cached_index_arc().expect("cached arc index");
    let arc_b = client.cached_index_arc().expect("second cached arc index");
    assert!(Arc::ptr_eq(&arc_a, &arc_b), "cached_index_arc must share one Arc allocation");
    assert_eq!(*arc_a, loaded_index);
    assert_eq!(client.cached_index().as_ref(), Some(&loaded_index));

    // Install cache-a and verify cache reflects it even if installed.json on disk is corrupted.
    client.install("cache-a").unwrap();
    assert_eq!(client.list_installed().unwrap().len(), 1);
    fs::write(client.installed_state_path(), b"{corrupted json").unwrap();
    let cached_after_corrupt = client.list_installed().unwrap();
    assert_eq!(cached_after_corrupt.len(), 1);
    assert_eq!(cached_after_corrupt[0].id, "cache-a");

    // Cold-load from disk on a fresh client, then corrupt disk to verify lazy caching on first read.
    client.install("cache-b").unwrap();
    assert_eq!(client.list_installed().unwrap().len(), 2);
    let fresh = MarketplaceClient::from_data_dir(&data_dir).unwrap();
    assert_eq!(fresh.list_installed().unwrap().len(), 2);
    fs::write(fresh.installed_state_path(), b"{corrupted json").unwrap();
    let still_cached = fresh.list_installed().unwrap();
    assert_eq!(still_cached.len(), 2);

    // Uninstall updates the cache after writing to disk.
    assert!(client.uninstall("cache-a").unwrap());
    let after_uninstall = client.list_installed().unwrap();
    assert_eq!(after_uninstall.len(), 1);
    assert_eq!(after_uninstall[0].id, "cache-b");
    fs::write(client.installed_state_path(), b"{corrupted json").unwrap();
    assert_eq!(client.list_installed().unwrap().len(), 1);

    // If save_installed_registry fails, the in-memory cache must stay unchanged.
    let state_path = client.installed_state_path();
    fs::remove_file(&state_path).unwrap();
    fs::create_dir(&state_path).unwrap();
    assert!(client.uninstall("cache-b").is_err());
    let after_failed_save = client.list_installed().unwrap();
    assert_eq!(after_failed_save.len(), 1);
    assert_eq!(after_failed_save[0].id, "cache-b");
}
