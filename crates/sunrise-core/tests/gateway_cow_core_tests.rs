use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::Mutex;
use serde_json::json;
use sunrise_abi::{
    GatewayEventRef, GatewayInterceptOutcome, PluginManifest, PluginPermission, ShadowStoreReader,
    StorageProvider,
};
use sunrise_core::{SunriseCoreSession, SunriseSessionConfig};
use sunrise_data::EventPredicate;

#[test]
fn borrowed_core_dispatch_handles_pass_chained_mutate_drop_delete_dedup_and_login_redaction() {
    let data_dir = tempfile::tempdir().unwrap();
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(data_dir.path())).unwrap();

    let seen_login = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
    let seen_login_clone = Arc::clone(&seen_login);
    session.bridge().gateway_pipeline().register_inbound_ref_fn(
        "login-observer",
        1,
        EventPredicate::for_events(["READY", "READY_SUPPLEMENTAL"]),
        move |ev| {
            seen_login_clone
                .lock()
                .push((ev.name.to_owned(), ev.payload_json.to_owned()));
            GatewayInterceptOutcome::Drop
        },
    );

    let delete_calls = Arc::new(AtomicUsize::new(0));
    let delete_calls_clone = Arc::clone(&delete_calls);
    session.bridge().gateway_pipeline().register_inbound_ref_fn(
        "drop-deletes",
        2,
        EventPredicate::for_events(["MESSAGE_DELETE", "MESSAGE_DELETE_BULK"]),
        move |_ev| {
            delete_calls_clone.fetch_add(1, Ordering::SeqCst);
            GatewayInterceptOutcome::Drop
        },
    );

    session.bridge().gateway_pipeline().register_inbound_ref_fn(
        "mutate-1",
        3,
        EventPredicate::for_events(["MESSAGE_CREATE"]),
        |ev| {
            if ev.payload_json.contains("rewrite-me") {
                GatewayInterceptOutcome::MutateJson(
                    ev.payload_json.replace("rewrite-me", "rewritten-step1"),
                )
            } else {
                GatewayInterceptOutcome::Pass
            }
        },
    );
    session.bridge().gateway_pipeline().register_inbound_ref_fn(
        "mutate-2",
        4,
        EventPredicate::for_events(["MESSAGE_CREATE"]),
        |ev| {
            if ev.payload_json.contains("rewritten-step1") {
                GatewayInterceptOutcome::MutateJson(
                    ev.payload_json.replace("rewritten-step1", "rewritten-final"),
                )
            } else {
                GatewayInterceptOutcome::Pass
            }
        },
    );

    // 1. Login redaction on borrowed path.
    let ready_json = json!({
        "user": { "id": "555", "username": "alice" },
        "token": "SECRET_TOKEN"
    })
    .to_string();
    let ready_out = session.process_gateway_event_ref(GatewayEventRef {
        name: "READY",
        domain_id: 0,
        payload_json: &ready_json,
        seq: Some(1),
        synthetic: false,
    });
    assert_eq!(ready_out, GatewayInterceptOutcome::Pass);
    assert_eq!(
        *seen_login.lock(),
        vec![("READY".to_owned(), "{}".to_owned())]
    );
    assert_eq!(session.bridge().shadow_store().current_user_id(), Some(555));

    // 2. Pass-through CHANNEL_CREATE and chained MutateJson MESSAGE_CREATE.
    let channel_json =
        json!({ "id": "400", "guild_id": "300", "type": 0, "name": "general" }).to_string();
    assert_eq!(
        session.process_gateway_event_ref(GatewayEventRef {
            name: "CHANNEL_CREATE",
            domain_id: 0,
            payload_json: &channel_json,
            seq: Some(2),
            synthetic: false,
        }),
        GatewayInterceptOutcome::Pass
    );

    let msg_json = json!({
        "id": "101", "channel_id": "400", "guild_id": "300", "type": 0,
        "content": "rewrite-me",
        "author": { "id": "99", "username": "friend" }, "attachments": [],
        "timestamp": "2026-12-20T12:00:00Z", "edited_timestamp": null
    })
    .to_string();
    let msg_out = session.process_gateway_event_ref(GatewayEventRef {
        name: "MESSAGE_CREATE",
        domain_id: 0,
        payload_json: &msg_json,
        seq: Some(3),
        synthetic: false,
    });
    assert!(matches!(msg_out, GatewayInterceptOutcome::MutateJson(_)));
    let stored_msg = session
        .bridge()
        .get_message(101)
        .expect("mutated message should be ingested into ShadowStore");
    assert_eq!(stored_msg.content, "rewritten-final");

    // 3. MESSAGE_DELETE dropped by hook still updates ShadowStore and deduplicates via told_deletes.
    let del_json = json!({ "id": "101", "channel_id": "400", "guild_id": "300" }).to_string();
    let del_ref = GatewayEventRef {
        name: "MESSAGE_DELETE",
        domain_id: 0,
        payload_json: &del_json,
        seq: Some(4),
        synthetic: false,
    };
    assert_eq!(
        session.process_gateway_event_ref(del_ref),
        GatewayInterceptOutcome::Drop
    );
    assert!(session.bridge().is_message_deleted(101));
    assert_eq!(delete_calls.load(Ordering::SeqCst), 1);

    // Duplicate MESSAGE_DELETE with same ID is deduplicated and returns Pass without re-invoking hooks.
    assert_eq!(
        session.process_gateway_event_ref(del_ref),
        GatewayInterceptOutcome::Pass
    );
    assert_eq!(delete_calls.load(Ordering::SeqCst), 1);

    // 4. MESSAGE_DELETE_BULK dropped by hook still marks messages deleted in ShadowStore.
    let msg2_json = json!({
        "id": "102", "channel_id": "400", "guild_id": "300", "type": 0,
        "content": "keep-me-then-bulk-delete",
        "author": { "id": "99", "username": "friend" }, "attachments": [],
        "timestamp": "2026-12-20T12:00:01Z", "edited_timestamp": null
    })
    .to_string();
    assert_eq!(
        session.process_gateway_event_ref(GatewayEventRef {
            name: "MESSAGE_CREATE",
            domain_id: 0,
            payload_json: &msg2_json,
            seq: Some(5),
            synthetic: false,
        }),
        GatewayInterceptOutcome::Pass
    );
    let bulk_json =
        json!({ "ids": ["102"], "channel_id": "400", "guild_id": "300" }).to_string();
    assert_eq!(
        session.process_gateway_event_ref(GatewayEventRef {
            name: "MESSAGE_DELETE_BULK",
            domain_id: 0,
            payload_json: &bulk_json,
            seq: Some(6),
            synthetic: false,
        }),
        GatewayInterceptOutcome::Drop
    );
    assert!(session.bridge().is_message_deleted(102));
    assert_eq!(delete_calls.load(Ordering::SeqCst), 2);
}

#[test]
fn gateway_dispatch_skips_loaded_drain_for_create_reactions_and_ack() {
    let data_dir = tempfile::tempdir().unwrap();
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(data_dir.path())).unwrap();

    let channel_json =
        json!({ "id": "400", "guild_id": "300", "type": 0, "name": "general" }).to_string();
    session.process_gateway_event_ref(GatewayEventRef {
        name: "CHANNEL_CREATE",
        domain_id: 0,
        payload_json: &channel_json,
        seq: Some(1),
        synthetic: false,
    });

    let queued_json = json!({
        "id": "9001",
        "channel_id": "400",
        "author": { "id": "99", "username": "friend" },
        "content": "queued history message",
        "timestamp": "2026-12-20T12:00:00Z",
        "edited_timestamp": null,
        "type": 0
    })
    .to_string();
    assert!(session.bridge().queue_loaded_message(&queued_json));

    let live_create = json!({
        "id": "9002",
        "channel_id": "400",
        "guild_id": "300",
        "author": { "id": "99", "username": "friend" },
        "content": "live message",
        "timestamp": "2026-12-20T12:00:01Z",
        "edited_timestamp": null,
        "type": 0
    })
    .to_string();
    let reaction_payload = json!({
        "user_id": "99",
        "channel_id": "400",
        "message_id": "9002",
        "guild_id": "300",
        "emoji": { "id": null, "name": "🔥" }
    })
    .to_string();
    let ack_payload = json!({
        "channel_id": "400",
        "message_id": "9002",
        "mention_count": 0
    })
    .to_string();

    for (seq, (name, payload)) in [
        ("MESSAGE_CREATE", live_create.as_str()),
        ("MESSAGE_REACTION_ADD", reaction_payload.as_str()),
        ("MESSAGE_REACTION_REMOVE", reaction_payload.as_str()),
        ("MESSAGE_ACK", ack_payload.as_str()),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            session.process_gateway_event_ref(GatewayEventRef {
                name,
                domain_id: 0,
                payload_json: payload,
                seq: Some((seq + 2) as u64),
                synthetic: false,
            }),
            GatewayInterceptOutcome::Pass
        );
        // None of these events may drain queued loaded messages on the gateway thread.
        assert!(
            session.bridge().shadow_store().get_message(9001).is_none(),
            "{name} must not drain queued loaded messages on the gateway thread"
        );
    }

    // Live MESSAGE_CREATE was still ingested normally.
    assert_eq!(
        session
            .bridge()
            .get_message(9002)
            .expect("live message must be ingested")
            .content,
        "live message"
    );

    // Explicit UI worker drain ingests the queued message with guild_id backfilled.
    let drained = session.bridge().take_loaded_messages();
    assert_eq!(drained.len(), 1);
    let stored = session
        .bridge()
        .get_message(9001)
        .expect("take_loaded_messages must ingest queued history");
    assert_eq!(stored.content, "queued history message");
    assert_eq!(stored.guild_id, Some(300));
}

#[test]
fn gateway_dispatch_flushes_loaded_messages_before_delete_and_update_hooks() {
    let data_dir = tempfile::tempdir().unwrap();
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(data_dir.path())).unwrap();

    let channel_json =
        json!({ "id": "400", "guild_id": "300", "type": 0, "name": "general" }).to_string();
    session.process_gateway_event_ref(GatewayEventRef {
        name: "CHANNEL_CREATE",
        domain_id: 0,
        payload_json: &channel_json,
        seq: Some(1),
        synthetic: false,
    });

    let observed = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let observed_clone = Arc::clone(&observed);
    let bridge = Arc::clone(session.bridge());
    session.bridge().gateway_pipeline().register_inbound_ref_fn(
        "inspect-before-mutation",
        1,
        EventPredicate::for_events(["MESSAGE_UPDATE", "MESSAGE_DELETE", "MESSAGE_DELETE_BULK"]),
        move |ev| {
            let val: serde_json::Value = serde_json::from_str(ev.payload_json).unwrap();
            let id = val
                .get("id")
                .and_then(|v| v.as_str())
                .or_else(|| val.get("ids").and_then(|v| v.get(0)).and_then(|v| v.as_str()))
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap();
            let content = bridge.get_message(id).map(|m| m.content);
            observed_clone
                .lock()
                .push((ev.name.to_owned(), content));
            GatewayInterceptOutcome::Pass
        },
    );

    let queue_msg = |id: &str, content: &str| {
        let payload = json!({
            "id": id,
            "channel_id": "400",
            "author": { "id": "99", "username": "friend" },
            "content": content,
            "timestamp": "2026-12-20T12:00:00Z",
            "edited_timestamp": null,
            "type": 0
        })
        .to_string();
        session.bridge().queue_loaded_message(&payload);
    };

    // 1. MESSAGE_UPDATE must flush queued history before hooks run.
    queue_msg("9101", "before edit");
    let update_json = json!({
        "id": "9101",
        "channel_id": "400",
        "content": "after edit",
        "edited_timestamp": "2026-12-20T12:05:00Z"
    })
    .to_string();
    session.process_gateway_event_ref(GatewayEventRef {
        name: "MESSAGE_UPDATE",
        domain_id: 0,
        payload_json: &update_json,
        seq: Some(2),
        synthetic: false,
    });
    assert_eq!(
        session.bridge().get_message(9101).unwrap().content,
        "after edit"
    );

    // 2. MESSAGE_DELETE must flush queued history before hooks run.
    queue_msg("9102", "before delete");
    let delete_json = json!({ "id": "9102", "channel_id": "400", "guild_id": "300" }).to_string();
    session.process_gateway_event_ref(GatewayEventRef {
        name: "MESSAGE_DELETE",
        domain_id: 0,
        payload_json: &delete_json,
        seq: Some(3),
        synthetic: false,
    });
    assert!(session.bridge().is_message_deleted(9102));

    // 3. MESSAGE_DELETE_BULK must flush queued history before hooks run.
    queue_msg("9103", "before bulk delete");
    let bulk_json =
        json!({ "ids": ["9103"], "channel_id": "400", "guild_id": "300" }).to_string();
    session.process_gateway_event_ref(GatewayEventRef {
        name: "MESSAGE_DELETE_BULK",
        domain_id: 0,
        payload_json: &bulk_json,
        seq: Some(4),
        synthetic: false,
    });
    assert!(session.bridge().is_message_deleted(9103));

    assert_eq!(
        *observed.lock(),
        vec![
            ("MESSAGE_UPDATE".to_owned(), Some("before edit".to_owned())),
            ("MESSAGE_DELETE".to_owned(), Some("before delete".to_owned())),
            (
                "MESSAGE_DELETE_BULK".to_owned(),
                Some("before bulk delete".to_owned())
            ),
        ]
    );
}

#[test]
fn a_plugin_finds_loaded_messages_that_still_wait_for_the_ui_worker() {
    const PLUGIN: &str = r#"globalThis.__sunrise_register({
        start(ctx) {
            for (const name of ["MESSAGE_CREATE", "MESSAGE_REACTION_ADD"]) {
                ctx.gateway.on(name, (event) => {
                    const { asked } = JSON.parse(JSON.parse(event).payload_json);
                    ctx.storage.set(name, ctx.store.getMessage(asked) ? "found" : "missing");
                });
            }
        }
    });"#;
    let data_dir = tempfile::tempdir().unwrap();
    let session =
        SunriseCoreSession::new(SunriseSessionConfig::headless(data_dir.path())).unwrap();
    let manifest = PluginManifest {
        id: "reader".to_owned(),
        name: "Reader".to_owned(),
        version: "1.0.0".to_owned(),
        description: String::new(),
        authors: Vec::new(),
        entry: "reader.js".to_owned(),
        builtin: true,
        is_wasm: false,
        permissions: PluginPermission::STORAGE_KV
            | PluginPermission::STORE_READ
            | PluginPermission::GATEWAY_LISTEN,
        subscribed_events: Vec::new(),
    };
    session.runtime().load_js_plugin(manifest, PLUGIN, "reader.js").unwrap();

    let message = |id: &str| {
        json!({
            "id": id, "channel_id": "400", "type": 0, "content": "hi",
            "author": { "id": "99", "username": "friend" },
            "timestamp": "2026-12-20T12:00:00Z", "edited_timestamp": null
        })
    };
    let mut created = message("9203");
    created["asked"] = "9201".into();
    let reaction = json!({
        "user_id": "99", "channel_id": "400", "message_id": "9202", "asked": "9202",
        "emoji": { "id": null, "name": "🔥" }
    });
    for (name, waiting, payload) in [
        ("MESSAGE_CREATE", "9201", created),
        ("MESSAGE_REACTION_ADD", "9202", reaction),
    ] {
        session.bridge().queue_loaded_message(&message(waiting).to_string());
        session.process_gateway_event_ref(GatewayEventRef {
            name,
            domain_id: 0,
            payload_json: &payload.to_string(),
            seq: None,
            synthetic: false,
        });
        let answer = session.bridge().kv_get("reader", name).unwrap();
        assert_eq!(answer.as_deref(), Some("found"), "{name}");
    }
    assert_eq!(session.bridge().take_loaded_messages().len(), 2);
}
