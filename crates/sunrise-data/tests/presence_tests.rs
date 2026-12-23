use serde_json::{Value, json};
use sunrise_abi::{ShadowStoreReader, Snowflake};
use sunrise_data::ShadowStore;

const ME: Snowflake = 100;

fn ready() -> ShadowStore {
    let store = ShadowStore::new();
    send(&store, "READY", json!({ "user": { "id": "100", "username": "me" } }));
    store.take_changed_presences();
    store
}

fn send(store: &ShadowStore, event: &str, payload: Value) {
    store.ingest_event(event, &payload.to_string()).unwrap();
}

fn changed(store: &ShadowStore) -> Vec<Snowflake> {
    let mut changed = store.take_changed_presences();
    changed.sort_unstable();
    changed
}

#[test]
fn every_kind_of_device_is_known() {
    let store = ready();
    send(
        &store,
        "PRESENCE_UPDATE",
        json!({
            "user": { "id": "5" },
            "status": "online",
            "client_status": {
                "desktop": "online", "mobile": "idle", "web": "dnd", "embedded": "online", "vr": "idle"
            },
        }),
    );
    let presence = store.get_presence(5).unwrap();
    let devices = [
        presence.desktop_status,
        presence.mobile_status,
        presence.web_status,
        presence.embedded_status,
        presence.vr_status,
    ];
    let expected = ["online", "idle", "dnd", "online", "idle"];
    assert_eq!(devices.map(Option::unwrap), expected.map(str::to_owned));
}

#[test]
fn only_real_changes_are_reported_and_nobody_offline_is_kept() {
    let store = ready();
    let update = |status: &str, guild: &str| {
        let devices = if status == "offline" { json!({}) } else { json!({ "web": status }) };
        send(
            &store,
            "PRESENCE_UPDATE",
            json!({ "user": { "id": "5" }, "guild_id": guild, "status": status, "client_status": devices }),
        );
    };
    update("online", "1");
    assert_eq!(changed(&store), [5]);
    update("online", "2");
    assert!(changed(&store).is_empty(), "the same news from another server");
    update("idle", "1");
    assert_eq!(changed(&store), [5]);
    update("offline", "1");
    assert_eq!(changed(&store), [5]);
    assert_eq!(store.get_presence(5), None);
    assert_eq!(store.stats().presences, 0);
    update("offline", "2");
    assert!(changed(&store).is_empty());
}

#[test]
fn lists_of_people_say_who_is_online() {
    let store = ready();
    let member = |id: &str, bot: bool, presence: Value| {
        json!({ "member": {
            "user": { "id": id, "username": format!("user-{id}"), "bot": bot },
            "roles": [],
            "presence": presence,
        } })
    };
    let online = |device: &str| json!({ "status": "online", "client_status": { device: "online" } });
    send(
        &store,
        "GUILD_MEMBER_LIST_UPDATE",
        json!({ "guild_id": "1", "id": "everyone", "ops": [
            { "op": "SYNC", "range": [0, 99], "items": [
                { "group": { "id": "online", "count": 2 } },
                member("11", false, online("desktop")),
                member("12", true, online("web")),
                { "group": { "id": "offline", "count": 1 } },
                member("13", false, Value::Null),
            ] },
            { "op": "UPDATE", "index": 3, "item": member("14", false, online("vr")) },
            { "op": "DELETE", "index": 5 },
            { "op": "INVALIDATE", "range": [100, 199] },
        ] }),
    );
    assert_eq!(changed(&store), [11, 12, 14]);
    assert_eq!(store.get_presence(14).unwrap().vr_status.as_deref(), Some("online"));
    assert!(store.get_user(12).unwrap().bot);

    send(
        &store,
        "GUILD_MEMBERS_CHUNK",
        json!({ "guild_id": "1", "members": [{ "user": { "id": "11", "username": "user-11" } }], "presences": [
            { "user": { "id": "15" }, "status": "idle", "client_status": { "mobile": "idle" } },
        ] }),
    );
    assert_eq!(changed(&store), [15], "someone without a presence in here can still be online");

    send(
        &store,
        "THREAD_MEMBER_LIST_UPDATE",
        json!({ "guild_id": "1", "thread_id": "2", "members": [
            { "user_id": "16", "member": { "user": { "id": "16", "username": "user-16" } }, "presence": online("embedded") },
            { "user_id": "11", "presence": null },
        ] }),
    );
    assert_eq!(changed(&store), [11, 16]);

    send(
        &store,
        "PRESENCES_REPLACE",
        json!([{ "user": { "id": "17" }, "status": "dnd", "client_status": { "desktop": "dnd" } }]),
    );
    assert_eq!(changed(&store), [17]);
    let mut online: Vec<_> = store.list_presences().iter().map(|known| known.user_id).collect();
    online.sort_unstable();
    assert_eq!(online, [12, 14, 15, 16, 17]);
}

#[test]
fn the_users_own_devices_come_from_the_sessions() {
    let store = ready();
    let session = |device: &str, status: &str| json!({ "client_info": { "client": device }, "status": status });
    send(
        &store,
        "SESSIONS_REPLACE",
        json!([session("desktop", "idle"), session("desktop", "online"), session("mobile", "idle")]),
    );
    let own = store.get_presence(ME).unwrap();
    assert_eq!(own.status, "online");
    assert_eq!(own.desktop_status.as_deref(), Some("online"));
    assert_eq!(own.mobile_status.as_deref(), Some("idle"));
    assert_eq!(own.web_status, None);
    send(&store, "SESSIONS_REPLACE", json!([session("desktop", "invisible")]));
    assert_eq!(store.get_presence(ME), None);
}

#[test]
fn a_new_connection_forgets_who_was_online_before() {
    let store = ready();
    let online = |id: &str| json!({ "user_id": id, "status": "online", "client_status": { "web": "online" } });
    let friends = |ids: &[&str]| {
        let friends: Vec<Value> = ids.iter().map(|id| online(id)).collect();
        json!({ "guilds": [], "merged_presences": { "friends": friends, "guilds": [[online("23")]] } })
    };
    send(&store, "READY_SUPPLEMENTAL", friends(&["21", "22"]));
    assert_eq!(changed(&store), [21, 22, 23]);
    send(&store, "READY", json!({ "user": { "id": "100", "username": "me" } }));
    send(&store, "READY_SUPPLEMENTAL", friends(&["22"]));
    assert_eq!(store.get_presence(21), None);
    assert!(store.get_presence(22).is_some());
    assert!(changed(&store).contains(&21));
}

#[test]
fn direct_messages_know_who_they_are_with() {
    let store = ShadowStore::new();
    send(
        &store,
        "READY",
        json!({ "user": { "id": "100", "username": "me" }, "private_channels": [
            { "id": "401", "type": 1, "recipient_ids": ["5"] },
            { "id": "402", "type": 3, "recipients": [{ "id": "5" }, { "id": "6" }] },
        ] }),
    );
    let recipients = |channel| store.get_channel(channel).unwrap().recipient_ids;
    assert_eq!(recipients(401), [5]);
    assert_eq!(recipients(402), [5, 6]);
    send(&store, "CHANNEL_UPDATE", json!({ "id": "402", "type": 3, "name": "Painters" }));
    assert_eq!(recipients(402), [5, 6]);
    let someone = |id: &str| json!({ "channel_id": "402", "user": { "id": id, "username": "someone" } });
    send(&store, "CHANNEL_RECIPIENT_ADD", someone("7"));
    send(&store, "CHANNEL_RECIPIENT_REMOVE", someone("5"));
    assert_eq!(recipients(402), [6, 7]);
}

#[test]
fn memory_stays_bounded() {
    let store = ready();
    let people: Vec<Value> = (1000..61_000)
        .map(|id| json!({ "user_id": id.to_string(), "status": "online", "client_status": { "web": "online" } }))
        .collect();
    send(&store, "PRESENCES_REPLACE", Value::Array(people));
    let known = store.stats().presences;
    assert!((40_000..=50_000).contains(&known), "{known}");
    assert!(store.get_presence(60_999).is_some(), "the latest stay");
    assert!(store.get_presence(1000).is_none());
}
