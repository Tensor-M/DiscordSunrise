use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use parking_lot::Mutex;
use serde_json::json;
use sunrise_abi::{GatewayEventRef, GatewayInterceptOutcome, ShadowStoreReader};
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
