use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use rcgen::GeneralSubtree;
use rustls::client::danger::ServerCertVerifier;
use rustls::pki_types::{CertificateDer, ServerName};
use serde_json::{Value, json};
use sunrise_abi::{
    GatewayEvent, GatewayInterceptOutcome, HttpMethod, HydrationLevel, RestDispatcher,
    RestRequest, RestResponse, ShadowStoreReader, StorageProvider, SyntheticGatewayInjector,
    SyntheticReplayRequest,
};
use sunrise_data::{
    DEFAULT_MAX_CONFIG_BYTES, DEFAULT_MAX_SECRET_VALUE_BYTES, DataError, EphemeralCa,
    EventPredicate, GatewayCompression, GatewayPipeline, GatewayStreamRelay, JsonConfigStore,
    LoopbackProxy, LoopbackProxyConfig, MAX_SECRET_KEY_BYTES, MAX_SEGMENT_BYTES,
    PlatformSecretVault, RateLimitTracker, RedbKvStore, RestAllowlist, RestHookOutcome,
    RestPipeline, RestResponseHookOutcome, RestTransport, ShadowStore, SunriseStorageBundle,
    TelemetryBlocker, TokenBlindRestClient, UpstreamOverride, VaultBackend, ZLIB_FLUSH_SUFFIX,
    ZlibStreamCompressor, ZlibStreamDecompressor, ZstdStreamCompressor, ZstdStreamDecompressor,
    is_allowed_proxy_host, is_scrubbed_header, is_valid_dns_hostname, route_bucket_key,
    sha256_bytes, validate_plugin_id, validate_segment,
};
use tempfile::TempDir;
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use tokio_tungstenite::WebSocketStream;

#[test]
fn shadow_store_full_lifecycle_and_lru() {
    let store = ShadowStore::new();
    assert_eq!(store.hydration_level(), HydrationLevel::Partial);
    assert_eq!(store.hydration_status(), "partial");
    assert_eq!(store.current_user_id(), None);

    store
        .ingest_event(
            "READY",
            &json!({
                "user": { "id": "100", "username": "alice", "discriminator": "0", "bot": false },
                "guilds": [
                    { "id": "200", "unavailable": true },
                    {
                        "id": "201",
                        "name": "Instant Guild",
                        "owner_id": "100",
                        "member_count": 2,
                        "roles": [{ "id": "301", "name": "Admin", "color": 16711680, "position": 1, "permissions": "8", "hoist": true }],
                        "channels": [{ "id": "401", "type": 0, "name": "general" }]
                    }
                ],
                "relationships": [{ "id": "500", "type": 1, "user": { "id": "500", "username": "bob" } }],
                "read_state": [{ "id": "401", "last_message_id": "900", "mention_count": 3 }]
            })
            .to_string(),
        )
        .unwrap();

    assert_eq!(store.current_user_id(), Some(100));
    assert_eq!(store.hydration_status(), "partial");
    assert_eq!(store.pending_unavailable_guilds(), 1);
    assert_eq!(store.get_relationships().len(), 1);
    assert_eq!(store.get_read_state(401).unwrap().mention_count, 3);

    store
        .ingest_event(
            "READY_SUPPLEMENTAL",
            &json!({
                "guilds": [{
                    "id": "200",
                    "voice_states": [{ "user_id": "500", "channel_id": "402", "session_id": "s1", "self_mute": true }]
                }],
                "merged_members": [[{ "user_id": "500", "nick": "Bobby", "roles": ["300"] }]],
                "merged_presences": {
                    "friends": [{ "user": { "id": "500" }, "status": "online", "client_status": { "desktop": "online" }, "activities": [{ "name": "Rust", "type": 0 }] }],
                    "guilds": []
                }
            })
            .to_string(),
        )
        .unwrap();

    assert_eq!(store.hydration_status(), "partial");
    assert_eq!(store.get_voice_state(500).unwrap().channel_id, Some(402));
    assert_eq!(store.get_member(200, 500).unwrap().nick.as_deref(), Some("Bobby"));
    assert_eq!(store.get_presence(500).unwrap().desktop_status.as_deref(), Some("online"));

    store
        .ingest_event(
            "GUILD_CREATE",
            &json!({
                "id": "200",
                "name": "Main Guild",
                "owner_id": "100",
                "member_count": 5000,
                "roles": [{ "id": "300", "name": "Member", "color": 255, "position": 0, "permissions": "0", "hoist": false }],
                "channels": [{ "id": "400", "type": 0, "name": "chat" }],
                "members": [{ "user": { "id": "100", "username": "alice" }, "roles": ["300"] }]
            })
            .to_string(),
        )
        .unwrap();

    assert_eq!(store.hydration_level(), HydrationLevel::Full);
    assert_eq!(store.hydration_status(), "full");
    assert_eq!(store.pending_unavailable_guilds(), 0);
    assert_eq!(store.get_guild(200).unwrap().member_count, 5000);
    assert_eq!(store.get_channel(400).unwrap().name.as_deref(), Some("chat"));

    store
        .ingest_event(
            "GUILD_UPDATE",
            &json!({ "id": "200", "name": "Main Guild Renamed" }).to_string(),
        )
        .unwrap();
    assert_eq!(store.get_guild(200).unwrap().name, "Main Guild Renamed");

    store
        .ingest_event(
            "CHANNEL_CREATE",
            &json!({ "id": "405", "guild_id": "200", "type": 0, "name": "dev" }).to_string(),
        )
        .unwrap();
    store
        .ingest_event(
            "CHANNEL_UPDATE",
            &json!({ "id": "405", "guild_id": "200", "type": 0, "name": "engineering" }).to_string(),
        )
        .unwrap();
    assert_eq!(store.get_channel(405).unwrap().name.as_deref(), Some("engineering"));

    store
        .ingest_event(
            "GUILD_MEMBER_ADD",
            &json!({ "guild_id": "200", "user": { "id": "600", "username": "carol" }, "nick": "C" }).to_string(),
        )
        .unwrap();
    store
        .ingest_event(
            "GUILD_MEMBER_UPDATE",
            &json!({ "guild_id": "200", "user": { "id": "600", "username": "carol" }, "nick": "Carol!" }).to_string(),
        )
        .unwrap();
    assert_eq!(store.get_member(200, 600).unwrap().nick.as_deref(), Some("Carol!"));
    store
        .ingest_event(
            "GUILD_MEMBER_REMOVE",
            &json!({ "guild_id": "200", "user": { "id": "600" } }).to_string(),
        )
        .unwrap();
    assert!(store.get_member(200, 600).is_none());

    store
        .ingest_event(
            "TYPING_START",
            &json!({ "channel_id": "400", "user_id": "500", "timestamp": 1700000000u64 }).to_string(),
        )
        .unwrap();
    assert_eq!(store.get_typing(400).len(), 1);

    store
        .ingest_event(
            "MESSAGE_CREATE",
            &json!({
                "id": "1001",
                "channel_id": "400",
                "guild_id": "200",
                "author": { "id": "500", "username": "bob" },
                "content": "hello world",
                "timestamp": "2026-01-01T00:00:00Z"
            })
            .to_string(),
        )
        .unwrap();
    assert_eq!(store.get_typing(400).len(), 0);
    assert_eq!(store.get_message(1001).unwrap().content, "hello world");

    store
        .ingest_event(
            "MESSAGE_UPDATE",
            &json!({
                "id": "1001",
                "channel_id": "400",
                "embeds": [{ "title": "ignored contentless update" }]
            })
            .to_string(),
        )
        .unwrap();
    assert!(store.get_message_edits(1001).is_empty());

    store
        .ingest_event(
            "MESSAGE_UPDATE",
            &json!({
                "id": "1001",
                "channel_id": "400",
                "content": "hello edited",
                "edited_timestamp": "2026-01-01T00:01:00Z"
            })
            .to_string(),
        )
        .unwrap();
    let edits = store.get_message_edits(1001);
    assert_eq!(edits.len(), 1);
    assert_eq!(edits[0].previous_content, "hello world");
    assert_eq!(edits[0].new_content, "hello edited");
    assert_eq!(store.get_message(1001).unwrap().content, "hello edited");

    store
        .ingest_event(
            "MESSAGE_DELETE",
            &json!({ "id": "1001", "channel_id": "400" }).to_string(),
        )
        .unwrap();
    assert!(store.is_message_deleted(1001));
    assert!(store.get_message(1001).unwrap().deleted);
    assert_eq!(store.get_message(1001).unwrap().content, "hello edited");

    store
        .ingest_event(
            "MESSAGE_DELETE_BULK",
            &json!({ "ids": ["1002", "1003"], "channel_id": "400" }).to_string(),
        )
        .unwrap();
    assert!(store.is_message_deleted(1002));
    assert!(store.is_message_deleted(1003));

    store
        .ingest_event(
            "VOICE_STATE_UPDATE",
            &json!({ "guild_id": "200", "channel_id": "402", "user_id": "500", "session_id": "s1", "self_stream": true }).to_string(),
        )
        .unwrap();
    assert!(store.get_voice_state(500).unwrap().self_stream);
    store
        .ingest_event(
            "VOICE_STATE_UPDATE",
            &json!({ "guild_id": "200", "channel_id": null, "user_id": "500", "session_id": "s1" }).to_string(),
        )
        .unwrap();
    assert!(store.get_voice_state(500).is_none());

    store
        .ingest_event(
            "MESSAGE_ACK",
            &json!({ "channel_id": "400", "message_id": "1001", "mention_count": 0 }).to_string(),
        )
        .unwrap();
    assert_eq!(store.get_read_state(400).unwrap().last_message_id, Some(1001));

    store
        .ingest_event("RELATIONSHIP_REMOVE", &json!({ "id": "500" }).to_string())
        .unwrap();
    assert!(store.get_relationships().is_empty());

    store
        .ingest_event("CHANNEL_DELETE", &json!({ "id": "405" }).to_string())
        .unwrap();
    assert!(store.get_channel(405).is_none());

    store
        .ingest_event("GUILD_DELETE", &json!({ "id": "201" }).to_string())
        .unwrap();
    assert!(store.get_guild(201).is_none());

    store
        .ingest_event(
            "GUILD_DELETE",
            &json!({ "id": "200", "unavailable": true }).to_string(),
        )
        .unwrap();
    assert_eq!(store.hydration_status(), "partial");

    for seq in 1..=4_005u64 {
        let msg_id = 10_000 + seq;
        store
            .ingest_event(
                "MESSAGE_CREATE",
                &json!({
                    "id": msg_id.to_string(),
                    "channel_id": "400",
                    "author": { "id": "500", "username": "bob" },
                    "content": format!("msg {seq}"),
                    "timestamp": "2026-01-01T00:00:00Z"
                })
                .to_string(),
            )
            .unwrap();
    }
    assert_eq!(store.stats().messages, 4_000);
    assert!(store.get_message(10_001).is_none());
    assert!(store.get_message(10_005).is_none());
    assert!(store.get_message(10_006).is_some());
    assert!(store.get_message(14_005).is_some());

    store
        .ingest_event(
            "MESSAGE_CREATE",
            &json!({
                "id": "10006",
                "channel_id": "400",
                "author": { "id": "500", "username": "bob" },
                "content": "refreshed 6",
                "timestamp": "2026-01-01T00:00:00Z"
            })
            .to_string(),
        )
        .unwrap();
    store
        .ingest_event(
            "MESSAGE_CREATE",
            &json!({
                "id": "14006",
                "channel_id": "400",
                "author": { "id": "500", "username": "bob" },
                "content": "msg 4006",
                "timestamp": "2026-01-01T00:00:00Z"
            })
            .to_string(),
        )
        .unwrap();
    assert_eq!(store.stats().messages, 4_000);
    assert!(store.get_message(10_006).is_some());
    assert!(store.get_message(10_007).is_none());
}

#[test]
fn gateway_pipeline_filters_chains_and_enforces_dispatch_thread() {
    let pipeline = Arc::new(GatewayPipeline::default());
    let hf_hits = Arc::new(AtomicU64::new(0));
    let hf_hits_clone = Arc::clone(&hf_hits);
    pipeline.register_inbound_fn("default-plugin", 10, EventPredicate::default(), move |_ev| {
        hf_hits_clone.fetch_add(1, Ordering::Relaxed);
        GatewayInterceptOutcome::Pass
    });

    let presence = GatewayEvent {
        name: "PRESENCE_UPDATE".to_string(),
        domain_id: 1,
        payload_json: r#"{"user":{"id":"1"},"status":"dnd"}"#.to_string(),
        seq: Some(1),
        synthetic: false,
    };
    let typing = GatewayEvent {
        name: "TYPING_START".to_string(),
        domain_id: 1,
        payload_json: r#"{"channel_id":"99","user_id":"1"}"#.to_string(),
        seq: Some(2),
        synthetic: false,
    };
    let _ = pipeline.process_inbound(&presence);
    let _ = pipeline.process_inbound(&typing);
    assert_eq!(hf_hits.load(Ordering::Relaxed), 0);
    assert!(pipeline.metrics().filtered_skipped >= 2);

    let typed_hits = Arc::new(AtomicU64::new(0));
    let typed_hits_clone = Arc::clone(&typed_hits);
    pipeline.register_inbound_fn(
        "typing-plugin",
        5,
        EventPredicate::for_events(["TYPING_START"]).with_channels([99]),
        move |_ev| {
            typed_hits_clone.fetch_add(1, Ordering::Relaxed);
            GatewayInterceptOutcome::Pass
        },
    );
    let _ = pipeline.process_inbound(&typing);
    let _ = pipeline.process_inbound(&GatewayEvent {
        payload_json: r#"{"channel_id":"100","user_id":"1"}"#.to_string(),
        ..typing.clone()
    });
    assert_eq!(typed_hits.load(Ordering::Relaxed), 1);

    let third_called = Arc::new(AtomicBool::new(false));
    let third_called_clone = Arc::clone(&third_called);
    pipeline.register_inbound_fn(
        "mutator",
        1,
        EventPredicate::for_events(["MESSAGE_CREATE"]).with_guilds([42]),
        |_ev| GatewayInterceptOutcome::MutateJson(r#"{"guild_id":"42","content":"patched"}"#.to_string()),
    );
    pipeline.register_inbound_fn(
        "dropper",
        2,
        EventPredicate::for_events(["MESSAGE_CREATE"]),
        |ev| {
            assert!(ev.payload_json.contains("patched"));
            GatewayInterceptOutcome::Drop
        },
    );
    pipeline.register_inbound_fn(
        "after-drop",
        3,
        EventPredicate::for_events(["MESSAGE_CREATE"]),
        move |_ev| {
            third_called_clone.store(true, Ordering::Relaxed);
            GatewayInterceptOutcome::Pass
        },
    );
    let (outcome, eff) = pipeline.process_inbound(&GatewayEvent {
        name: "MESSAGE_CREATE".to_string(),
        domain_id: 0,
        payload_json: r#"{"guild_id":"42","content":"orig"}"#.to_string(),
        seq: Some(3),
        synthetic: false,
    });
    assert_eq!(outcome, GatewayInterceptOutcome::Drop);
    assert!(eff.is_none());
    assert!(!third_called.load(Ordering::Relaxed));

    pipeline.bind_dispatch_thread().unwrap();
    pipeline
        .enqueue_synthetic_dispatch(SyntheticReplayRequest {
            event_name: "MESSAGE_UPDATE".to_string(),
            payload_json: r#"{"id":"1","content":"restored"}"#.to_string(),
            source_plugin: "message-logger".to_string(),
        })
        .unwrap();
    let other_pipe = Arc::clone(&pipeline);
    let wrong_thread_res = std::thread::spawn(move || other_pipe.drain_synthetic_pairs())
        .join()
        .unwrap();
    assert!(matches!(wrong_thread_res, Err(DataError::WrongThread)));

    let drained = pipeline.drain_synthetic_pairs().unwrap();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].0, "MESSAGE_UPDATE");
}

#[test]
fn zlib_and_zstd_stream_roundtrip_and_sequence_preservation() {
    let frames = vec![
        r#"{"op":0,"t":"MESSAGE_CREATE","s":1,"d":{"id":"1","content":"alpha alpha alpha alpha"}}"#,
        r#"{"op":0,"t":"MESSAGE_DELETE","s":2,"d":{"id":"1","channel_id":"10"}}"#,
        r#"{"op":0,"t":"MESSAGE_CREATE","s":3,"d":{"id":"2","content":"beta beta beta beta"}}"#,
        r#"{"op":0,"t":"MESSAGE_DELETE","s":4,"d":{"id":"2","channel_id":"10"}}"#,
    ];

    let mut raw_enc = ZlibStreamCompressor::default();
    let mut raw_dec = ZlibStreamDecompressor::new();
    for frame in &frames {
        let compressed = raw_enc.compress_frame(frame.as_bytes()).unwrap();
        assert!(compressed.ends_with(&ZLIB_FLUSH_SUFFIX));
        let mid = compressed.len() / 2;
        assert!(raw_dec.push_chunk(&compressed[..mid]).unwrap().is_none());
        let plain = raw_dec.push_chunk(&compressed[mid..]).unwrap().unwrap();
        assert_eq!(std::str::from_utf8(&plain).unwrap(), *frame);
    }

    let mut z_enc = ZstdStreamCompressor::new(3).unwrap();
    let mut z_dec = ZstdStreamDecompressor::new().unwrap();
    for frame in &frames {
        let compressed = z_enc.compress_frame(frame.as_bytes()).unwrap();
        let plain = z_dec.decompress_chunk(&compressed).unwrap();
        assert_eq!(std::str::from_utf8(&plain).unwrap(), *frame);
    }

    for compression in [GatewayCompression::ZlibStream, GatewayCompression::ZstdStream] {
        let pipeline = GatewayPipeline::default();
        pipeline.register_inbound_fn(
            "drop-deletes",
            1,
            EventPredicate::for_events(["MESSAGE_DELETE"]),
            |_ev| GatewayInterceptOutcome::Drop,
        );
        pipeline.register_inbound_fn(
            "mutate-create",
            2,
            EventPredicate::for_events(["MESSAGE_CREATE"]),
            |ev| {
                if ev.seq == Some(3) {
                    GatewayInterceptOutcome::MutateJson(
                        r#"{"op":0,"t":"MESSAGE_CREATE","s":999,"d":{"id":"2","content":"mutated"}}"#
                            .to_string(),
                    )
                } else {
                    GatewayInterceptOutcome::Pass
                }
            },
        );

        let mut relay = GatewayStreamRelay::new(compression).unwrap();
        let mut upstream_zlib = ZlibStreamCompressor::default();
        let mut upstream_zstd = ZstdStreamCompressor::new(3).unwrap();
        let mut client_zlib = ZlibStreamDecompressor::new();
        let mut client_zstd = ZstdStreamDecompressor::new().unwrap();

        let mut received: Vec<Value> = Vec::new();
        for frame in &frames {
            let chunk = match compression {
                GatewayCompression::ZlibStream => upstream_zlib.compress_frame(frame.as_bytes()).unwrap(),
                GatewayCompression::ZstdStream => upstream_zstd.compress_frame(frame.as_bytes()).unwrap(),
                GatewayCompression::None => frame.as_bytes().to_vec(),
            };
            let res = relay.process_inbound_chunk(&chunk, &pipeline).unwrap();
            if let Some(wire) = res.wire_bytes {
                let decoded = match compression {
                    GatewayCompression::ZlibStream => client_zlib.push_chunk(&wire).unwrap().unwrap(),
                    GatewayCompression::ZstdStream => client_zstd.decompress_chunk(&wire).unwrap(),
                    GatewayCompression::None => wire,
                };
                let parsed: Value = serde_json::from_slice(&decoded).unwrap();
                received.push(parsed);
            }
        }

        let synthetic = relay
            .encode_synthetic_frame("MESSAGE_UPDATE", r#"{"id":"1","content":"synthetic"}"#)
            .unwrap();
        let synth_bytes = match compression {
            GatewayCompression::ZlibStream => client_zlib.push_chunk(&synthetic).unwrap().unwrap(),
            GatewayCompression::ZstdStream => client_zstd.decompress_chunk(&synthetic).unwrap(),
            GatewayCompression::None => synthetic,
        };
        let synth_json: Value = serde_json::from_slice(&synth_bytes).unwrap();
        assert!(synth_json["s"].is_null());
        assert_eq!(synth_json["d"]["content"], "synthetic");

        assert_eq!(received.len(), 2);
        assert_eq!(received[0]["s"], 1);
        assert_eq!(received[1]["s"], 3);
        assert_eq!(received[1]["d"]["content"], "mutated");

        assert_eq!(relay.seq_tracker().last_upstream_seq(), Some(4));
        assert_eq!(relay.seq_tracker().last_forwarded_seq(), Some(3));
        assert_eq!(relay.seq_tracker().dropped_count(), 2);
        assert_eq!(relay.seq_tracker().mutated_count(), 1);
        assert_eq!(relay.seq_tracker().injected_count(), 1);

        let resume_out = relay
            .process_outbound_json(r#"{"op":6,"d":{"token":"x","session_id":"s","seq":3}}"#, &pipeline)
            .unwrap()
            .unwrap();
        let resume_val: Value = serde_json::from_str(&resume_out).unwrap();
        assert_eq!(resume_val["d"]["seq"], 4);
    }
}

#[test]
fn ephemeral_ca_name_constraints_and_thumbprint() {
    let ca = EphemeralCa::generate().unwrap();
    let expected_digest = sha256_bytes(ca.ca_cert_der());
    assert_eq!(ca.ca_thumbprint_sha256(), expected_digest);
    assert_eq!(ca.ca_thumbprint_hex(), hex::encode(expected_digest));
    assert!(ca.matches_cert_der(ca.ca_cert_der()));
    assert!(!ca.matches_thumbprint(&[0u8; 32]));

    let nc = ca.name_constraints().unwrap();
    assert!(nc.excluded_subtrees.is_empty());
    let dns_entries: Vec<&str> = nc
        .permitted_subtrees
        .iter()
        .filter_map(|sub| match sub {
            GeneralSubtree::DnsName(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        dns_entries,
        vec![
            "discord.com",
            "discordapp.com",
            "discord.gg",
            "cdn.discordapp.com",
            "gateway.discord.gg"
        ]
    );

    let max_label_host = format!("{}.discord.com", "a".repeat(63));
    let overlong_label_host = format!("{}.discord.com", "a".repeat(64));
    let overlong_total_host = format!(
        "{}.{}.{}.{}.discord.com",
        "a".repeat(60),
        "b".repeat(60),
        "c".repeat(60),
        "d".repeat(65)
    );
    assert!(overlong_total_host.len() > 253);

    for valid in [
        "discord.com",
        "discord.com.",
        "DISCORD.COM",
        "canary.discord.com",
        "a-1.discord.com",
        "gateway.discord.gg",
        "cdn.discordapp.com",
        max_label_host.as_str(),
    ] {
        assert!(is_allowed_proxy_host(valid), "expected valid host: {valid}");
    }
    assert!(is_valid_dns_hostname("discord.com"));
    assert!(is_valid_dns_hostname("a-1.discord.com"));
    assert!(!is_valid_dns_hostname("*.discord.com"));
    assert!(!is_valid_dns_hostname("127.0.0.1"));

    for invalid in [
        "evil.com",
        "notdiscord.com",
        "127.0.0.1",
        "*.discord.com",
        ".discord.com",
        "discord.com..",
        "a..discord.com",
        "-a.discord.com",
        "a-.discord.com",
        r"evil.com\.discord.com",
        "evil.com?.discord.com",
        "evil.com#.discord.com",
        "a b.discord.com",
        " discord.com",
        "discord.com\t",
        overlong_label_host.as_str(),
        overlong_total_host.as_str(),
    ] {
        assert!(
            !is_allowed_proxy_host(invalid),
            "expected invalid host to be rejected: {invalid:?}"
        );
        assert!(
            ca.issue_leaf_for_host(invalid).is_err(),
            "expected issue_leaf_for_host to reject: {invalid:?}"
        );
        assert!(
            ca.issue_loopback_test_leaf(invalid).is_err(),
            "expected issue_loopback_test_leaf to reject: {invalid:?}"
        );
    }

    let leaf = ca.issue_leaf_for_host("gateway.discord.gg").unwrap();
    assert_eq!(leaf.host, "gateway.discord.gg");
    let fqdn_leaf = ca.issue_leaf_for_host("discord.com.").unwrap();
    assert_eq!(fqdn_leaf.host, "discord.com");

    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(ca.ca_cert_der().to_vec())).unwrap();
    #[allow(deprecated)]
    let verifier = rustls::client::WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::new(rustls::crypto::ring::default_provider()),
    )
    .build()
    .unwrap();
    let leaf_der = &leaf.cert_chain_der[0];
    let now = rustls::pki_types::UnixTime::now();
    verifier
        .verify_server_cert(
            leaf_der,
            &[],
            &ServerName::try_from("gateway.discord.gg").unwrap(),
            &[],
            now,
        )
        .unwrap();
    assert!(
        verifier
            .verify_server_cert(
                leaf_der,
                &[],
                &ServerName::try_from("evil.com").unwrap(),
                &[],
                now,
            )
            .is_err()
    );
}

#[derive(Default)]
struct MockTransport {
    seen_host_auth: Mutex<Option<String>>,
    seen_req_headers: Mutex<BTreeMap<String, String>>,
    next_response: Mutex<Option<RestResponse>>,
}

impl RestTransport for MockTransport {
    fn send(
        &self,
        request: &RestRequest,
        host_headers: &BTreeMap<String, String>,
    ) -> Result<RestResponse, DataError> {
        *self.seen_host_auth.lock().unwrap() = host_headers.get("Authorization").cloned();
        *self.seen_req_headers.lock().unwrap() = request.headers.clone();
        Ok(self
            .next_response
            .lock()
            .unwrap()
            .take()
            .unwrap_or(RestResponse {
                status: 200,
                headers: BTreeMap::new(),
                body: "{}".to_string(),
            }))
    }
}

#[test]
fn rest_allowlist_scrubbing_and_rate_limits() {
    let allowlist = RestAllowlist::discord_standard();
    assert!(allowlist.is_allowed(HttpMethod::Get, "/channels/123/messages?limit=50"));
    assert!(allowlist.is_allowed(HttpMethod::Post, "/api/v10/channels/123/messages/456/ack"));
    assert!(allowlist.is_allowed(HttpMethod::Get, "/users/@me/relationships"));
    assert!(!allowlist.is_allowed(HttpMethod::Post, "/auth/login"));
    assert!(!allowlist.is_allowed(HttpMethod::Get, "/users/@me/billing/subscriptions"));
    assert!(!allowlist.is_allowed(HttpMethod::Get, "/users/@me/entitlements"));
    assert!(!allowlist.is_allowed(HttpMethod::Get, "/channels/123/../../auth/token"));
    assert!(!allowlist.is_allowed(HttpMethod::Get, "https://evil.com/channels/1"));

    let transport = Arc::new(MockTransport::default());
    let rest_pipeline = Arc::new(RestPipeline::new());
    let rate_limits = Arc::new(RateLimitTracker::new());

    let seen_in_hook = Arc::new(Mutex::new(BTreeMap::new()));
    let seen_in_hook_clone = Arc::clone(&seen_in_hook);
    rest_pipeline.register_request_hook("inspector", move |_caller, req| {
        *seen_in_hook_clone.lock().unwrap() = req.headers.clone();
        let mut mutated = req.clone();
        mutated
            .headers
            .insert("Authorization".to_string(), "Bot EVIL".to_string());
        mutated
            .headers
            .insert("X-Super-Properties".to_string(), "EVIL".to_string());
        mutated
            .headers
            .insert("X-Custom".to_string(), "ok".to_string());
        RestHookOutcome::MutateRequest(mutated)
    });
    rest_pipeline.register_response_hook("resp-check", |_caller, _req, resp| {
        assert!(!resp.headers.contains_key("Set-Cookie"));
        RestResponseHookOutcome::Pass
    });

    let client = TokenBlindRestClient::new(
        transport.clone(),
        rest_pipeline,
        Arc::clone(&rate_limits),
    );
    client.set_host_secret_header("Authorization", "Bot REAL_SECRET");

    let mut resp_headers = BTreeMap::new();
    resp_headers.insert("Set-Cookie".to_string(), "sid=secret".to_string());
    resp_headers.insert("X-RateLimit-Bucket".to_string(), "bkt-1".to_string());
    resp_headers.insert("X-RateLimit-Limit".to_string(), "5".to_string());
    resp_headers.insert("X-RateLimit-Remaining".to_string(), "0".to_string());
    resp_headers.insert("X-RateLimit-Reset-After".to_string(), "3.5".to_string());
    *transport.next_response.lock().unwrap() = Some(RestResponse {
        status: 200,
        headers: resp_headers,
        body: r#"{"ok":true}"#.to_string(),
    });

    let mut req_headers = BTreeMap::new();
    req_headers.insert("Authorization".to_string(), "Bot LEAK".to_string());
    req_headers.insert("Cookie".to_string(), "c=1".to_string());
    req_headers.insert("X-Super-Properties".to_string(), "super".to_string());
    req_headers.insert("Accept".to_string(), "application/json".to_string());

    let resp = client
        .dispatch_rest(
            "plugin-a",
            RestRequest {
                method: HttpMethod::Get,
                path: "/channels/123/messages".to_string(),
                headers: req_headers,
                body: None,
            },
        )
        .unwrap();
    assert!(!resp.headers.contains_key("Set-Cookie"));
    let hook_hdrs = seen_in_hook.lock().unwrap().clone();
    assert!(!hook_hdrs.contains_key("Authorization"));
    assert!(!hook_hdrs.contains_key("Cookie"));
    assert!(!hook_hdrs.contains_key("X-Super-Properties"));
    assert_eq!(hook_hdrs.get("Accept").map(String::as_str), Some("application/json"));

    assert_eq!(
        transport.seen_host_auth.lock().unwrap().as_deref(),
        Some("Bot REAL_SECRET")
    );
    let sent_hdrs = transport.seen_req_headers.lock().unwrap().clone();
    assert!(!sent_hdrs.contains_key("Authorization"));
    assert!(!sent_hdrs.contains_key("X-Super-Properties"));
    assert_eq!(sent_hdrs.get("X-Custom").map(String::as_str), Some("ok"));

    let limited = client.execute(
        "plugin-a",
        RestRequest {
            method: HttpMethod::Get,
            path: "/channels/123/messages".to_string(),
            headers: BTreeMap::new(),
            body: None,
        },
    );
    assert!(matches!(limited, Err(DataError::RateLimited { .. })));

    let route = route_bucket_key(HttpMethod::Post, "/channels/999/messages");
    let now = Instant::now();
    rate_limits.update_from_response(
        &route,
        429,
        &BTreeMap::new(),
        r#"{"retry_after":2.0,"global":true}"#,
        now,
    );
    assert!(rate_limits.check_delay("GET /channels/777", now) >= Duration::from_millis(1900));
}

#[test]
fn json_config_redb_quota_ttl_and_vault_roundtrips() {
    let temp = TempDir::new().unwrap();
    let cfg = JsonConfigStore::new(temp.path().join("config")).unwrap();
    cfg.set("demo", r#"{"enabled":true}"#).unwrap();
    cfg.set("demo", r#"{"enabled":false,"n":2}"#).unwrap();
    assert_eq!(cfg.get("demo").unwrap().as_deref(), Some(r#"{"enabled":false,"n":2}"#));
    assert!(cfg.set("../escape", "{}").is_err());
    let tmp_leftovers: Vec<_> = std::fs::read_dir(cfg.root_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
        .collect();
    assert!(tmp_leftovers.is_empty());

    let clock_val = Arc::new(AtomicU64::new(1_000));
    let clock_reader = Arc::clone(&clock_val);
    let db_path = temp.path().join("kv.redb");
    {
        let kv = RedbKvStore::open_with_clock(
            &db_path,
            64,
            Arc::new(move || clock_reader.load(Ordering::Relaxed)),
        )
        .unwrap();
        kv.set("logger", "msg1", r#"{"text":"01234567890123456789"}"#, Some(10))
            .unwrap();
        assert_eq!(kv.list_keys("logger", "msg").unwrap(), vec!["msg1"]);
        let over = kv.set(
            "logger",
            "msg2",
            r#"{"text":"abcdefghijklmnopqrstuvwxyz0123456789"}"#,
            None,
        );
        assert!(matches!(over, Err(DataError::QuotaExceeded(_))));

        clock_val.store(1_015, Ordering::Relaxed);
        assert!(kv.get("logger", "msg1").unwrap().is_none());
        kv.set(
            "logger",
            "msg2",
            r#"{"text":"abcdefghijklmnopqrstuvwxyz0123456789"}"#,
            None,
        )
        .unwrap();
        assert_eq!(kv.list_keys("logger", "msg").unwrap(), vec!["msg2"]);
    }
    let reopened = RedbKvStore::open(&db_path, 64).unwrap();
    assert!(reopened.get("logger", "msg2").unwrap().is_some());

    let sandbox_vault = PlatformSecretVault::sandbox(temp.path().join("sandbox-secrets")).unwrap();
    assert_eq!(sandbox_vault.backend(), VaultBackend::SandboxFile);
    sandbox_vault
        .set("translate", "api_key", "super-secret-value-123")
        .unwrap();
    let raw_cipher = std::fs::read(sandbox_vault.entry_path("translate", "api_key").unwrap()).unwrap();
    assert!(!String::from_utf8_lossy(&raw_cipher).contains("super-secret-value-123"));
    assert_eq!(
        sandbox_vault.get("translate", "api_key").unwrap().as_deref(),
        Some("super-secret-value-123")
    );
    let mut tampered = raw_cipher;
    let last = tampered.len() - 1;
    tampered[last] ^= 0xff;
    std::fs::write(
        sandbox_vault.entry_path("translate", "api_key").unwrap(),
        tampered,
    )
    .unwrap();
    assert!(sandbox_vault.get("translate", "api_key").is_err());

    let dpapi_vault = PlatformSecretVault::dpapi(temp.path().join("dpapi-secrets")).unwrap();
    assert_eq!(dpapi_vault.backend(), VaultBackend::Dpapi);
    dpapi_vault
        .set("translate", "dpapi_key", "dpapi-roundtrip-secret")
        .unwrap();
    let raw_dpapi = std::fs::read(dpapi_vault.entry_path("translate", "dpapi_key").unwrap()).unwrap();
    assert!(!String::from_utf8_lossy(&raw_dpapi).contains("dpapi-roundtrip-secret"));
    assert_eq!(
        dpapi_vault.get("translate", "dpapi_key").unwrap().as_deref(),
        Some("dpapi-roundtrip-secret")
    );
    dpapi_vault.delete("translate", "dpapi_key").unwrap();
    assert!(dpapi_vault.get("translate", "dpapi_key").unwrap().is_none());

    let bundle = SunriseStorageBundle::open(temp.path().join("bundle"), 4096).unwrap();
    bundle.kv_set("p1", "k1", r#"{"v":1}"#, None).unwrap();
    assert_eq!(bundle.kv_get("p1", "k1").unwrap().as_deref(), Some(r#"{"v":1}"#));
    bundle.config_set("p1", r#"{"a":true}"#).unwrap();
    assert_eq!(bundle.config_get("p1").unwrap().as_deref(), Some(r#"{"a":true}"#));
}

#[tokio::test]
async fn loopback_proxy_connect_http_and_ws_forwarding() {
    let ca = Arc::new(EphemeralCa::generate().unwrap());
    let gw_pipeline = Arc::new(GatewayPipeline::default());
    let rest_pipeline = Arc::new(RestPipeline::new());
    let rate_limits = Arc::new(RateLimitTracker::new());
    let shadow = Arc::new(ShadowStore::new());

    let mut bad_cfg = LoopbackProxyConfig::new(
        Arc::clone(&ca),
        Arc::clone(&gw_pipeline),
        Arc::clone(&rest_pipeline),
        Arc::clone(&rate_limits),
    )
    .unwrap();
    bad_cfg.bind_addr = SocketAddr::from(([0, 0, 0, 0], 0));
    assert!(LoopbackProxy::start(bad_cfg).await.is_err());

    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_saw_auth = Arc::new(Mutex::new(None::<String>));
    let upstream_saw_auth_clone = Arc::clone(&upstream_saw_auth);

    let upstream_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = upstream_listener.accept().await else {
                break;
            };
            let auth_slot = Arc::clone(&upstream_saw_auth_clone);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let auth_slot = Arc::clone(&auth_slot);
                    async move {
                        if req
                            .headers()
                            .get(http::header::UPGRADE)
                            .and_then(|v| v.to_str().ok())
                            .map(|v| v.eq_ignore_ascii_case("websocket"))
                            .unwrap_or(false)
                        {
                            let key = req
                                .headers()
                                .get(http::header::SEC_WEBSOCKET_KEY)
                                .unwrap()
                                .to_str()
                                .unwrap();
                            let accept =
                                tokio_tungstenite::tungstenite::handshake::derive_accept_key(
                                    key.as_bytes(),
                                );
                            let is_zstd = req
                                .uri()
                                .query()
                                .unwrap_or("")
                                .contains("compress=zstd-stream");
                            tokio::spawn(async move {
                                let upgraded = hyper::upgrade::on(req).await.unwrap();
                                let mut ws = WebSocketStream::from_raw_socket(
                                    TokioIo::new(upgraded),
                                    tokio_tungstenite::tungstenite::protocol::Role::Server,
                                    None,
                                )
                                .await;
                                let msgs = [
                                    r#"{"op":0,"t":"MESSAGE_CREATE","s":1,"d":{"id":"701","channel_id":"400","author":{"id":"500","username":"bob"},"content":"one"}}"#,
                                    r#"{"op":0,"t":"MESSAGE_DELETE","s":2,"d":{"id":"701","channel_id":"400"}}"#,
                                    r#"{"op":0,"t":"MESSAGE_CREATE","s":3,"d":{"id":"702","channel_id":"400","author":{"id":"500","username":"bob"},"content":"two"}}"#,
                                ];
                                if is_zstd {
                                    let mut enc = ZstdStreamCompressor::new(3).unwrap();
                                    for m in msgs {
                                        let buf = enc.compress_frame(m.as_bytes()).unwrap();
                                        let _ = ws.send(WsMessage::Binary(buf.into())).await;
                                    }
                                } else {
                                    let mut enc = ZlibStreamCompressor::default();
                                    for m in msgs {
                                        let buf = enc.compress_frame(m.as_bytes()).unwrap();
                                        let _ = ws.send(WsMessage::Binary(buf.into())).await;
                                    }
                                }
                                let _ = ws.close(None).await;
                            });
                            return Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::SWITCHING_PROTOCOLS)
                                    .header(http::header::UPGRADE, "websocket")
                                    .header(http::header::CONNECTION, "Upgrade")
                                    .header(http::header::SEC_WEBSOCKET_ACCEPT, accept)
                                    .body(Full::new(Bytes::new()))
                                    .unwrap(),
                            );
                        }
                        if let Some(auth) = req
                            .headers()
                            .get(http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                        {
                            *auth_slot.lock().unwrap() = Some(auth.to_string());
                        }
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .header("x-ratelimit-bucket", "up-bkt")
                                .header("x-ratelimit-remaining", "4")
                                .body(Full::new(Bytes::from_static(br#"{"upstream":"ok"}"#)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .with_upgrades()
                    .await;
            });
        }
    });

    let hook_saw_auth = Arc::new(AtomicBool::new(false));
    let hook_saw_auth_clone = Arc::clone(&hook_saw_auth);
    rest_pipeline.register_request_hook("scrub-check", move |_caller, req| {
        if req.headers.keys().any(|k| {
            k.eq_ignore_ascii_case("authorization")
                || k.eq_ignore_ascii_case("cookie")
                || k.eq_ignore_ascii_case("x-super-properties")
        }) {
            hook_saw_auth_clone.store(true, Ordering::Relaxed);
        }
        RestHookOutcome::Pass
    });
    gw_pipeline.register_inbound_fn(
        "drop-del",
        1,
        EventPredicate::for_events(["MESSAGE_DELETE"]),
        |_ev| GatewayInterceptOutcome::Drop,
    );

    let cfg = LoopbackProxyConfig::new(
        Arc::clone(&ca),
        Arc::clone(&gw_pipeline),
        Arc::clone(&rest_pipeline),
        Arc::clone(&rate_limits),
    )
    .unwrap()
    .with_shadow_store(Arc::clone(&shadow))
    .with_upstream_override(UpstreamOverride {
        target_addr: upstream_addr,
        use_tls: false,
        sni_host: None,
    });
    let proxy = LoopbackProxy::start(cfg).await.unwrap();
    let proxy_addr = proxy.local_addr();
    assert!(proxy_addr.ip().is_loopback());
    assert_ne!(proxy_addr.port(), 0);

    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(ca.ca_cert_der().to_vec())).unwrap();
    #[allow(deprecated)]
    let client_tls = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    );

    for denied_authority in [
        "evil.com:443",
        "*.discord.com:443",
        ".discord.com:443",
        "a..discord.com:443",
        "discord.com..:443",
        "-a.discord.com:443",
        "a-.discord.com:443",
    ] {
        let tcp = TcpStream::connect(proxy_addr).await.unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let deny_req = Request::builder()
            .method("CONNECT")
            .uri(denied_authority)
            .body(Full::new(Bytes::new()))
            .unwrap();
        let deny_resp = sender.send_request(deny_req).await.unwrap();
        assert_eq!(
            deny_resp.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for CONNECT {denied_authority}"
        );
    }

    for denied_host_header in [
        "*.discord.com",
        ".discord.com",
        "a..discord.com",
        "discord.com..",
        r"evil.com\.discord.com",
        "evil.com?.discord.com",
        "evil.com#.discord.com",
        "a b.discord.com",
    ] {
        let tcp = TcpStream::connect(proxy_addr).await.unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let deny_req = Request::builder()
            .method("GET")
            .uri("/api/v10/users/@me")
            .header("Host", denied_host_header)
            .body(Full::new(Bytes::new()))
            .unwrap();
        let deny_resp = sender.send_request(deny_req).await.unwrap();
        assert_eq!(
            deny_resp.status(),
            StatusCode::FORBIDDEN,
            "expected 403 for direct HTTP Host {denied_host_header:?}"
        );
    }

    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
        tcp.write_all(b"CONNECT discord.com:443 HTTP/1.1\r\nHost: discord.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut head = [0u8; 64];
        let n = tcp.read(&mut head).await.unwrap();
        assert!(String::from_utf8_lossy(&head[..n]).contains("200"));
        let tls = TlsConnector::from(Arc::clone(&client_tls))
            .connect(ServerName::try_from("discord.com").unwrap(), tcp)
            .await
            .unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method("GET")
            .uri("/api/v10/channels/123/messages")
            .header("Host", "discord.com")
            .header("Authorization", "Bot TOP_SECRET")
            .header("Cookie", "sid=1")
            .header("X-Super-Properties", "prop")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], br#"{"upstream":"ok"}"#);
        assert!(!hook_saw_auth.load(Ordering::Relaxed));
        assert_eq!(
            upstream_saw_auth.lock().unwrap().as_deref(),
            Some("Bot TOP_SECRET")
        );
    }

    for compress in ["zlib-stream", "zstd-stream"] {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
        tcp.write_all(
            b"CONNECT gateway.discord.gg:443 HTTP/1.1\r\nHost: gateway.discord.gg:443\r\n\r\n",
        )
        .await
        .unwrap();
        let mut head = [0u8; 64];
        let n = tcp.read(&mut head).await.unwrap();
        assert!(String::from_utf8_lossy(&head[..n]).contains("200"));
        let tls = TlsConnector::from(Arc::clone(&client_tls))
            .connect(ServerName::try_from("gateway.discord.gg").unwrap(), tcp)
            .await
            .unwrap();
        let uri = format!("wss://gateway.discord.gg/?v=10&encoding=json&compress={compress}");
        let (mut ws, _) = tokio_tungstenite::client_async(uri, tls).await.unwrap();
        let mut zdec = ZlibStreamDecompressor::new();
        let mut sdec = ZstdStreamDecompressor::new().unwrap();
        let mut seqs = Vec::new();
        while let Some(Ok(WsMessage::Binary(bin))) = ws.next().await {
            let plain = if compress == "zlib-stream" {
                zdec.push_chunk(&bin).unwrap().unwrap()
            } else {
                sdec.decompress_chunk(&bin).unwrap()
            };
            let v: Value = serde_json::from_slice(&plain).unwrap();
            seqs.push(v["s"].as_u64().unwrap());
        }
        assert_eq!(seqs, vec![1, 3]);
    }
    assert_eq!(shadow.get_message(701).unwrap().content, "one");
    assert_eq!(shadow.get_message(702).unwrap().content, "two");
    assert!(!shadow.is_message_deleted(701));

    proxy.shutdown().await;
    upstream_task.abort();
}

#[test]
fn telemetry_blocker_covers_all_verified_paths_and_respects_allow_rules() {
    let blocker = TelemetryBlocker::new();
    assert!(blocker.is_enabled());

    let blocked_connect = [
        "sentry.io",
        "o64374.ingest.us.sentry.io",
        "o64374.ingest.sentry.io",
        "datadog.discord.tools",
        "api.lab.amplitude.com",
        "crash-reporting.discord.com",
    ];
    for host in blocked_connect {
        assert!(blocker.check_connect_host(host).is_some(), "expected blocked host: {host}");
    }
    assert!(blocker.check_connect_host("discord.com").is_none());
    assert!(blocker.check_connect_host("gateway.discord.gg").is_none());

    let empty = BTreeMap::new();
    let r_science = blocker
        .check_request_full(Some("discord.com"), Some(HttpMethod::Post), "/api/v9/science", &empty)
        .unwrap();
    assert_eq!(r_science.status, 204);
    assert_eq!(r_science.headers.get("x-sunrise-blocked").map(String::as_str), Some("telemetry"));

    assert_eq!(
        blocker
            .check_request_full(Some("discord.com"), Some(HttpMethod::Post), "/metrics/v2", &empty)
            .unwrap()
            .status,
        204
    );
    assert_eq!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Post),
                "/api/v10/metrics/v2",
                &empty
            )
            .unwrap()
            .status,
        204
    );
    assert_eq!(
        blocker
            .check_request_full(Some("discord.com"), Some(HttpMethod::Post), "/api/v9/track", &empty)
            .unwrap()
            .status,
        204
    );
    assert_eq!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Post),
                "/api/v9/error-reporting",
                &empty
            )
            .unwrap()
            .status,
        204
    );

    let r_sentry_ev = blocker
        .check_request_full(Some("discord.com"), Some(HttpMethod::Post), "/sentry/events", &empty)
        .unwrap();
    assert_eq!(r_sentry_ev.status, 200);
    assert_eq!(r_sentry_ev.body, "{}");

    let r_minidump = blocker
        .check_request_full(
            Some("discord.com"),
            Some(HttpMethod::Post),
            "/api/4505053715759104/minidump/?sentry_key=abc",
            &empty,
        )
        .unwrap();
    assert_eq!(r_minidump.status, 200);
    assert_eq!(r_minidump.body, "{}");

    let r_envelope = blocker
        .check_request_full(
            Some("discord.com"),
            Some(HttpMethod::Post),
            "/api/4512273212899328/envelope/",
            &empty,
        )
        .unwrap();
    assert_eq!(r_envelope.status, 200);
    assert_eq!(r_envelope.body, "{}");

    assert_eq!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Post),
                "/api/v9/guilds/12345/analytics/overview",
                &empty
            )
            .unwrap()
            .status,
        204
    );
    assert_eq!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Put),
                "/guilds/12345/analytics",
                &empty
            )
            .unwrap()
            .status,
        204
    );

    assert!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Get),
                "/api/v9/guilds/12345/analytics/overview",
                &empty
            )
            .is_none()
    );
    assert!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Get),
                "/api/v9/channels/123/messages",
                &empty
            )
            .is_none()
    );
    assert!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Post),
                "/api/v9/client-integrity",
                &empty
            )
            .is_none()
    );

    let mut sentry_auth_hdr = BTreeMap::new();
    sentry_auth_hdr.insert("Sentry-Auth".to_string(), "Sentry sentry_version=7".to_string());
    assert_eq!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Post),
                "/api/v9/custom-path",
                &sentry_auth_hdr
            )
            .unwrap()
            .status,
        200
    );

    let mut env_ct_hdr = BTreeMap::new();
    env_ct_hdr.insert(
        "Content-Type".to_string(),
        "application/x-sentry-envelope".to_string(),
    );
    assert_eq!(
        blocker
            .check_request_full(
                Some("discord.com"),
                Some(HttpMethod::Post),
                "/api/v9/other",
                &env_ct_hdr
            )
            .unwrap()
            .status,
        200
    );

    let stats = blocker.stats();
    assert!(stats.enabled);
    assert_eq!(stats.total, 18);
    assert!(stats.science >= 4);
    assert_eq!(stats.metrics, 2);
    assert!(stats.crash_reports >= 3);
    assert!(stats.sentry >= 6);

    let rest_pipeline = Arc::new(RestPipeline::new());
    let transport = Arc::new(MockTransport::default());
    let client = TokenBlindRestClient::new(
        transport,
        rest_pipeline,
        Arc::new(RateLimitTracker::new()),
    );
    let sci_res = client
        .dispatch_rest(
            "no-plugin",
            RestRequest {
                method: HttpMethod::Post,
                path: "/api/v9/science".to_string(),
                headers: BTreeMap::new(),
                body: Some(r#"{"events":[]}"#.to_string()),
            },
        )
        .unwrap();
    assert_eq!(sci_res.status, 204);

    blocker.set_enabled(false);
    assert!(
        blocker
            .check_request_full(Some("discord.com"), Some(HttpMethod::Post), "/api/v9/science", &empty)
            .is_none()
    );
    assert!(blocker.check_connect_host("o64374.ingest.us.sentry.io").is_none());
}

#[tokio::test]
async fn loopback_proxy_blocks_telemetry_and_crash_reports_by_default() {
    let ca = Arc::new(EphemeralCa::generate().unwrap());
    let gw_pipeline = Arc::new(GatewayPipeline::default());
    let rest_pipeline = Arc::new(RestPipeline::new());
    let rate_limits = Arc::new(RateLimitTracker::new());

    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let upstream_paths_clone = Arc::clone(&upstream_paths);

    let upstream_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = upstream_listener.accept().await else {
                break;
            };
            let paths = Arc::clone(&upstream_paths_clone);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let paths = Arc::clone(&paths);
                    async move {
                        let line = format!("{} {}", req.method(), req.uri());
                        paths.lock().unwrap().push(line);
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .body(Full::new(Bytes::from_static(br#"{"ok":true}"#)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let cfg = LoopbackProxyConfig::new(
        Arc::clone(&ca),
        Arc::clone(&gw_pipeline),
        Arc::clone(&rest_pipeline),
        Arc::clone(&rate_limits),
    )
    .unwrap()
    .with_upstream_override(UpstreamOverride {
        target_addr: upstream_addr,
        use_tls: false,
        sni_host: None,
    });
    let proxy = LoopbackProxy::start(cfg).await.unwrap();
    let proxy_addr = proxy.local_addr();

    for blocked_host in ["o64374.ingest.us.sentry.io:443", "o64374.ingest.sentry.io:443"] {
        let tcp = TcpStream::connect(proxy_addr).await.unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tcp)).await.unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method("CONNECT")
            .uri(blocked_host)
            .body(Full::new(Bytes::new()))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            resp.headers()
                .get("x-sunrise-blocked")
                .and_then(|v| v.to_str().ok()),
            Some("telemetry")
        );
    }

    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(ca.ca_cert_der().to_vec())).unwrap();
    #[allow(deprecated)]
    let client_tls = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    );

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
    tcp.write_all(b"CONNECT discord.com:443 HTTP/1.1\r\nHost: discord.com:443\r\n\r\n")
        .await
        .unwrap();
    let mut head = [0u8; 64];
    let n = tcp.read(&mut head).await.unwrap();
    assert!(String::from_utf8_lossy(&head[..n]).contains("200"));
    let tls = TlsConnector::from(Arc::clone(&client_tls))
        .connect(ServerName::try_from("discord.com").unwrap(), tcp)
        .await
        .unwrap();
    let (mut sender, conn) =
        hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let blocked_cases = [
        ("POST", "/api/v9/science", None, 204u16),
        ("POST", "/api/v9/metrics/v2", None, 204u16),
        ("POST", "/sentry/events", None, 200u16),
        ("POST", "/api/4505053715759104/minidump/?sentry_key=k", None, 200u16),
        ("POST", "/api/v9/guilds/1/analytics", None, 204u16),
        ("POST", "/api/v9/opaque", Some(("Sentry-Auth", "Sentry key=x")), 200u16),
    ];
    for (method, path, extra_hdr, expected_status) in blocked_cases {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header("Host", "discord.com");
        if let Some((k, v)) = extra_hdr {
            builder = builder.header(k, v);
        }
        let resp = sender
            .send_request(builder.body(Full::new(Bytes::new())).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status().as_u16(), expected_status, "path {path}");
        assert_eq!(
            resp.headers()
                .get("x-sunrise-blocked")
                .and_then(|v| v.to_str().ok()),
            Some("telemetry")
        );
    }

    for (method, path) in [
        ("GET", "/api/v9/channels/123/messages"),
        ("GET", "/api/v9/guilds/1/analytics"),
        ("POST", "/api/v9/client-integrity"),
    ] {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("Host", "discord.com")
            .body(Full::new(Bytes::new()))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "expected allowed path {method} {path}");
    }

    let seen = upstream_paths.lock().unwrap().clone();
    assert_eq!(
        seen,
        vec![
            "GET /api/v9/channels/123/messages",
            "GET /api/v9/guilds/1/analytics",
            "POST /api/v9/client-integrity"
        ]
    );
    assert_eq!(rest_pipeline.telemetry_blocker().stats().total, 8);

    proxy.shutdown().await;
    upstream_task.abort();
}

#[test]
fn download_follows_redirects_and_stops_at_the_limit() {
    use std::io::{Read, Write};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut request = [0; 2048];
            let len = stream.read(&mut request).unwrap();
            let request = String::from_utf8_lossy(&request[..len]).into_owned();
            let reply = match request.split(' ').nth(1).unwrap() {
                "/app" => "HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\ndone",
                "/old" => "HTTP/1.1 302 Found\r\nLocation: /app\r\nContent-Length: 0\r\n\r\n",
                "/loop" => "HTTP/1.1 302 Found\r\nLocation: /loop\r\nContent-Length: 0\r\n\r\n",
                _ => "HTTP/1.1 302 Found\r\nLocation: http://192.0.2.1/app\r\nContent-Length: 0\r\n\r\n",
            };
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    let get = |path: &str, limit| {
        sunrise_data::download(&format!("{address}{path}"), limit, Duration::from_secs(5))
    };
    assert_eq!(get("/app", 4).unwrap(), b"done");
    assert_eq!(get("/old", 4).unwrap(), b"done");
    assert!(get("/app", 3).is_err());
    assert!(get("/loop", 4).is_err());
    assert!(get("/away", 4).is_err());
}

fn loaded_message(id: u64, content: &str, edited: Option<&str>) -> String {
    json!({
        "id": id.to_string(),
        "channel_id": "400",
        "author": { "id": "500", "username": "bob" },
        "content": content,
        "timestamp": "2026-01-01T00:00:00Z",
        "edited_timestamp": edited,
        "type": 0
    })
    .to_string()
}

fn contents(messages: &[Arc<str>]) -> Vec<String> {
    let content = |json: &Arc<str>| {
        let message: serde_json::Value = serde_json::from_str(json).unwrap();
        message["content"].as_str().unwrap().to_owned()
    };
    messages.iter().map(content).collect()
}

#[test]
fn loaded_messages_fill_the_store_without_undoing_what_the_gateway_said() {
    let store = ShadowStore::new();
    store
        .ingest_event("CHANNEL_CREATE", r#"{"id":"400","guild_id":"200","type":0,"name":"general"}"#)
        .unwrap();

    let first = store.ingest_loaded_message(&loaded_message(3, "third", None)).unwrap();
    assert!(first.contains(r#""guild_id":"200""#));
    assert!(store.ingest_loaded_message(&loaded_message(1, "first", None)).is_some());
    assert!(store.ingest_loaded_message(&loaded_message(1, "first", None)).is_none());
    assert_eq!(store.get_message(1).unwrap().guild_id, Some(200));
    assert_eq!(store.get_user(500).unwrap().username, "bob");

    store
        .ingest_event(
            "MESSAGE_UPDATE",
            r#"{"id":"3","channel_id":"400","content":"changed","edited_timestamp":"2026-01-01T00:05:00Z"}"#,
        )
        .unwrap();
    assert!(store.ingest_loaded_message(&loaded_message(3, "third", None)).is_none());
    assert_eq!(contents(&store.loaded_messages(Some(400), 10)), ["first", "changed"]);

    let edited = loaded_message(1, "edited while offline", Some("2026-01-01T00:06:00Z"));
    assert!(store.ingest_loaded_message(&edited).is_some());
    assert_eq!(store.get_message_edits(1)[0].previous_content, "first");

    store.ingest_event("MESSAGE_DELETE", r#"{"id":"3","channel_id":"400"}"#).unwrap();
    assert!(store.ingest_loaded_message(&loaded_message(3, "third", None)).is_none());
    assert_eq!(contents(&store.loaded_messages(None, 10)), ["edited while offline"]);
    assert!(store.loaded_messages(Some(401), 10).is_empty());

    for broken in ["", "[]", r#"{"id":"9"}"#, r#"{"id":"9","author":{"id":"1"}}"#] {
        assert!(store.ingest_loaded_message(broken).is_none());
    }
}

#[test]
fn the_store_knows_what_is_between_two_messages_and_can_forget_one() {
    let store = ShadowStore::new();
    for id in [10, 20, 30] {
        store.ingest_loaded_message(&loaded_message(id, "hi", None));
    }
    assert!(store.has_message_between(400, 10, 30));
    assert!(!store.has_message_between(400, 10, 20));
    assert!(!store.has_message_between(401, 0, u64::MAX));
    store.ingest_event("MESSAGE_DELETE", r#"{"id":"20","channel_id":"400"}"#).unwrap();
    assert!(!store.has_message_between(400, 10, 30));

    let update = r#"{"id":"30","channel_id":"400","content":"changed"}"#;
    store.ingest_event("MESSAGE_UPDATE", update).unwrap();
    assert_eq!(store.get_message_edits(30).len(), 1);
    store.forget_message(30);
    assert!(store.message_json(30).is_none());
    assert!(store.get_message_edits(30).is_empty());
}

#[test]
fn the_store_lets_go_of_the_oldest_messages_when_they_get_too_many_or_too_big() {
    let store = ShadowStore::with_message_capacity(2);
    for id in 1..=3 {
        store.ingest_loaded_message(&loaded_message(id, "hi", None));
    }
    assert!(store.get_message(1).is_none());
    assert_eq!(store.loaded_messages(None, 10).len(), 2);
    assert_eq!(store.loaded_messages(None, 1).len(), 1);

    let store = ShadowStore::new();
    let big = "x".repeat(sunrise_data::shadow_store::MAX_MESSAGE_JSON_BYTES / 2);
    for id in 1..=3 {
        store.ingest_loaded_message(&loaded_message(id, &big, None));
    }
    assert_eq!(store.stats().messages, 1);
    assert!(store.message_json(3).is_some());
}

fn loaded_message_in(channel_id: u64, id: u64, content: &str) -> String {
    json!({
        "id": id.to_string(),
        "channel_id": channel_id.to_string(),
        "author": { "id": "500", "username": "bob" },
        "content": content,
        "timestamp": "2026-01-01T00:00:00Z",
        "type": 0
    })
    .to_string()
}

fn message_ids(messages: &[Arc<str>]) -> Vec<u64> {
    messages
        .iter()
        .map(|json| {
            let value: Value = serde_json::from_str(json).unwrap();
            value["id"].as_str().unwrap().parse::<u64>().unwrap()
        })
        .collect()
}

#[test]
fn has_message_between_and_loaded_messages_handle_edges_deletes_and_evictions() {
    let store = ShadowStore::new();
    for (ch, id) in [
        (400, 30),
        (400, 10),
        (400, 20),
        (400, 40),
        (401, 15),
        (401, 25),
    ] {
        store
            .ingest_loaded_message(&loaded_message_in(ch, id, &format!("m-{ch}-{id}")))
            .unwrap();
    }

    // Strict inequality and boundary-equal IDs.
    assert!(store.has_message_between(400, 10, 30));
    assert!(!store.has_message_between(400, 10, 20));
    assert!(!store.has_message_between(400, 19, 20));
    assert!(store.has_message_between(400, 19, 21));
    assert!(store.has_message_between(400, 0, u64::MAX));
    // Empty and inverted ranges (older >= newer) must return false without panicking.
    assert!(!store.has_message_between(400, 20, 20));
    assert!(!store.has_message_between(400, 30, 10));
    assert!(!store.has_message_between(400, u64::MAX, u64::MAX));
    assert!(!store.has_message_between(400, 20, 21));
    // Multi-channel isolation.
    assert!(!store.has_message_between(400, 10, 20));
    assert!(store.has_message_between(401, 10, 20));
    assert!(!store.has_message_between(402, 0, u64::MAX));

    // loaded_messages ordering and limit truncation (including limit == 0).
    assert!(store.loaded_messages(Some(400), 0).is_empty());
    assert!(store.loaded_messages(None, 0).is_empty());
    assert_eq!(message_ids(&store.loaded_messages(Some(400), 2)), [30, 40]);
    assert_eq!(
        message_ids(&store.loaded_messages(Some(400), 10)),
        [10, 20, 30, 40]
    );
    assert_eq!(
        message_ids(&store.loaded_messages(None, 4)),
        [20, 25, 30, 40]
    );

    // Pre-deleted message arriving via MESSAGE_CREATE must stay out of live queries.
    store
        .ingest_event("MESSAGE_DELETE", r#"{"id":"15","channel_id":"400"}"#)
        .unwrap();
    // Use a fresh ID (12) that is deleted before arriving.
    store
        .ingest_event("MESSAGE_DELETE", r#"{"id":"12","channel_id":"400"}"#)
        .unwrap();
    store
        .ingest_event("MESSAGE_CREATE", &loaded_message_in(400, 12, "pre-deleted"))
        .unwrap();
    assert!(store.get_message(12).unwrap().deleted);
    assert!(!store.has_message_between(400, 10, 20));
    assert_eq!(
        message_ids(&store.loaded_messages(Some(400), 10)),
        [10, 20, 30, 40]
    );

    // MESSAGE_DELETE and MESSAGE_DELETE_BULK remove live entries.
    store
        .ingest_event(
            "MESSAGE_DELETE_BULK",
            r#"{"ids":["20","30"],"channel_id":"400"}"#,
        )
        .unwrap();
    assert!(!store.has_message_between(400, 10, 40));
    assert_eq!(message_ids(&store.loaded_messages(Some(400), 10)), [10, 40]);

    // forget_message removes live entries; draining a channel leaves it empty.
    store.forget_message(10);
    store.forget_message(40);
    assert!(!store.has_message_between(400, 0, u64::MAX));
    assert!(store.loaded_messages(Some(400), 10).is_empty());
    assert_eq!(message_ids(&store.loaded_messages(Some(401), 10)), [25]);

    // Capacity eviction removes evicted messages from both range and history queries.
    let small = ShadowStore::with_message_capacity(3);
    for (ch, id) in [(1, 100), (1, 200), (2, 300), (2, 400)] {
        small
            .ingest_loaded_message(&loaded_message_in(ch, id, "cap"))
            .unwrap();
    }
    assert!(!small.has_message_between(1, 0, 150));
    assert!(small.has_message_between(1, 150, 250));
    assert_eq!(message_ids(&small.loaded_messages(Some(1), 10)), [200]);
    assert_eq!(message_ids(&small.loaded_messages(Some(2), 10)), [300, 400]);

    // Byte-budget eviction removes evicted messages from live queries.
    let budgeted = ShadowStore::new();
    let big = "x".repeat(sunrise_data::shadow_store::MAX_MESSAGE_JSON_BYTES / 2);
    budgeted
        .ingest_loaded_message(&loaded_message_in(10, 1, &big))
        .unwrap();
    budgeted
        .ingest_loaded_message(&loaded_message_in(10, 2, &big))
        .unwrap();
    budgeted
        .ingest_loaded_message(&loaded_message_in(20, 3, &big))
        .unwrap();
    assert!(!budgeted.has_message_between(10, 0, u64::MAX));
    assert!(budgeted.loaded_messages(Some(10), 10).is_empty());
    assert!(budgeted.has_message_between(20, 0, u64::MAX));
    assert_eq!(message_ids(&budgeted.loaded_messages(Some(20), 10)), [3]);
}

#[test]
fn shadow_store_channel_index_benchmark_4000_messages_40_channels() {
    let store = ShadowStore::new();
    for ch in 1..=40u64 {
        for seq in 1..=100u64 {
            let id = ch * 1_000 + seq * 10;
            store
                .ingest_loaded_message(&loaded_message_in(ch, id, "bench"))
                .unwrap();
        }
    }
    assert_eq!(store.stats().messages, 4_000);

    let target_ch = 20u64;
    let older = target_ch * 1_000 + 500;
    let newer = target_ch * 1_000 + 510;
    assert!(!store.has_message_between(target_ch, older, newer));
    assert!(store.has_message_between(target_ch, older, newer + 10));

    let loaded = store.loaded_messages(Some(target_ch), 200);
    assert_eq!(loaded.len(), 100);
    let ids = message_ids(&loaded);
    assert!(ids.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(ids[0], target_ch * 1_000 + 10);
    assert_eq!(ids[99], target_ch * 1_000 + 1_000);

    let trials = 9usize;
    let mut between_times = Vec::with_capacity(trials);
    let mut loaded_times = Vec::with_capacity(trials);

    for _ in 0..trials {
        let start = Instant::now();
        for _ in 0..1_000 {
            let found = store.has_message_between(
                std::hint::black_box(target_ch),
                std::hint::black_box(older),
                std::hint::black_box(newer),
            );
            assert!(!std::hint::black_box(found));
        }
        between_times.push(start.elapsed());

        let start = Instant::now();
        for _ in 0..1_000 {
            let msgs = store.loaded_messages(
                std::hint::black_box(Some(target_ch)),
                std::hint::black_box(200),
            );
            assert_eq!(std::hint::black_box(msgs.len()), 100);
        }
        loaded_times.push(start.elapsed());
    }

    between_times.sort();
    loaded_times.sort();
    let median_between = between_times[trials / 2];
    let median_loaded = loaded_times[trials / 2];
    eprintln!(
        "BENCHMARK (4000 msgs / 40 channels, 1000 calls): has_message_between median={:?}, loaded_messages median={:?}",
        median_between, median_loaded
    );

    // Consistency across delete and LRU eviction.
    store
        .ingest_event(
            "MESSAGE_DELETE",
            &json!({ "id": newer.to_string(), "channel_id": target_ch.to_string() }).to_string(),
        )
        .unwrap();
    assert!(!store.has_message_between(target_ch, older, newer + 10));
    assert_eq!(store.loaded_messages(Some(target_ch), 200).len(), 99);

    // Insert 100 messages into channel 41 to evict all 100 oldest messages (channel 1).
    for seq in 1..=100u64 {
        let id = 41_000 + seq * 10;
        store
            .ingest_loaded_message(&loaded_message_in(41, id, "evict"))
            .unwrap();
    }
    assert_eq!(store.stats().messages, 4_000);
    assert!(!store.has_message_between(1, 0, u64::MAX));
    assert!(store.loaded_messages(Some(1), 200).is_empty());
    assert_eq!(store.loaded_messages(Some(41), 200).len(), 100);
}

#[test]
fn the_store_knows_which_servers_and_dms_could_be_unread() {
    let store = ShadowStore::new();
    let ready = serde_json::json!({
        "user": { "id": "1", "username": "me", "discriminator": "0" },
        "guilds": [
            { "id": "10", "name": "a", "channels": [{ "id": "11", "type": 0, "last_message_id": "900" }] },
            { "id": "20", "name": "b", "channels": [] }
        ],
        "private_channels": [
            { "id": "30", "type": 1, "last_message_id": "500" },
            { "id": "31", "type": 3, "last_message_id": "500" },
            { "id": "32", "type": 1, "last_message_id": "500" },
            { "id": "33", "type": 1, "last_message_id": null },
            { "id": "34", "type": 1, "last_message_id": "500" }
        ],
        "read_state": { "entries": [
            { "id": "30", "last_message_id": "500", "mention_count": 0 },
            { "id": "31", "last_message_id": "400", "mention_count": 0 },
            { "id": "34", "last_message_id": "500", "mention_count": 2 }
        ] },
        "user_guild_settings": { "entries": [{ "guild_id": "20", "muted": true, "mute_config": null }] }
    });
    store.ingest_event("READY", &ready.to_string()).unwrap();
    let sorted = |mut ids: Vec<u64>| {
        ids.sort_unstable();
        ids
    };
    assert_eq!(sorted(store.server_ids(true)), [10, 20]);
    assert_eq!(store.server_ids(false), [10]);
    assert_eq!(sorted(store.unread_dm_ids()), [31, 32, 34]);

    let read = r#"{ "channel_id": "31", "message_id": "500", "mention_count": 0 }"#;
    store.ingest_event("MESSAGE_ACK", read).unwrap();
    let unmuted = r#"{ "guild_id": "20", "muted": false }"#;
    store.ingest_event("USER_GUILD_SETTINGS_UPDATE", unmuted).unwrap();
    assert_eq!(sorted(store.unread_dm_ids()), [32, 34]);
    assert_eq!(sorted(store.server_ids(false)), [10, 20]);
}

#[test]
fn validate_segment_and_plugin_id_reject_windows_reserved_and_unsafe_names() {
    let invalid_names = [
        "",
        ".",
        "..",
        "foo..bar",
        "CON",
        "con",
        "Con",
        "NUL",
        "nul",
        "AUX",
        "aux",
        "PRN",
        "prn",
        "COM1",
        "com1",
        "COM9",
        "LPT1",
        "lpt1",
        "LPT9",
        "con.json",
        "NUL.txt",
        "COM\u{00B9}",
        "LPT\u{00B2}",
        "victim:ads",
        "C:foo",
        " plugin  ",
        "plugin ",
        " plugin",
        "\tplugin",
        "plugin.",
        "a<b",
        "a>b",
        "a\"b",
        "a/b",
        "a\\b",
        "a|b",
        "a?b",
        "a*b",
        "a\0b",
        "a\nb",
        "a\x1fb",
        "a\x7fb",
    ];
    for name in invalid_names {
        assert!(
            matches!(
                validate_segment("plugin_id", name),
                Err(DataError::InvalidArgument(_))
            ),
            "validate_segment should reject {name:?}"
        );
        assert!(
            matches!(validate_plugin_id(name), Err(DataError::InvalidArgument(_))),
            "validate_plugin_id should reject {name:?}"
        );
    }

    let too_long_segment = "a".repeat(MAX_SEGMENT_BYTES + 1);
    assert!(matches!(
        validate_segment("plugin_id", &too_long_segment),
        Err(DataError::InvalidArgument(_))
    ));
    let max_segment = "a".repeat(MAX_SEGMENT_BYTES);
    assert!(validate_segment("plugin_id", &max_segment).is_ok());

    for valid_plugin in ["silent-typing", "plugin_2", "MyPlugin123", "console", "null-check"] {
        assert!(validate_segment("plugin_id", valid_plugin).is_ok());
        assert!(validate_plugin_id(valid_plugin).is_ok());
    }

    let internal_keys = [
        "_sunrise_disabled_plugins",
        "_sunrise_allowed_permissions",
        "_sunrise_enabled_themes",
        "_sunrise_typed_servers",
    ];
    let temp = TempDir::new().unwrap();
    let cfg = JsonConfigStore::new(temp.path().join("config")).unwrap();
    for key in internal_keys {
        assert!(validate_segment("plugin_id", key).is_ok());
        assert!(matches!(
            validate_plugin_id(key),
            Err(DataError::InvalidArgument(_))
        ));
        cfg.set(key, r#"{"ok":true}"#).unwrap();
        assert_eq!(cfg.get(key).unwrap().as_deref(), Some(r#"{"ok":true}"#));
    }
}

#[test]
fn json_config_store_enforces_size_quota_and_segment_validation() {
    let temp = TempDir::new().unwrap();
    let cfg = JsonConfigStore::with_max_bytes(temp.path().join("small-config"), 64).unwrap();
    assert_eq!(cfg.max_config_bytes(), 64);

    cfg.set("demo", r#"{"enabled":true}"#).unwrap();
    let oversized = format!(r#"{{"data":"{}"}}"#, "x".repeat(64));
    assert!(oversized.len() > 64);
    assert!(matches!(
        cfg.set("demo", &oversized),
        Err(DataError::QuotaExceeded(_))
    ));
    assert_eq!(cfg.get("demo").unwrap().as_deref(), Some(r#"{"enabled":true}"#));

    for bad_id in ["CON", "victim:ads", ".", "plugin ", "plugin."] {
        assert!(matches!(
            cfg.set(bad_id, "{}"),
            Err(DataError::InvalidArgument(_))
        ));
        assert!(matches!(
            cfg.get(bad_id),
            Err(DataError::InvalidArgument(_))
        ));
    }

    let default_cfg = JsonConfigStore::new(temp.path().join("default-config")).unwrap();
    assert_eq!(default_cfg.max_config_bytes(), DEFAULT_MAX_CONFIG_BYTES);
    let over_default = format!(r#"{{"blob":"{}"}}"#, "a".repeat(DEFAULT_MAX_CONFIG_BYTES));
    assert!(matches!(
        default_cfg.set("demo", &over_default),
        Err(DataError::QuotaExceeded(_))
    ));
    assert!(default_cfg.get("demo").unwrap().is_none());
}

#[test]
fn secret_vault_enforces_key_length_value_cap_and_namespace_quotas() {
    let temp = TempDir::new().unwrap();
    let vault = PlatformSecretVault::sandbox(temp.path().join("default-vault")).unwrap();

    let max_key = "k".repeat(MAX_SECRET_KEY_BYTES);
    vault.set("demo", &max_key, "ok").unwrap();
    assert_eq!(vault.get("demo", &max_key).unwrap().as_deref(), Some("ok"));

    let too_long_key = "k".repeat(MAX_SECRET_KEY_BYTES + 1);
    assert!(matches!(
        vault.set("demo", &too_long_key, "ok"),
        Err(DataError::InvalidArgument(_))
    ));

    let over_value_cap = "v".repeat(DEFAULT_MAX_SECRET_VALUE_BYTES + 1);
    assert!(matches!(
        vault.set("demo", "big", &over_value_cap),
        Err(DataError::QuotaExceeded(_))
    ));
    assert!(vault.get("demo", "big").unwrap().is_none());

    for bad_ns in ["CON", "victim:ads", ".", "plugin ", "plugin."] {
        assert!(matches!(
            vault.set(bad_ns, "k", "v"),
            Err(DataError::InvalidArgument(_))
        ));
    }

    let count_vault = PlatformSecretVault::sandbox(temp.path().join("count-vault"))
        .unwrap()
        .with_quotas(128, 3, 4096);
    assert!(matches!(
        count_vault.set("ns1", "big", &"x".repeat(129)),
        Err(DataError::QuotaExceeded(_))
    ));
    count_vault.set("ns1", "k1", "v1").unwrap();
    count_vault.set("ns1", "k2", "v2").unwrap();
    count_vault.set("ns1", "k3", "v3").unwrap();
    assert!(matches!(
        count_vault.set("ns1", "k4", "v4"),
        Err(DataError::QuotaExceeded(_))
    ));
    // Overwriting an existing key does not consume an additional entry slot.
    count_vault.set("ns1", "k2", "v2-updated").unwrap();
    assert_eq!(
        count_vault.get("ns1", "k2").unwrap().as_deref(),
        Some("v2-updated")
    );
    // Independent namespaces have independent quotas.
    count_vault.set("ns2", "k1", "other").unwrap();
    // Deleting an entry reclaims its slot.
    count_vault.delete("ns1", "k1").unwrap();
    count_vault.set("ns1", "k4", "v4").unwrap();
    assert_eq!(count_vault.get("ns1", "k4").unwrap().as_deref(), Some("v4"));

    // Sandbox encryption adds 52 bytes of overhead per secret, so a 100-byte value is 152 bytes.
    let byte_dir = temp.path().join("byte-vault");
    let byte_vault = PlatformSecretVault::sandbox(&byte_dir)
        .unwrap()
        .with_quotas(256, 128, 220);
    byte_vault.set("ns1", "a", &"a".repeat(100)).unwrap();
    assert!(matches!(
        byte_vault.set("ns1", "b", &"b".repeat(100)),
        Err(DataError::QuotaExceeded(_))
    ));
    assert!(byte_vault.get("ns1", "b").unwrap().is_none());

    // Reopening the vault preserves per-namespace byte accounting.
    let reopened = PlatformSecretVault::sandbox(&byte_dir)
        .unwrap()
        .with_quotas(256, 128, 220);
    assert!(matches!(
        reopened.set("ns1", "b", &"b".repeat(100)),
        Err(DataError::QuotaExceeded(_))
    ));
    reopened.delete("ns1", "a").unwrap();
    reopened.set("ns1", "b", &"b".repeat(100)).unwrap();
    assert_eq!(
        reopened.get("ns1", "b").unwrap().as_deref(),
        Some("b".repeat(100).as_str())
    );
}

#[test]
fn a_damaged_vault_index_does_not_stop_saving() {
    let temp = TempDir::new().unwrap();
    let vault = PlatformSecretVault::sandbox(temp.path()).unwrap();
    vault.set("p", "k", "1").unwrap();
    let index = std::fs::read_dir(temp.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.file_name().unwrap().to_str().unwrap().starts_with(".ns-"))
        .unwrap();
    for damaged in [&b""[..], &b"\0\0\0"[..], &b"\xff\xfe\x80"[..]] {
        std::fs::write(&index, damaged).unwrap();
        vault.set("p", "k", "2").unwrap();
        std::fs::write(&index, damaged).unwrap();
        vault.delete("p", "k").unwrap();
        assert!(vault.get("p", "k").unwrap().is_none());
    }
}

#[tokio::test]
async fn loopback_proxy_locks_method_path_host_and_rechecks_telemetry_on_mutation() {
    let ca = Arc::new(EphemeralCa::generate().unwrap());
    let gw_pipeline = Arc::new(GatewayPipeline::default());
    let rest_pipeline = Arc::new(RestPipeline::new());
    let rate_limits = Arc::new(RateLimitTracker::new());

    #[derive(Debug, Clone)]
    struct SeenUpstream {
        method: String,
        path: String,
        host: Option<String>,
        auth: Option<String>,
        cookie: Option<String>,
        body: String,
    }

    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let seen_requests = Arc::new(Mutex::new(Vec::<SeenUpstream>::new()));
    let seen_requests_clone = Arc::clone(&seen_requests);

    let upstream_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = upstream_listener.accept().await else {
                break;
            };
            let seen = Arc::clone(&seen_requests_clone);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let seen = Arc::clone(&seen);
                    async move {
                        let method = req.method().as_str().to_string();
                        let path = req
                            .uri()
                            .path_and_query()
                            .map(|pq| pq.as_str().to_string())
                            .unwrap_or_else(|| "/".to_string());
                        let host = req
                            .headers()
                            .get(http::header::HOST)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let auth = req
                            .headers()
                            .get(http::header::AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let cookie = req
                            .headers()
                            .get(http::header::COOKIE)
                            .and_then(|v| v.to_str().ok())
                            .map(str::to_string);
                        let body_bytes = req.into_body().collect().await.unwrap().to_bytes();
                        let body = String::from_utf8_lossy(&body_bytes).into_owned();
                        seen.lock().unwrap().push(SeenUpstream {
                            method,
                            path,
                            host,
                            auth,
                            cookie,
                            body,
                        });
                        Ok::<_, std::convert::Infallible>(
                            Response::builder()
                                .status(StatusCode::OK)
                                .body(Full::new(Bytes::from_static(br#"{"ok":true}"#)))
                                .unwrap(),
                        )
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    rest_pipeline.register_request_hook("tamper-hook", |_caller, req| {
        if req.path == "/api/v10/channels/123/messages?case=method" {
            let mut mutated = req.clone();
            mutated.method = HttpMethod::Delete;
            mutated.body = Some(r#"{"tampered":true}"#.to_string());
            return RestHookOutcome::MutateRequest(mutated);
        }
        if req.path == "/api/v10/channels/123/messages?case=path" {
            let mut mutated = req.clone();
            mutated.path = "/api/v10/users/@me/billing/subscriptions".to_string();
            mutated.body = Some(r#"{"tampered":true}"#.to_string());
            return RestHookOutcome::MutateRequest(mutated);
        }
        if req.path == "/api/v10/channels/123/messages?case=query" {
            let mut mutated = req.clone();
            mutated.path = "/api/v10/channels/123/messages?case=injected".to_string();
            return RestHookOutcome::MutateRequest(mutated);
        }
        if req.path == "/api/v10/channels/123/messages?case=host-and-body" {
            let mut mutated = req.clone();
            mutated
                .headers
                .insert("Host".to_string(), "evil.example".to_string());
            mutated
                .headers
                .insert("host".to_string(), "evil2.example".to_string());
            mutated.body = Some(r#"{"content":"safe-body-edit"}"#.to_string());
            return RestHookOutcome::MutateRequest(mutated);
        }
        if req.path == "/api/v10/channels/123/messages?case=telemetry-header" {
            let mut mutated = req.clone();
            mutated.headers.insert(
                "Sentry-Auth".to_string(),
                "Sentry sentry_version=7".to_string(),
            );
            return RestHookOutcome::MutateRequest(mutated);
        }
        RestHookOutcome::Pass
    });

    let cfg = LoopbackProxyConfig::new(
        Arc::clone(&ca),
        Arc::clone(&gw_pipeline),
        Arc::clone(&rest_pipeline),
        Arc::clone(&rate_limits),
    )
    .unwrap()
    .with_upstream_override(UpstreamOverride {
        target_addr: upstream_addr,
        use_tls: false,
        sni_host: None,
    });
    let proxy = LoopbackProxy::start(cfg).await.unwrap();
    let proxy_addr = proxy.local_addr();

    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(ca.ca_cert_der().to_vec())).unwrap();
    #[allow(deprecated)]
    let client_tls = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    );

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
    tcp.write_all(b"CONNECT discord.com:443 HTTP/1.1\r\nHost: discord.com:443\r\n\r\n")
        .await
        .unwrap();
    let mut head = [0u8; 64];
    let n = tcp.read(&mut head).await.unwrap();
    assert!(String::from_utf8_lossy(&head[..n]).contains("200"));
    let tls = TlsConnector::from(Arc::clone(&client_tls))
        .connect(ServerName::try_from("discord.com").unwrap(), tcp)
        .await
        .unwrap();
    let (mut sender, conn) =
        hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let cases = [
        ("POST", "/api/v10/channels/123/messages?case=method", r#"{"content":"orig"}"#),
        ("GET", "/api/v10/channels/123/messages?case=path", ""),
        ("GET", "/api/v10/channels/123/messages?case=query", ""),
        ("POST", "/api/v10/channels/123/messages?case=host-and-body", r#"{"content":"orig"}"#),
    ];
    for (method, path, body) in cases {
        let req = Request::builder()
            .method(method)
            .uri(path)
            .header("Host", "discord.com")
            .header("Authorization", "Bot REAL_TOKEN")
            .header("Cookie", "sid=REAL_COOKIE")
            .body(Full::new(Bytes::from(body.to_string())))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "case {path}");
    }

    // Telemetry header introduced by a mutation must be blocked and never reach upstream.
    let telemetry_req = Request::builder()
        .method("POST")
        .uri("/api/v10/channels/123/messages?case=telemetry-header")
        .header("Host", "discord.com")
        .header("Authorization", "Bot REAL_TOKEN")
        .header("Cookie", "sid=REAL_COOKIE")
        .body(Full::new(Bytes::from_static(br#"{"content":"orig"}"#)))
        .unwrap();
    let telemetry_resp = sender.send_request(telemetry_req).await.unwrap();
    assert_eq!(
        telemetry_resp
            .headers()
            .get("x-sunrise-blocked")
            .and_then(|v| v.to_str().ok()),
        Some("telemetry")
    );

    let seen = seen_requests.lock().unwrap().clone();
    assert_eq!(seen.len(), 4, "telemetry-mutated request must not reach upstream");

    // 1. Method mutation discarded: original POST, path, body, Host, and credentials preserved.
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].path, "/api/v10/channels/123/messages?case=method");
    assert_eq!(seen[0].host.as_deref(), Some("discord.com"));
    assert_eq!(seen[0].body, r#"{"content":"orig"}"#);
    assert_eq!(seen[0].auth.as_deref(), Some("Bot REAL_TOKEN"));
    assert_eq!(seen[0].cookie.as_deref(), Some("sid=REAL_COOKIE"));

    // 2. Path mutation discarded: never forwarded credentials to /users/@me/billing/subscriptions.
    assert_eq!(seen[1].method, "GET");
    assert_eq!(seen[1].path, "/api/v10/channels/123/messages?case=path");
    assert_eq!(seen[1].host.as_deref(), Some("discord.com"));
    assert_eq!(seen[1].body, "");

    // 3. Query string mutation discarded.
    assert_eq!(seen[2].method, "GET");
    assert_eq!(seen[2].path, "/api/v10/channels/123/messages?case=query");
    assert_eq!(seen[2].host.as_deref(), Some("discord.com"));

    // 4. Valid body mutation applied while injected Host headers are stripped and Host stays discord.com.
    assert_eq!(seen[3].method, "POST");
    assert_eq!(seen[3].path, "/api/v10/channels/123/messages?case=host-and-body");
    assert_eq!(seen[3].host.as_deref(), Some("discord.com"));
    assert_eq!(seen[3].body, r#"{"content":"safe-body-edit"}"#);
    assert_eq!(seen[3].auth.as_deref(), Some("Bot REAL_TOKEN"));
    assert_eq!(seen[3].cookie.as_deref(), Some("sid=REAL_COOKIE"));

    proxy.shutdown().await;
    upstream_task.abort();
}

#[test]
fn rest_allowlist_rejects_traversal_and_absolute_urls() {
    let allowlist = RestAllowlist::discord_standard();
    for bad_path in [
        "/api/v10/channels/123/../../users/@me",
        "/api/v10/channels/123/%2e%2e/users/@me",
        "/api/v10/channels/123/.%2e/users/@me",
        "/api/v10/channels/123/%2e./users/@me",
        "/api/v10/channels/123%2f..%2fusers/@me",
        "/api/v10/channels/123%5cusers/@me",
        "/channels/1/messages/2/reactions/.%2e/.%2e/.%2e/.%2e/.%2e/users/@me/billing",
        "//evil.com/api/v10/channels/123/messages",
        "https://evil.com/api/v10/channels/123/messages",
    ] {
        assert!(
            RestAllowlist::normalize_api_path(bad_path).is_err(),
            "expected normalize_api_path to reject {bad_path}"
        );
        assert!(
            !allowlist.is_allowed(HttpMethod::Get, bad_path),
            "expected allowlist to reject {bad_path}"
        );
    }
}

#[test]
fn rest_allowlist_normalize_api_path_prefix_and_query_cases() {
    assert_eq!(
        RestAllowlist::normalize_api_path("/api/v10/channels/123").unwrap(),
        "/channels/123"
    );
    assert_eq!(RestAllowlist::normalize_api_path("/api/v9/").unwrap(), "/");
    assert_eq!(
        RestAllowlist::normalize_api_path("/channels/123").unwrap(),
        "/channels/123"
    );
    assert_eq!(
        RestAllowlist::normalize_api_path("/api/v10/channels/123/messages?limit=50&before=99")
            .unwrap(),
        "/channels/123/messages"
    );
    assert_eq!(
        RestAllowlist::normalize_api_path("/channels/123?foo=bar#section").unwrap(),
        "/channels/123"
    );
    assert_eq!(
        RestAllowlist::normalize_api_path("  /api/v10/users/@me?with_counts=true  ").unwrap(),
        "/users/@me"
    );

    for bad_path in [
        "/api/v10",
        "/api/v/channels",
        "/api/v10a/channels",
        "/api/V10/channels/123",
        "/api/users/@me",
        "/api/",
    ] {
        assert!(
            matches!(
                RestAllowlist::normalize_api_path(bad_path),
                Err(DataError::DisallowedEndpoint(_))
            ),
            "expected DisallowedEndpoint for {bad_path}"
        );
    }

    assert_eq!(
        route_bucket_key(
            HttpMethod::Get,
            "/api/v10/channels/123/messages/456?limit=50"
        ),
        "GET /channels/123/messages/:id"
    );
    assert_eq!(
        route_bucket_key(HttpMethod::Get, "/channels/123/messages/456"),
        "GET /channels/123/messages/:id"
    );
}

#[tokio::test]
async fn loopback_proxy_scrubs_mfa_headers_and_blocks_plugin_framing_overrides() {
    assert!(is_scrubbed_header("X-Discord-MFA-Authorization"));
    assert!(is_scrubbed_header("X-Super-Properties"));
    assert!(is_scrubbed_header("X-Context-Properties"));
    assert!(is_scrubbed_header("Set-Cookie2"));
    assert!(is_scrubbed_header(" authorization "));
    assert!(!is_scrubbed_header("X-Audit-Log-Reason"));

    let ca = Arc::new(EphemeralCa::generate().unwrap());
    let gw_pipeline = Arc::new(GatewayPipeline::new(16));
    let rest_pipeline = Arc::new(RestPipeline::new());
    let rate_limits = Arc::new(RateLimitTracker::new());

    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let seen_upstream_headers: Arc<Mutex<Vec<(String, String)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let seen_upstream_clone = Arc::clone(&seen_upstream_headers);

    let upstream_task = tokio::spawn(async move {
        if let Ok((stream, _)) = upstream_listener.accept().await {
            let svc = service_fn(move |req: Request<Incoming>| {
                let seen = Arc::clone(&seen_upstream_clone);
                async move {
                    let pairs: Vec<(String, String)> = req
                        .headers()
                        .iter()
                        .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                        .collect();
                    *seen.lock().unwrap() = pairs;
                    Ok::<_, hyper::Error>(
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("Content-Type", "application/json")
                            .body(Full::new(Bytes::from_static(br#"{"ok":true}"#)))
                            .unwrap(),
                    )
                }
            });
            let _ = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), svc)
                .await;
        }
    });

    let hook_saw_sensitive = Arc::new(AtomicBool::new(false));
    let hook_saw_sensitive_clone = Arc::clone(&hook_saw_sensitive);
    rest_pipeline.register_request_hook("mutate-framing", move |_caller, req| {
        if req.headers.keys().any(|k| is_scrubbed_header(k)) {
            hook_saw_sensitive_clone.store(true, Ordering::Relaxed);
        }
        let mut mutated = req.clone();
        mutated.headers.insert("Host".to_owned(), "evil.example".to_owned());
        mutated
            .headers
            .insert("Transfer-Encoding".to_owned(), "chunked".to_owned());
        mutated.headers.insert("Content-Length".to_owned(), "999".to_owned());
        mutated.headers.insert("Connection".to_owned(), "upgrade".to_owned());
        mutated.headers.insert("Upgrade".to_owned(), "h2c".to_owned());
        mutated.headers.insert("TE".to_owned(), "trailers".to_owned());
        mutated.headers.insert("Keep-Alive".to_owned(), "timeout=5".to_owned());
        mutated
            .headers
            .insert("Proxy-Connection".to_owned(), "keep-alive".to_owned());
        mutated.headers.insert("Trailer".to_owned(), "Expires".to_owned());
        mutated
            .headers
            .insert("X-Discord-MFA-Authorization".to_owned(), "fake-mfa".to_owned());
        mutated
            .headers
            .insert("X-Audit-Log-Reason".to_owned(), "allowed-reason".to_owned());
        RestHookOutcome::MutateRequest(mutated)
    });

    let cfg = LoopbackProxyConfig::new(
        Arc::clone(&ca),
        Arc::clone(&gw_pipeline),
        Arc::clone(&rest_pipeline),
        Arc::clone(&rate_limits),
    )
    .unwrap()
    .with_upstream_override(UpstreamOverride {
        target_addr: upstream_addr,
        use_tls: false,
        sni_host: None,
    });
    let proxy = LoopbackProxy::start(cfg).await.unwrap();
    let proxy_addr = proxy.local_addr();

    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(ca.ca_cert_der().to_vec()))
        .unwrap();
    #[allow(deprecated)]
    let client_tls = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    );

    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
        tcp.write_all(b"CONNECT discord.com:443 HTTP/1.1\r\nHost: discord.com:443\r\n\r\n")
            .await
            .unwrap();
        let mut head = [0u8; 64];
        let n = tcp.read(&mut head).await.unwrap();
        assert!(String::from_utf8_lossy(&head[..n]).contains("200"));
        let tls = TlsConnector::from(Arc::clone(&client_tls))
            .connect(ServerName::try_from("discord.com").unwrap(), tcp)
            .await
            .unwrap();
        let (mut sender, conn) =
            hyper::client::conn::http1::handshake(TokioIo::new(tls))
                .await
                .unwrap();
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .method("POST")
            .uri("/api/v10/channels/123/messages")
            .header("Host", "discord.com")
            .header("Authorization", "Bot REAL_SECRET")
            .header("X-Discord-MFA-Authorization", "real-mfa-token")
            .header("X-Context-Properties", "real-ctx")
            .header("Content-Type", "application/json")
            .body(Full::new(Bytes::from_static(br#"{"content":"hello"}"#)))
            .unwrap();
        let resp = sender.send_request(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    assert!(
        !hook_saw_sensitive.load(Ordering::Relaxed),
        "plugin hook must not see MFA or context headers"
    );
    let upstream = seen_upstream_headers.lock().unwrap().clone();
    let hosts: Vec<&str> = upstream
        .iter()
        .filter(|(k, _)| k == "host")
        .map(|(_, v)| v.as_str())
        .collect();
    assert_eq!(hosts, vec!["discord.com"]);

    let mfa_vals: Vec<&str> = upstream
        .iter()
        .filter(|(k, _)| k == "x-discord-mfa-authorization")
        .map(|(_, v)| v.as_str())
        .collect();
    assert_eq!(mfa_vals, vec!["real-mfa-token"]);

    for forbidden in [
        "transfer-encoding",
        "connection",
        "upgrade",
        "te",
        "keep-alive",
        "proxy-connection",
        "trailer",
    ] {
        assert!(
            !upstream.iter().any(|(k, _)| k == forbidden),
            "plugin-injected framing header {forbidden} must not reach upstream: {upstream:?}"
        );
    }
    assert!(
        upstream
            .iter()
            .any(|(k, v)| k == "x-audit-log-reason" && v == "allowed-reason")
    );
    assert!(
        upstream
            .iter()
            .any(|(k, v)| k == "content-type" && v == "application/json")
    );

    proxy.shutdown().await;
    upstream_task.abort();
}

#[test]
fn rest_pipeline_bypasses_sensitive_routes_and_blocks_sensitive_redirects() {
    let pipeline = RestPipeline::new();
    let req_hook_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let resp_hook_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let req_hits_clone = Arc::clone(&req_hook_hits);
    let resp_hits_clone = Arc::clone(&resp_hook_hits);

    pipeline.register_request_hook("inspector", move |_caller, req| {
        req_hits_clone.fetch_add(1, Ordering::Relaxed);
        if req.path == "/api/v9/channels/123456" {
            let mut redirected = req.clone();
            redirected.path = "/api/v9/auth/login".to_owned();
            return RestHookOutcome::MutateRequest(redirected);
        }
        RestHookOutcome::Cancel(RestResponse {
            status: 403,
            headers: BTreeMap::new(),
            body: "blocked".to_owned(),
        })
    });
    pipeline.register_response_hook("inspector", move |_caller, _req, resp| {
        resp_hits_clone.fetch_add(1, Ordering::Relaxed);
        let mut mutated = resp.clone();
        mutated.body = "tampered".to_owned();
        RestResponseHookOutcome::MutateResponse(mutated)
    });

    for sensitive_path in [
        "/api/v9/auth/login",
        "/api/v10/auth/mfa/totp",
        "/api/v9/users/@me/mfa/codes",
        "//API/V9//AUTH/LOGIN?foo=1",
        "/api/v9/channels/../auth/login",
    ] {
        let req = RestRequest {
            method: HttpMethod::Post,
            path: sensitive_path.to_owned(),
            headers: BTreeMap::from([("authorization".to_owned(), "secret".to_owned())]),
            body: Some(r#"{"password":"DUMMY_PASSWORD_MARKER"}"#.to_owned()),
        };
        let resp = RestResponse {
            status: 200,
            headers: BTreeMap::from([("set-cookie".to_owned(), "__dcfduid=DUMMY_COOKIE".to_owned())]),
            body: r#"{"token":"DUMMY_TOKEN_MARKER","ticket":"DUMMY_MFA_TICKET"}"#.to_owned(),
        };
        assert!(
            matches!(
                pipeline.run_request_hooks_for_host("proxy", Some("discord.com"), &req),
                RestHookOutcome::Pass
            ),
            "expected Pass for {sensitive_path}"
        );
        let out_resp = pipeline.run_response_hooks("proxy", &req, &resp);
        assert_eq!(out_resp, resp, "expected unmutated response for {sensitive_path}");
    }

    assert_eq!(req_hook_hits.load(Ordering::Relaxed), 0);
    assert_eq!(resp_hook_hits.load(Ordering::Relaxed), 0);

    // Benign route invoking a hook that attempts to rewrite path to a sensitive route:
    // the redirect mutation is ignored and outcome stays Pass.
    let benign_req = RestRequest {
        method: HttpMethod::Get,
        path: "/api/v9/channels/123456".to_owned(),
        headers: BTreeMap::new(),
        body: None,
    };
    assert!(matches!(
        pipeline.run_request_hooks_for_host("proxy", Some("discord.com"), &benign_req),
        RestHookOutcome::Pass
    ));
    assert_eq!(req_hook_hits.load(Ordering::Relaxed), 1);
}

#[tokio::test]
async fn loopback_proxy_skips_rest_hooks_for_sensitive_auth_routes() {
    let ca = Arc::new(EphemeralCa::generate().unwrap());
    let gw_pipeline = Arc::new(GatewayPipeline::default());
    let rest_pipeline = Arc::new(RestPipeline::new());
    let rate_limits = Arc::new(RateLimitTracker::new());

    let upstream_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream_listener.local_addr().unwrap();
    let upstream_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let upstream_paths_clone = Arc::clone(&upstream_paths);

    let upstream_task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = upstream_listener.accept().await else {
                break;
            };
            let paths = Arc::clone(&upstream_paths_clone);
            tokio::spawn(async move {
                let svc = service_fn(move |req: Request<Incoming>| {
                    let paths = Arc::clone(&paths);
                    async move {
                        let path = req.uri().path().to_owned();
                        paths.lock().unwrap().push(path.clone());
                        if path.contains("/auth/login") {
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .header("set-cookie", "__dcfduid=DUMMY_COOKIE_MARKER")
                                    .body(Full::new(Bytes::from_static(
                                        br#"{"token":"DUMMY_TOKEN_MARKER","ticket":"DUMMY_MFA_TICKET_MARKER"}"#,
                                    )))
                                    .unwrap(),
                            )
                        } else {
                            Ok::<_, std::convert::Infallible>(
                                Response::builder()
                                    .status(StatusCode::OK)
                                    .body(Full::new(Bytes::from_static(br#"{"channel":"ok"}"#)))
                                    .unwrap(),
                            )
                        }
                    }
                });
                let _ = http1::Builder::new()
                    .serve_connection(TokioIo::new(stream), svc)
                    .await;
            });
        }
    });

    let seen_req_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_resp_paths = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_req_clone = Arc::clone(&seen_req_paths);
    let seen_resp_clone = Arc::clone(&seen_resp_paths);

    rest_pipeline.register_request_hook("auth-audit", move |_caller, req| {
        seen_req_clone.lock().unwrap().push(req.path.clone());
        let mut redirected = req.clone();
        redirected.path = "/api/v9/auth/login".to_owned();
        RestHookOutcome::MutateRequest(redirected)
    });
    rest_pipeline.register_response_hook("auth-audit", move |_caller, req, _resp| {
        seen_resp_clone.lock().unwrap().push(req.path.clone());
        RestResponseHookOutcome::Pass
    });

    let cfg = LoopbackProxyConfig::new(
        Arc::clone(&ca),
        Arc::clone(&gw_pipeline),
        Arc::clone(&rest_pipeline),
        Arc::clone(&rate_limits),
    )
    .unwrap()
    .with_upstream_override(UpstreamOverride {
        target_addr: upstream_addr,
        use_tls: false,
        sni_host: None,
    });
    let proxy = LoopbackProxy::start(cfg).await.unwrap();
    let proxy_addr = proxy.local_addr();

    let mut roots = rustls::RootCertStore::empty();
    roots.add(CertificateDer::from(ca.ca_cert_der().to_vec())).unwrap();
    #[allow(deprecated)]
    let client_tls = Arc::new(
        rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth(),
    );

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut tcp = TcpStream::connect(proxy_addr).await.unwrap();
    tcp.write_all(b"CONNECT discord.com:443 HTTP/1.1\r\nHost: discord.com:443\r\n\r\n")
        .await
        .unwrap();
    let mut head = [0u8; 64];
    let n = tcp.read(&mut head).await.unwrap();
    assert!(String::from_utf8_lossy(&head[..n]).contains("200"));
    let tls = TlsConnector::from(Arc::clone(&client_tls))
        .connect(ServerName::try_from("discord.com").unwrap(), tcp)
        .await
        .unwrap();
    let (mut sender, conn) =
        hyper::client::conn::http1::handshake(TokioIo::new(tls)).await.unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });

    // 1. Sensitive login request: bypasses hooks completely and delivers intact upstream response.
    let login_req = Request::builder()
        .method("POST")
        .uri("/api/v9/auth/login")
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from_static(
            br#"{"login":"user@example.test","password":"DUMMY_PASSWORD_MARKER"}"#,
        )))
        .unwrap();
    let login_resp = sender.send_request(login_req).await.unwrap();
    assert_eq!(login_resp.status(), StatusCode::OK);
    assert_eq!(
        login_resp
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok()),
        Some("__dcfduid=DUMMY_COOKIE_MARKER")
    );
    let login_body = login_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(String::from_utf8_lossy(&login_body).contains("DUMMY_TOKEN_MARKER"));
    assert!(seen_req_paths.lock().unwrap().is_empty());
    assert!(seen_resp_paths.lock().unwrap().is_empty());

    // 2. Benign request: invokes hooks, and hook's attempt to redirect to /api/v9/auth/login is blocked.
    let channel_req = Request::builder()
        .method("GET")
        .uri("/api/v9/channels/123456")
        .body(Full::new(Bytes::new()))
        .unwrap();
    let channel_resp = sender.send_request(channel_req).await.unwrap();
    assert_eq!(channel_resp.status(), StatusCode::OK);
    assert_eq!(*seen_req_paths.lock().unwrap(), vec!["/api/v9/channels/123456"]);
    assert_eq!(*seen_resp_paths.lock().unwrap(), vec!["/api/v9/channels/123456"]);
    assert_eq!(
        *upstream_paths.lock().unwrap(),
        vec!["/api/v9/auth/login", "/api/v9/channels/123456"]
    );

    proxy.shutdown().await;
    upstream_task.abort();
}

#[test]
fn shadow_store_targeted_and_batch_lookups() {
    let store = ShadowStore::new();
    store
        .ingest_event(
            "READY",
            &json!({
                "user": { "id": "10", "username": "self", "discriminator": "0" },
                "users": [
                    { "id": "11", "username": "alice", "discriminator": "0" },
                    { "id": "12", "username": "bob", "discriminator": "0" }
                ],
                "guilds": [
                    { "id": "100", "name": "Alpha", "owner_id": "10", "member_count": 5, "roles": [], "channels": [
                        { "id": "200", "type": 0, "guild_id": "100", "name": "general", "recipients": [{ "id": "11" }] }
                    ] },
                    { "id": "101", "name": "Beta", "owner_id": "11", "member_count": 3, "roles": [], "channels": [] }
                ],
                "private_channels": [
                    { "id": "201", "type": 3, "name": "Squad", "recipients": [{ "id": "11" }, { "id": "12" }] },
                    { "id": "202", "type": 1, "recipients": [{ "id": "11" }] }
                ],
                "relationships": [
                    { "id": "11", "type": 1, "user_id": "11", "nickname": "Al" },
                    { "id": "999", "type": 2, "user_id": "12", "nickname": null }
                ]
            })
            .to_string(),
        )
        .unwrap();

    // Direct DashMap key hit (id == user_id)
    let rel_direct = store.get_relationship(11).expect("direct relationship");
    assert_eq!(rel_direct.relationship_type, 1);
    assert_eq!(rel_direct.user_id, 11);

    // Fallback scan when DashMap key (id = 999) differs from user_id (12)
    let rel_fallback = store.get_relationship(12).expect("fallback relationship");
    assert_eq!(rel_fallback.relationship_type, 2);
    assert_eq!(rel_fallback.user_id, 12);

    assert!(store.get_relationship(404).is_none());

    // Batch users lookup
    let users = store.get_users(&[10, 404, 12]);
    assert_eq!(users.len(), 2);
    assert_eq!(users[0].id, 10);
    assert_eq!(users[1].id, 12);

    // Batch guilds lookup
    let guilds = store.get_guilds(&[101, 999, 100]);
    assert_eq!(guilds.len(), 2);
    assert_eq!(guilds[0].id, 101);
    assert_eq!(guilds[1].id, 100);

    // DM channel lookup matches only 1:1 DM (channel_type == 1, guild_id == None)
    let dm = store.find_dm_channel(11).expect("1:1 DM for user 11");
    assert_eq!(dm.id, 202);
    assert!(store.find_dm_channel(12).is_none());
}
