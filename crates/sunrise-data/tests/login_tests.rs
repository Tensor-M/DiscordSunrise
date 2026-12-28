use serde_json::{Value, json};
use sunrise_abi::{GatewayEvent, GatewayInterceptOutcome, HydrationLevel, ShadowStoreReader};
use sunrise_data::{EventPredicate, GatewayPipeline, ShadowStore};

fn ready() -> Value {
    json!({
        "v": 9,
        "session_id": "this-client",
        "analytics_token": "SECRET",
        "auth_session_id_hash": "SECRET",
        "sessions": [{
            "session_id": "SECRET", "status": "dnd", "activities": [],
            "client_info": { "client": "desktop", "os": "windows" }
        }],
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
    assert_eq!(store.get_channel(500).unwrap().recipient_ids, [101]);
    assert_eq!(store.get_channel(501).unwrap().recipient_ids, [101]);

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
    assert_eq!(store.get_presence(100).unwrap().desktop_status.as_deref(), Some("dnd"));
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
    let update = json!({ "guild_id": "200", "removed_voice_states": ["101"] });
    store.ingest_event("PASSIVE_UPDATE_V2", &update.to_string()).unwrap();
    assert!(store.get_voice_state(101).is_some());
}

#[test]
fn plugins_learn_of_a_login_but_not_what_is_in_it() {
    let pipeline = GatewayPipeline::default();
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

fn cached_server() -> String {
    let server = &ready()["guilds"][0];
    let mut row = json!({ "member_count": 5, "joined_at_ms": 1, "emojis": [], "stickers": [] });
    row["properties"] = server["properties"].clone();
    row["properties"].as_object_mut().unwrap().remove("id");
    row["roles"] = server["roles"].clone();
    row.to_string()
}

fn cached_channel(id: &str, name: &str) -> String {
    json!({ "id": id, "guild_id": "200", "type": 0, "name": name }).to_string()
}

fn ready_with_changes() -> Value {
    let mut ready = ready();
    ready["guilds"][0] = json!({
        "id": "200", "data_mode": "partial", "member_count": 6,
        "partial_updates": {
            "channels": [{ "id": "400", "type": 0, "name": "renamed" }],
            "deleted_channel_ids": ["402"],
            "roles": [{ "id": "300", "name": "Boss", "color": 1, "position": 1, "permissions": "8" }],
            "deleted_role_ids": ["301"]
        }
    });
    ready
}

fn fill_from_cache(store: &ShadowStore) {
    store.ingest_cached_server("200", &cached_server()).unwrap();
    for (id, name) in [("400", "general"), ("401", "talk"), ("402", "deleted since")] {
        store.ingest_cached_channel(&cached_channel(id, name)).unwrap();
    }
}

fn log_in(store: &ShadowStore, ready: &Value) {
    store.ingest_event("READY", &ready.to_string()).unwrap();
}

#[test]
fn the_cache_fills_what_ready_leaves_out_whichever_comes_first() {
    for is_cache_first in [true, false] {
        let store = ShadowStore::new();
        if is_cache_first {
            fill_from_cache(&store);
            assert!(store.get_guild(200).is_none(), "maybe the user is not in it any more");
            log_in(&store, &ready_with_changes());
        } else {
            log_in(&store, &ready_with_changes());
            assert_eq!(store.hydration_level(), HydrationLevel::Partial);
            fill_from_cache(&store);
        }
        let server = store.get_guild(200).unwrap();
        assert_eq!((server.name.as_str(), server.icon.as_deref()), ("First", Some("abc")));
        assert_eq!((server.owner_id, server.member_count), (101, 6));
        let roles: Vec<_> = server.roles.values().map(|role| (role.id, role.name.as_str())).collect();
        assert_eq!(roles, [(300, "Boss")], "the newer name stays, and the deleted role away");
        let name = |id| store.get_channel(id).and_then(|channel| channel.name);
        assert_eq!(name(400).as_deref(), Some("renamed"));
        assert_eq!(name(401).as_deref(), Some("talk"));
        assert_eq!(name(402), None);
        assert_eq!(store.hydration_level(), HydrationLevel::Full);
    }
}

#[test]
fn the_cache_never_brings_anything_back() {
    let store = logged_in();
    store.ingest_cached_channel(&cached_channel("403", "gone")).unwrap();
    assert!(store.get_channel(403).is_none());
    store.ingest_cached_server("201", &cached_server()).unwrap();
    assert_eq!(store.get_guild(201).unwrap().name, "Second");
    store.ingest_cached_server("202", &cached_server()).unwrap();
    assert!(store.get_guild(202).is_none());

    let store = ShadowStore::new();
    log_in(&store, &ready_with_changes());
    fill_from_cache(&store);
    let gone = [("CHANNEL_DELETE", json!({ "id": "401", "guild_id": "200" })),
        ("GUILD_ROLE_DELETE", json!({ "guild_id": "200", "role_id": "300" }))];
    for (event, data) in gone {
        store.ingest_event(event, &data.to_string()).unwrap();
    }
    fill_from_cache(&store);
    log_in(&store, &ready_with_changes());
    fill_from_cache(&store);
    assert!(store.get_channel(401).is_none());
    assert!(store.get_channel(400).is_some());

    store.ingest_event("GUILD_DELETE", r#"{"id":"200"}"#).unwrap();
    fill_from_cache(&store);
    assert!(store.get_guild(200).is_none() && store.get_channel(400).is_none());
}

#[test]
fn another_account_sees_its_own_channels_of_the_same_server() {
    let store = logged_in();
    store.ingest_cached_server("200", &cached_server()).unwrap();
    store.ingest_cached_channel(&cached_channel("450", "only for the other one")).unwrap();
    let mut ready = ready_with_changes();
    ready["user"]["id"] = json!("150");
    log_in(&store, &ready);
    assert_eq!(store.get_guild(200).unwrap().name, "First");
    assert!(store.get_channel(450).is_some());
    assert!(store.get_channel(401).is_none(), "the first account saw this one");
}

#[test]
fn direct_messages_that_only_the_cache_has_are_known() {
    let direct = |id: &str, user: &str| {
        json!({ "id": id, "type": 1, "recipient_ids": [user] }).to_string()
    };
    let without_direct_messages = || {
        let mut ready = ready();
        ready.as_object_mut().unwrap().remove("private_channels");
        ready
    };
    let recipients = |store: &ShadowStore, id| store.get_channel(id).map(|channel| channel.recipient_ids);

    for is_before_login in [true, false] {
        let store = ShadowStore::new();
        if !is_before_login {
            log_in(&store, &without_direct_messages());
        }
        store.ingest_cached_channel(&direct("7000", "101")).unwrap();
        store.ingest_cached_channel(r#"{"id":"7001","type":3,"name":"us","recipient_ids":["101","102"]}"#).unwrap();
        store.ingest_cached_channel(r#"{"id":"7002","type":0,"name":"of an unknown server"}"#).unwrap();
        if is_before_login {
            log_in(&store, &without_direct_messages());
        }
        assert_eq!(recipients(&store, 7000), Some(vec![101]), "{is_before_login}");
        assert_eq!(recipients(&store, 7001), Some(vec![101, 102]));
        assert!(store.get_channel(7002).is_none());

        store.ingest_event("CHANNEL_DELETE", r#"{"id":"7000","type":1}"#).unwrap();
        store.ingest_cached_channel(&direct("7000", "101")).unwrap();
        assert!(store.get_channel(7000).is_none(), "it was closed");
    }

    let store = ShadowStore::new();
    log_in(&store, &without_direct_messages());
    store.ingest_cached_channel(&direct("7000", "101")).unwrap();
    let mut other = without_direct_messages();
    other["user"]["id"] = json!("150");
    store.ingest_cached_channel(&direct("7003", "103")).unwrap();
    log_in(&store, &other);
    assert_eq!(recipients(&store, 7003), Some(vec![103]));
}

#[test]
fn a_server_that_is_down_during_the_login_still_gets_its_cached_part() {
    let store = ShadowStore::new();
    fill_from_cache(&store);
    let mut ready = ready_with_changes();
    let changes = std::mem::replace(&mut ready["guilds"][0], json!({ "id": "200", "unavailable": true }));
    log_in(&store, &ready);
    store.ingest_event("GUILD_CREATE", &changes.to_string()).unwrap();
    assert_eq!(store.get_guild(200).unwrap().name, "First");
    assert!(store.get_channel(401).is_some());
}

#[test]
fn a_cached_row_with_another_layout_is_refused_without_repeating_it() {
    let store = ShadowStore::new();
    for broken in [r#""SECRET""#, r#"["SECRET"]"#, r#"{"properties":SECRET}"#] {
        for error in [store.ingest_cached_server("200", broken), store.ingest_cached_channel(broken)] {
            assert!(!error.unwrap_err().to_string().contains("SECRET"));
        }
    }
    for incomplete in ["null", "{}", r#"{"id":"1"}"#] {
        store.ingest_cached_server("x", incomplete).unwrap();
        store.ingest_cached_channel(incomplete).unwrap();
    }
}

#[test]
fn partial_ready_hydrates_200_cached_guilds_and_dms_linearly() {
    const GUILD_COUNT: u64 = 200;
    const CHANNELS_PER_GUILD: u64 = 50;
    const DM_COUNT: u64 = 200;

    let store = ShadowStore::new();
    let mut ready_guilds = Vec::with_capacity(GUILD_COUNT as usize);

    for g in 0..GUILD_COUNT {
        let guild_id = 1_000_000 + g;
        let server_row = json!({
            "member_count": 10,
            "properties": {
                "name": format!("Guild {g}"),
                "icon": null,
                "owner_id": "100",
                "features": []
            },
            "roles": []
        });
        store
            .ingest_cached_server(&guild_id.to_string(), &server_row.to_string())
            .unwrap();

        for c in 0..CHANNELS_PER_GUILD {
            let channel_id = 10_000_000 + g * CHANNELS_PER_GUILD + c;
            let channel_row = json!({
                "id": channel_id.to_string(),
                "guild_id": guild_id.to_string(),
                "type": 0,
                "name": format!("ch-{g}-{c}")
            });
            store
                .ingest_cached_channel(&channel_row.to_string())
                .unwrap();
        }

        ready_guilds.push(json!({
            "id": guild_id.to_string(),
            "data_mode": "partial",
            "member_count": 10,
            "partial_updates": {}
        }));
    }

    for d in 0..DM_COUNT {
        let dm_id = 20_000_000 + d;
        let recipient_id = 30_000_000 + d;
        let dm_row = json!({
            "id": dm_id.to_string(),
            "type": 1,
            "recipient_ids": [recipient_id.to_string()]
        });
        store.ingest_cached_channel(&dm_row.to_string()).unwrap();
    }

    let ready_payload = json!({
        "v": 9,
        "session_id": "bench-session",
        "user": { "id": "100", "username": "me", "discriminator": "0" },
        "guilds": ready_guilds,
        "merged_members": [],
        "relationships": []
    })
    .to_string();

    let start = std::time::Instant::now();
    store.ingest_event("READY", &ready_payload).unwrap();
    let elapsed = start.elapsed();
    eprintln!(
        "handle_ready (200 guilds x 50 channels + 200 DMs) elapsed: {:?}",
        elapsed
    );

    assert_eq!(store.hydration_level(), HydrationLevel::Full);
    assert_eq!(store.get_guild(1_000_000).unwrap().name, "Guild 0");
    assert_eq!(store.get_guild(1_000_199).unwrap().name, "Guild 199");
    assert_eq!(
        store.get_channel(10_000_000).unwrap().name.as_deref(),
        Some("ch-0-0")
    );
    assert_eq!(
        store
            .get_channel(10_000_000 + GUILD_COUNT * CHANNELS_PER_GUILD - 1)
            .unwrap()
            .name
            .as_deref(),
        Some("ch-199-49")
    );
    assert_eq!(
        store.get_channel(20_000_000).unwrap().recipient_ids,
        vec![30_000_000]
    );
    assert_eq!(
        store.get_channel(20_000_199).unwrap().recipient_ids,
        vec![30_000_199]
    );
    assert_eq!(
        store.stats().channels as u64,
        GUILD_COUNT * CHANNELS_PER_GUILD + DM_COUNT
    );
}
