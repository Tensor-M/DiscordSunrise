//! READY and READY_SUPPLEMENTAL the way Discord's Windows app gets them, with made-up data.

use serde_json::{Value, json};
use sunrise_abi::{GatewayEvent, GatewayInterceptOutcome, HydrationLevel, ShadowStoreReader};
use sunrise_data::{EventPredicate, GatewayPipeline, ShadowStore};

fn ready() -> Value {
    json!({
        "v": 9,
        "session_id": "this-client",
        "analytics_token": "SECRET",
        "auth_session_id_hash": "SECRET",
        "sessions": [{ "session_id": "SECRET" }],
        "connected_accounts": [{ "access_token": "SECRET" }],
        "user_settings_proto": "SECRET",
        "user": {
            "id": "100", "username": "me", "discriminator": "0", "global_name": "Me",
            "email": "SECRET", "phone": "SECRET"
        },
        "users": [
            { "id": "101", "username": "friend", "discriminator": "0", "global_name": "Friend" }
        ],
        "guilds": [
            {
                "id": "200", "data_mode": "full", "member_count": 5,
                "properties": { "id": "200", "name": "First", "icon": "abc", "owner_id": "101", "features": ["NEWS"] },
                "roles": [
                    { "id": "300", "name": "Admin", "color": 1, "position": 1, "permissions": "8" },
                    { "id": "301", "name": "Old", "color": 1, "position": 2, "permissions": "0" }
                ],
                "channels": [
                    { "id": "400", "type": 0, "name": "general", "last_message_id": "900", "position": 0 },
                    { "id": "401", "type": 2, "name": "talk", "position": 1 }
                ],
                "threads": [], "emojis": [{ "id": "1" }], "stickers": []
            },
            {
                "id": "201", "data_mode": "full", "member_count": 2,
                "properties": { "id": "201", "name": "Second", "icon": null, "owner_id": "100", "features": [] },
                "roles": [], "channels": [{ "id": "410", "type": 0, "name": "other" }], "threads": []
            }
        ],
        "merged_members": [
            [{ "user_id": "100", "nick": "Boss", "roles": ["300"], "joined_at": "2026-01-01T00:00:00Z" }],
            [{ "user_id": "100", "nick": null, "roles": [] }]
        ],
        "private_channels": [{ "id": "500", "type": 1, "recipient_ids": ["101"], "last_message_id": "901" }],
        "relationships": [{ "id": "101", "user_id": "101", "type": 1, "nickname": null }],
        "read_state": {
            "version": 1, "partial": false,
            "entries": [
                { "id": "400", "last_message_id": "899", "mention_count": 2, "flags": 0 },
                { "id": "200", "read_state_type": 1, "last_acked_id": "7", "badge_count": 3 }
            ]
        },
        "user_guild_settings": { "version": 1, "partial": false, "entries": [{ "guild_id": "201", "muted": true }] }
    })
}

fn supplemental() -> Value {
    json!({
        "guilds": [
            { "id": "200", "voice_states": [{ "user_id": "101", "channel_id": "401", "session_id": "x" }] },
            { "id": "201", "voice_states": [] }
        ],
        "merged_members": [[{ "user_id": "101", "nick": "Pal", "roles": [] }], []],
        "lazy_private_channels": [{ "id": "501", "type": 3, "name": "group", "recipient_ids": ["101"] }],
        "merged_presences": {
            "friends": [{ "user_id": "101", "status": "idle", "client_status": { "mobile": "idle" }, "activities": [] }],
            "guilds": [[{ "user_id": "102", "status": "online", "client_status": { "desktop": "online" }, "activities": [] }], []]
        }
    })
}

fn logged_in() -> ShadowStore {
    let store = ShadowStore::new();
    store.ingest_event("READY", &ready().to_string()).unwrap();
    store.ingest_event("READY_SUPPLEMENTAL", &supplemental().to_string()).unwrap();
    store
}

#[test]
fn the_store_has_everything_after_a_login() {
    let store = logged_in();
    assert_eq!(store.current_user_id(), Some(100));
    assert_eq!(store.get_user(101).unwrap().global_name.as_deref(), Some("Friend"));

    let server = store.get_guild(200).unwrap();
    assert_eq!((server.name.as_str(), server.icon.as_deref()), ("First", Some("abc")));
    assert_eq!((server.owner_id, server.member_count, server.roles.len()), (101, 5, 2));
    assert_eq!(server.features, ["NEWS"]);
    let channel = store.get_channel(400).unwrap();
    assert_eq!((channel.guild_id, channel.name.as_deref()), (Some(200), Some("general")));
    assert!(store.get_channel(500).is_some() && store.get_channel(501).is_some());

    assert_eq!(store.get_member(200, 100).unwrap().nick.as_deref(), Some("Boss"));
    assert_eq!(store.get_member(201, 100).unwrap().nick, None);
    assert_eq!(store.get_member(200, 101).unwrap().nick.as_deref(), Some("Pal"));
    assert_eq!(store.get_relationships()[0].user_id, 101);
    assert_eq!(store.get_read_state(400).unwrap().mention_count, 2);
    assert!(store.get_read_state(200).is_none(), "this entry is about events, not a channel");
    assert_eq!(store.server_ids(false), [200]);

    let voice = store.get_voice_state(101).unwrap();
    assert_eq!((voice.guild_id, voice.channel_id), (Some(200), Some(401)));
    assert_eq!(store.get_presence(101).unwrap().mobile_status.as_deref(), Some("idle"));
    assert_eq!(store.get_presence(102).unwrap().status, "online");
    assert_eq!(store.hydration_level(), HydrationLevel::Full);
}

#[test]
fn a_new_login_forgets_what_is_gone_and_adds_what_changed() {
    let store = logged_in();
    let mut ready = ready();
    ready["guilds"] = json!([{
        "id": "200", "data_mode": "partial", "member_count": 6,
        "properties": { "id": "200", "name": "Renamed", "icon": null, "owner_id": "101", "features": [] },
        "partial_updates": {
            "channels": [{ "id": "402", "type": 0, "name": "new" }],
            "deleted_channel_ids": ["401"],
            "roles": [{ "id": "302", "name": "New", "color": 1, "position": 3, "permissions": "0" }],
            "deleted_role_ids": ["301"]
        }
    }]);
    ready["merged_members"] = json!([[]]);
    ready["relationships"] = json!([]);
    ready["read_state"] = json!({
        "partial": true, "entries": [{ "id": "402", "last_message_id": "950", "mention_count": 0 }]
    });
    store.ingest_event("READY", &ready.to_string()).unwrap();

    let server = store.get_guild(200).unwrap();
    assert_eq!((server.name.as_str(), server.icon, server.member_count), ("Renamed", None, 6));
    assert_eq!(server.roles.keys().copied().collect::<Vec<_>>(), [300, 302]);
    assert!(store.get_channel(400).is_some(), "it did not change, so it is not in READY");
    assert!(store.get_channel(401).is_none() && store.get_channel(402).is_some());
    assert!(store.get_member(200, 100).is_some());

    assert!(store.get_guild(201).is_none(), "left while Discord was away");
    assert!(store.get_channel(410).is_none() && store.get_member(201, 100).is_none());
    assert!(store.get_relationships().is_empty());
    assert!(store.get_voice_state(101).is_none(), "the call may be over");
    assert!(store.get_read_state(400).is_some() && store.get_read_state(402).is_some());
    assert_eq!(store.hydration_level(), HydrationLevel::Full);
}

#[test]
fn a_server_known_only_by_its_changes_is_not_called_complete() {
    let store = ShadowStore::new();
    let mut ready = ready();
    ready["guilds"][0]["data_mode"] = json!("partial");
    ready["guilds"][0]["channels"] = Value::Null;
    ready["guilds"][0]["partial_updates"] = json!({ "channels": [{ "id": "400", "type": 0, "name": "general" }] });
    store.ingest_event("READY", &ready.to_string()).unwrap();
    assert_eq!(store.get_guild(200).unwrap().name, "First");
    assert!(store.get_channel(400).is_some());
    assert_eq!(store.hydration_level(), HydrationLevel::Partial);

    let whole = &self::ready()["guilds"][0];
    store.ingest_event("INITIAL_GUILD", &whole.to_string()).unwrap();
    assert!(store.get_channel(401).is_some());
    assert_eq!(store.hydration_level(), HydrationLevel::Full);
}

#[test]
fn servers_in_the_background_and_calls_in_dms_are_followed() {
    let store = logged_in();
    let update = json!({
        "guild_id": "200",
        "updated_channels": [{ "id": "400", "last_message_id": "990" }],
        "updated_members": [{ "user": { "id": "102", "username": "late" }, "nick": "Late", "roles": [] }],
        "updated_voice_states": [{ "user_id": "102", "channel_id": "401", "session_id": "y" }],
        "removed_voice_states": ["101"]
    });
    store.ingest_event("PASSIVE_UPDATE_V2", &update.to_string()).unwrap();
    assert_eq!(store.get_channel(400).unwrap().last_message_id, Some(990));
    assert_eq!(store.get_user(102).unwrap().username, "late");
    assert_eq!(store.get_member(200, 102).unwrap().nick.as_deref(), Some("Late"));
    assert_eq!(store.get_voice_state(102).unwrap().guild_id, Some(200));
    assert!(store.get_voice_state(101).is_none());

    let call = json!({
        "channel_id": "500",
        "voice_states": [{ "user_id": "101", "channel_id": "500", "session_id": "z" }]
    });
    store.ingest_event("CALL_CREATE", &call.to_string()).unwrap();
    assert_eq!(store.get_voice_state(101).unwrap().channel_id, Some(500));
    // The same person is in another call now, so an old message about the server changes nothing.
    let update = json!({ "guild_id": "200", "removed_voice_states": ["101"] });
    store.ingest_event("PASSIVE_UPDATE_V2", &update.to_string()).unwrap();
    assert!(store.get_voice_state(101).is_some());
}

#[test]
fn plugins_learn_of_a_login_but_not_what_is_in_it() {
    let pipeline = GatewayPipeline::new(8);
    let seen = std::sync::Arc::new(parking_lot::Mutex::new(Vec::new()));
    let sink = seen.clone();
    pipeline.register_inbound_fn(
        "nosy",
        0,
        EventPredicate::allow_all_including_high_frequency(),
        move |event| {
            sink.lock().push((event.name.clone(), event.payload_json.clone()));
            GatewayInterceptOutcome::Drop
        },
    );
    for (name, data) in [("READY", ready()), ("READY_SUPPLEMENTAL", supplemental())] {
        let event = GatewayEvent {
            name: name.to_owned(),
            domain_id: 0,
            payload_json: data.to_string(),
            seq: Some(1),
            synthetic: false,
        };
        let (outcome, effective) = pipeline.process_inbound(&event);
        assert!(matches!(outcome, GatewayInterceptOutcome::Pass), "a plugin cannot stop a login");
        assert_eq!(effective, Some(event));
    }
    let empty = |name: &str| (name.to_owned(), "{}".to_owned());
    assert_eq!(*seen.lock(), [empty("READY"), empty("READY_SUPPLEMENTAL")]);
}

#[test]
fn an_unknown_layout_is_reported_without_what_was_in_it() {
    let store = ShadowStore::new();
    for broken in [
        r#"{"user":"SECRET"}"#,
        r#"{"guilds":"SECRET"}"#,
        r#"{"guilds":[{"id":"1"},"SECRET"]}"#,
        r#"{"sessions":["SECRET"],"user":{"id":"1""#,
    ] {
        let error = store.ingest_event("READY", broken).unwrap_err().to_string();
        assert!(!error.contains("SECRET"), "{error}");
    }
    assert_eq!(store.current_user_id(), None);
}

#[test]
fn zz_measure() {
    let mut ready = ready();
    let channel = |id: usize| json!({
        "id": id.to_string(), "type": 0, "name": "a-channel", "topic": "x".repeat(120), "position": 3,
        "parent_id": "4000", "last_message_id": "123456789", "flags": 0, "rate_limit_per_user": 0,
        "permission_overwrites": [{ "id": "1", "type": 0, "allow": "0", "deny": "1024" }, { "id": "2", "type": 0, "allow": "0", "deny": "1024" }]
    });
    let emoji = |id: usize| json!({ "id": id.to_string(), "name": "an_emoji", "animated": false, "available": true, "managed": false, "require_colons": true, "roles": [] });
    let guilds: Vec<Value> = (0..13).map(|g| json!({
        "id": (7000 + g).to_string(), "data_mode": "full", "member_count": 10,
        "properties": { "name": "Server", "owner_id": "1", "features": [] },
        "channels": (0..77).map(|c| channel(10_000 + g * 100 + c)).collect::<Vec<_>>(),
        "roles": (0..28).map(|r| json!({ "id": (r + 1).to_string(), "name": "Role", "permissions": "0", "color": 0, "position": r, "colors": {"primary_color": 0} })).collect::<Vec<_>>(),
        "emojis": (0..40).map(emoji).collect::<Vec<_>>(),
        "stickers": (0..10).map(emoji).collect::<Vec<_>>(),
    })).collect();
    ready["guilds"] = json!(guilds);
    ready["read_state"]["entries"] = json!((0..2422).map(|i| json!({ "id": i.to_string(), "last_message_id": "123456789012345678", "mention_count": 0, "flags": 0, "last_pin_timestamp": "2026-01-01T00:00:00+00:00", "last_viewed": 4000 })).collect::<Vec<_>>());
    ready["user_settings_proto"] = json!("A".repeat(300_000));
    let text = ready.to_string();
    let store = ShadowStore::new();
    for _ in 0..6 {
        let started = std::time::Instant::now();
        store.ingest_event("READY", &text).unwrap();
        println!("MEASURE {} bytes in {:?}", text.len(), started.elapsed());
    }
}
