use std::collections::VecDeque;

use super::*;

const ADMINISTRATOR: u64 = 1 << 3;
const MAX_NAME_LEN: usize = 32;
const MAX_SNAPSHOT_DEPTH: u8 = 4;

pub(super) struct BoundedExpressionNames {
    map: HashMap<Snowflake, Box<str>>,
    order: VecDeque<Snowflake>,
    capacity: usize,
}

impl BoundedExpressionNames {
    pub(super) fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            capacity: capacity.max(1),
        }
    }

    fn get(&self, id: Snowflake) -> Option<String> {
        self.map.get(&id).map(ToString::to_string)
    }

    fn insert(&mut self, id: Snowflake, name: &str) {
        if let Some(existing) = self.map.get_mut(&id) {
            if existing.as_ref() != name {
                *existing = name.into();
            }
            return;
        }
        while self.map.len() >= self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            } else {
                break;
            }
        }
        self.map.insert(id, name.into());
        self.order.push_back(id);
    }
}

/// Lightweight server metadata projected without cloning full `GuildRecord` roles or features.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowedServer {
    pub id: Snowflake,
    pub name: String,
    pub icon: Option<String>,
}

impl ShadowStore {
    /// Servers where the user has at least one of the permissions. What a channel changes does
    /// not count.
    pub fn servers_where_allowed(&self, permissions: u64) -> Vec<GuildRecord> {
        let user = self.current_user_id.load(Ordering::Acquire);
        if user == 0 {
            return Vec::new();
        }
        self.guilds
            .iter()
            .filter(|server| !self.unavailable_guilds.contains(server.key()))
            .filter(|server| self.server_permissions(server, user) & permissions != 0)
            .map(|server| server.value().clone())
            .collect()
    }

    /// Lightweight projection of servers where the user has at least one of the permissions.
    /// Avoids cloning `GuildRecord` `features` and `roles` maps.
    pub fn allowed_server_summaries(&self, permissions: u64) -> Vec<AllowedServer> {
        let user = self.current_user_id.load(Ordering::Acquire);
        if user == 0 {
            return Vec::new();
        }
        self.guilds
            .iter()
            .filter(|server| !self.unavailable_guilds.contains(server.key()))
            .filter(|server| self.server_permissions(server, user) & permissions != 0)
            .map(|server| AllowedServer {
                id: server.id,
                name: server.name.clone(),
                icon: server.icon.clone(),
            })
            .collect()
    }

    fn server_permissions(&self, server: &GuildRecord, user: Snowflake) -> u64 {
        if server.owner_id == user {
            return u64::MAX;
        }
        let Some(member) = self.members.get(&(server.id, user)) else {
            return 0;
        };
        // The role that everyone has carries the id of the server.
        let held = std::iter::once(&server.id)
            .chain(&member.roles)
            .filter_map(|role| server.roles.get(role))
            .fold(0, |all, role| all | role.permissions);
        if held & ADMINISTRATOR != 0 { u64::MAX } else { held }
    }

    pub fn ingest_cached_stickers(&self, json: &str) -> Result<(), DataError> {
        #[derive(serde::Deserialize)]
        struct Sticker {
            id: String,
            name: Box<str>,
        }
        for sticker in serde_json::from_str::<Vec<Sticker>>(json)? {
            if let Ok(id) = sticker.id.parse() {
                self.guild_expression_names.insert(id, sticker.name);
            }
        }
        Ok(())
    }

    fn take_named_expressions(&self, server: &Value, field: &str) {
        let mut insert = |item: &Value| {
            let id = item.get("id").and_then(parse_snowflake_value);
            let name = item.get("name").and_then(Value::as_str);
            if let (Some(id), Some(name)) = (id, name) {
                self.guild_expression_names.insert(id, name.into());
            }
        };
        match login::server_field(server, field) {
            Some(Value::Array(items)) => items.iter().for_each(&mut insert),
            Some(Value::Object(items)) => items.values().for_each(&mut insert),
            _ => {}
        }
    }

    pub(super) fn take_sticker_names(&self, server: &Value) {
        self.take_named_expressions(server, "stickers");
    }

    pub(super) fn take_emoji_names(&self, server: &Value) {
        self.take_named_expressions(server, "emojis");
    }

    pub(super) fn take_guild_expression_names(&self, server: &Value) {
        self.take_sticker_names(server);
        self.take_emoji_names(server);
    }

    pub(super) fn index_message_expressions(&self, message: &Value) {
        let mut extracted = Vec::new();
        extract_message_expressions(message, 0, &mut extracted);
        if extracted.is_empty() {
            return;
        }
        let mut index = self.message_expression_names.write();
        for (id, name) in extracted {
            index.insert(id, name);
        }
    }

    /// What an emoji or sticker is called in the user's servers or in the messages that Discord
    /// has loaded.
    pub fn expression_name(&self, id: Snowflake) -> Option<String> {
        if let Some(name) = self.guild_expression_names.get(&id) {
            return Some(name.to_string());
        }
        self.message_expression_names.read().get(id)
    }
}

fn extract_message_expressions<'a>(
    message: &'a Value,
    depth: u8,
    out: &mut Vec<(Snowflake, &'a str)>,
) {
    if depth >= MAX_SNAPSHOT_DEPTH {
        return;
    }
    let list = |field: &str| message.get(field).and_then(Value::as_array).into_iter().flatten();
    let mut push_named = |value: &'a Value| {
        let id = value.get("id").and_then(parse_snowflake_value);
        let name = value.get("name").and_then(Value::as_str);
        if let (Some(id), Some(name)) = (id, name) {
            out.push((id, name));
        }
    };
    for sticker in list("sticker_items").chain(list("stickers")) {
        push_named(sticker);
    }
    for emoji in list("reactions").filter_map(|reaction| reaction.get("emoji")) {
        push_named(emoji);
    }
    if let Some(content) = message.get("content").and_then(Value::as_str) {
        extract_content_emojis(content, out);
    }
    for snapshot in list("message_snapshots") {
        if let Some(inner) = snapshot.get("message") {
            extract_message_expressions(inner, depth + 1, out);
        }
    }
}

fn extract_content_emojis<'a>(content: &'a str, out: &mut Vec<(Snowflake, &'a str)>) {
    let bytes = content.as_bytes();
    let mut i = 0;
    while let Some(rel) = memchr::memchr(b'<', &bytes[i..]) {
        i += rel;
        let rest = &bytes[i..];
        let name_start = if rest.starts_with(b"<:") {
            i + 2
        } else if rest.starts_with(b"<a:") {
            i + 3
        } else {
            i += 1;
            continue;
        };
        let mut j = name_start;
        while j < bytes.len()
            && j - name_start < MAX_NAME_LEN
            && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_')
        {
            j += 1;
        }
        let name_len = j - name_start;
        if name_len == 0 || bytes.get(j) != Some(&b':') {
            i += 1;
            continue;
        }
        let id_start = j + 1;
        let mut k = id_start;
        while k < bytes.len() && bytes[k].is_ascii_digit() {
            k += 1;
        }
        if k == id_start || bytes.get(k) != Some(&b'>') {
            i += 1;
            continue;
        }
        if let Ok(id) = content[id_start..k].parse::<Snowflake>() {
            out.push((id, &content[name_start..j]));
            i = k + 1;
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ME: Snowflake = 1_300_000_000_000_000_001;
    const SOMEBODY: Snowflake = 1_300_000_000_000_000_002;
    const CREATE: u64 = 1 << 43;
    const MANAGE: u64 = 1 << 30;

    fn server(id: u64, owner: Snowflake, everyone: u64, mine: u64) -> Value {
        json!({
            "id": id.to_string(), "name": format!("Server {id}"), "owner_id": owner.to_string(),
            "roles": [
                { "id": id.to_string(), "name": "@everyone", "permissions": everyone.to_string() },
                { "id": "77", "name": "Mine", "permissions": mine.to_string() },
                { "id": "78", "name": "Not mine", "permissions": CREATE.to_string() }
            ],
            "members": [{ "user": { "id": ME.to_string(), "username": "me" }, "roles": ["77"] }],
            "channels": []
        })
    }

    #[test]
    fn only_servers_with_the_permission_are_found() {
        let store = ShadowStore::new();
        assert!(store.servers_where_allowed(CREATE).is_empty());
        let ready = json!({ "user": { "id": ME.to_string(), "username": "me" }, "guilds": [] });
        store.ingest_event("READY", &ready.to_string()).unwrap();
        for server in [
            server(10, ME, 0, 0),
            server(11, SOMEBODY, CREATE, 0),
            server(12, SOMEBODY, 0, MANAGE),
            server(13, SOMEBODY, 0, ADMINISTRATOR),
            server(14, SOMEBODY, 1 << 10, 1 << 11),
        ] {
            store.ingest_event("GUILD_CREATE", &server.to_string()).unwrap();
        }
        let found = || {
            let servers = store.servers_where_allowed(CREATE | MANAGE);
            let mut ids: Vec<_> = servers.iter().map(|server| server.id).collect();
            ids.sort_unstable();
            ids
        };
        assert_eq!(found(), [10, 11, 12, 13]);

        let lost = json!({ "guild_id": "12", "role": { "id": "77", "permissions": "0" } });
        store.ingest_event("GUILD_ROLE_UPDATE", &lost.to_string()).unwrap();
        let gone = json!({ "id": "10", "unavailable": true });
        store.ingest_event("GUILD_DELETE", &gone.to_string()).unwrap();
        assert_eq!(found(), [11, 13]);
    }

    #[test]
    fn allowed_server_summaries_match_permission_rules_and_project_fields() {
        let store = ShadowStore::new();
        assert!(store.allowed_server_summaries(CREATE | MANAGE).is_empty());
        let ready = json!({ "user": { "id": ME.to_string(), "username": "me" }, "guilds": [] });
        store.ingest_event("READY", &ready.to_string()).unwrap();

        let with_icon = |id: u64, owner: Snowflake, everyone: u64, mine: u64, icon: Option<&str>| {
            let mut g = server(id, owner, everyone, mine);
            if let Some(hash) = icon {
                g["icon"] = json!(hash);
            }
            g
        };

        for guild in [
            with_icon(10, ME, 0, 0, Some("owner_hash")),
            with_icon(11, SOMEBODY, CREATE, 0, None),
            with_icon(12, SOMEBODY, 0, MANAGE, Some("manage_hash")),
            with_icon(13, SOMEBODY, 0, ADMINISTRATOR, Some("admin_hash")),
            with_icon(14, SOMEBODY, 1 << 10, 1 << 11, Some("denied_hash")),
        ] {
            store.ingest_event("GUILD_CREATE", &guild.to_string()).unwrap();
        }

        let mut summaries = store.allowed_server_summaries(CREATE | MANAGE);
        summaries.sort_by_key(|s| s.id);
        assert_eq!(
            summaries,
            vec![
                AllowedServer { id: 10, name: "Server 10".to_owned(), icon: Some("owner_hash".to_owned()) },
                AllowedServer { id: 11, name: "Server 11".to_owned(), icon: None },
                AllowedServer { id: 12, name: "Server 12".to_owned(), icon: Some("manage_hash".to_owned()) },
                AllowedServer { id: 13, name: "Server 13".to_owned(), icon: Some("admin_hash".to_owned()) },
            ]
        );

        let gone = json!({ "id": "10", "unavailable": true });
        store.ingest_event("GUILD_DELETE", &gone.to_string()).unwrap();
        let mut after_ids: Vec<_> = store
            .allowed_server_summaries(CREATE | MANAGE)
            .into_iter()
            .map(|s| s.id)
            .collect();
        after_ids.sort_unstable();
        assert_eq!(after_ids, [11, 12, 13]);
    }

    #[test]
    fn stickers_are_named_by_their_servers() {
        let store = ShadowStore::new();
        let named = |id: &str, name: &str| json!([{ "id": id, "name": name, "tags": "x" }]);
        let ready = json!({
            "user": { "id": ME.to_string(), "username": "me" },
            "guilds": [
                { "id": "10", "properties": { "name": "Whole" }, "stickers": named("1", "One") },
                {
                    "id": "11", "data_mode": "partial",
                    "partial_updates": { "stickers": named("2", "Two") }
                }
            ]
        });
        store.ingest_event("READY", &ready.to_string()).unwrap();
        let cached = json!({ "name": "Kept", "stickers": { "3": { "id": "3", "name": "Three" } } });
        store.ingest_cached_server("12", &cached.to_string()).unwrap();
        let update = json!({ "guild_id": "10", "stickers": named("4", "Four") });
        store.ingest_event("GUILD_STICKERS_UPDATE", &update.to_string()).unwrap();
        let row = r#"[{ "id": "5", "name": "Five", "description": "", "user": null }]"#;
        store.ingest_cached_stickers(row).unwrap();
        let names: Vec<_> = (1..=6).filter_map(|id| store.expression_name(id)).collect();
        assert_eq!(names, ["One", "Two", "Three", "Four", "Five"]);
    }

    #[test]
    fn emojis_are_named_by_their_servers_and_live_updates() {
        let store = ShadowStore::new();
        let emoji = |id: &str, name: &str| {
            json!([{
                "id": id,
                "name": name,
                "roles": ["99"],
                "animated": true,
                "require_colons": true,
                "user": { "id": "1", "username": "secret" }
            }])
        };
        let ready = json!({
            "user": { "id": ME.to_string(), "username": "me" },
            "guilds": [
                { "id": "10", "properties": { "name": "Whole" }, "emojis": emoji("1", "ready_full") },
                {
                    "id": "11", "data_mode": "partial",
                    "partial_updates": { "emojis": emoji("2", "ready_partial") }
                }
            ]
        });
        store.ingest_event("READY", &ready.to_string()).unwrap();

        let guild_create = json!({
            "id": "12", "properties": { "name": "Created" }, "emojis": emoji("3", "created_emoji")
        });
        store.ingest_event("GUILD_CREATE", &guild_create.to_string()).unwrap();

        let initial_guild = json!({
            "id": "13", "properties": { "name": "Initial" }, "emojis": emoji("4", "initial_emoji")
        });
        store.ingest_event("INITIAL_GUILD", &initial_guild.to_string()).unwrap();

        let cached_obj = json!({
            "name": "CachedObj",
            "emojis": { "5": { "id": "5", "name": "cached_obj", "animated": false } }
        });
        store.ingest_cached_server("14", &cached_obj.to_string()).unwrap();

        let cached_arr = json!({
            "name": "CachedArr",
            "emojis": [{ "id": "6", "name": "cached_arr", "roles": [] }]
        });
        store.ingest_cached_server("15", &cached_arr.to_string()).unwrap();

        // Live addition and rename via GUILD_EMOJIS_UPDATE.
        let update = json!({
            "guild_id": "10",
            "emojis": [
                { "id": "1", "name": "ready_renamed" },
                { "id": "7", "name": "live_added" }
            ]
        });
        store.ingest_event("GUILD_EMOJIS_UPDATE", &update.to_string()).unwrap();

        let names: Vec<_> = (1..=8).filter_map(|id| store.expression_name(id)).collect();
        assert_eq!(
            names,
            [
                "ready_renamed",
                "ready_partial",
                "created_emoji",
                "initial_emoji",
                "cached_obj",
                "cached_arr",
                "live_added",
            ]
        );
    }

    #[test]
    fn login_deserialization_retains_only_emoji_id_and_name() {
        let ready = json!({
            "user": { "id": "100", "username": "me" },
            "guilds": [{
                "id": "200",
                "emojis": [{
                    "id": "42",
                    "name": "wave",
                    "roles": ["1"],
                    "animated": true,
                    "user": { "id": "9", "username": "SECRET" }
                }]
            }]
        });
        let parsed = login::read_login_fields(&ready.to_string()).unwrap();
        assert_eq!(
            parsed["guilds"][0]["emojis"],
            json!([{ "id": "42", "name": "wave" }])
        );

        let cached = json!({
            "name": "Cached",
            "emojis": {
                "42": { "id": "42", "name": "wave", "animated": true, "roles": ["1"] }
            }
        });
        let parsed_cached = login::read_server_fields(&cached.to_string()).unwrap();
        assert_eq!(
            parsed_cached["emojis"],
            json!({ "42": { "id": "42", "name": "wave" } })
        );
    }

    #[test]
    fn names_come_from_messages() {
        let id: Snowflake = 1_300_000_000_000_000_300;
        let extract = |message: Value| -> Option<String> {
            let mut pairs = Vec::new();
            extract_message_expressions(&message, 0, &mut pairs);
            pairs
                .into_iter()
                .find(|(found_id, _)| *found_id == id)
                .map(|(_, name)| name.to_owned())
        };
        let content = format!("hi <:other:13> <a:party_cat:{id}>");
        assert_eq!(extract(json!({ "content": content })), Some("party_cat".to_owned()));
        assert_eq!(extract(json!({ "content": format!("a:b:{id}>") })), None);
        assert_eq!(
            extract(json!({ "content": format!("<:bad-name:{id}>") })),
            None
        );
        assert_eq!(
            extract(json!({ "content": format!("<:{}:{id}>", "a".repeat(MAX_NAME_LEN + 1)) })),
            None
        );
        assert_eq!(
            extract(json!({ "content": format!("<:{}:{id}>", "a".repeat(MAX_NAME_LEN)) })),
            Some("a".repeat(MAX_NAME_LEN))
        );
        assert_eq!(
            extract(json!({ "content": format!("<:broken<:nested_ok:{id}>") })),
            Some("nested_ok".to_owned())
        );
        let sticker = json!({ "content": "", "sticker_items": [{ "id": id.to_string(), "name": "Party Cat!" }] });
        assert_eq!(extract(sticker.clone()), Some("Party Cat!".to_owned()));
        let legacy_sticker = json!({ "content": "", "stickers": [{ "id": id.to_string(), "name": "Legacy Cat" }] });
        assert_eq!(extract(legacy_sticker), Some("Legacy Cat".to_owned()));
        let forwarded = json!({ "content": "", "message_snapshots": [{ "message": sticker }] });
        assert_eq!(extract(forwarded), Some("Party Cat!".to_owned()));
        let reaction = json!({ "reactions": [{ "emoji": { "id": id.to_string(), "name": "yes" } }] });
        assert_eq!(extract(reaction), Some("yes".to_owned()));
        assert_eq!(extract(json!({ "content": id.to_string() })), None);
    }

    #[test]
    fn message_ingestion_paths_index_external_expressions() {
        let store = ShadowStore::new();
        let create = json!({
            "id": "1001",
            "channel_id": "50",
            "author": { "id": "1", "username": "alice" },
            "content": "hello <:ext_static:7001> <a:ext_anim:7002>",
            "sticker_items": [{ "id": "7003", "name": "Sticker One" }],
            "reactions": [
                { "emoji": { "id": null, "name": "🔥" } },
                { "emoji": { "id": "7004", "name": "react_emoji" } }
            ]
        });
        store.ingest_event("MESSAGE_CREATE", &create.to_string()).unwrap();

        let update = json!({
            "id": "1001",
            "channel_id": "50",
            "content": "edited <:ext_edited:7005>",
            "stickers": [{ "id": "7006", "name": "Legacy Sticker" }]
        });
        store.ingest_event("MESSAGE_UPDATE", &update.to_string()).unwrap();

        let loaded = json!({
            "id": "1002",
            "channel_id": "50",
            "author": { "id": "1", "username": "alice" },
            "content": "",
            "message_snapshots": [{
                "message": {
                    "content": "<:snap_emoji:7007>",
                    "sticker_items": [{ "id": "7008", "name": "Snap Sticker" }]
                }
            }]
        });
        store.ingest_loaded_message(&loaded.to_string()).unwrap();

        assert_eq!(store.expression_name(7001).as_deref(), Some("ext_static"));
        assert_eq!(store.expression_name(7002).as_deref(), Some("ext_anim"));
        assert_eq!(store.expression_name(7003).as_deref(), Some("Sticker One"));
        assert_eq!(store.expression_name(7004).as_deref(), Some("react_emoji"));
        assert_eq!(store.expression_name(7005).as_deref(), Some("ext_edited"));
        assert_eq!(store.expression_name(7006).as_deref(), Some("Legacy Sticker"));
        assert_eq!(store.expression_name(7007).as_deref(), Some("snap_emoji"));
        assert_eq!(store.expression_name(7008).as_deref(), Some("Snap Sticker"));
    }

    #[test]
    fn message_expression_index_is_bounded() {
        let store = ShadowStore::with_message_capacity(3);
        for i in 1..=5u64 {
            let msg = json!({
                "id": (1000 + i).to_string(),
                "channel_id": "50",
                "author": { "id": "1", "username": "alice" },
                "content": format!("<:e{i}:{i}>")
            });
            store.ingest_event("MESSAGE_CREATE", &msg.to_string()).unwrap();
        }
        assert_eq!(store.expression_name(1), None);
        assert_eq!(store.expression_name(2), None);
        assert_eq!(store.expression_name(3).as_deref(), Some("e3"));
        assert_eq!(store.expression_name(4).as_deref(), Some("e4"));
        assert_eq!(store.expression_name(5).as_deref(), Some("e5"));
        assert_eq!(store.message_expression_names.read().map.len(), 3);
    }

    #[test]
    fn expression_name_does_not_block_while_messages_write_lock_is_held() {
        use std::sync::mpsc;
        use std::time::Duration;

        let store = Arc::new(ShadowStore::new());
        let ready = json!({
            "user": { "id": ME.to_string(), "username": "me" },
            "guilds": [{
                "id": "10",
                "properties": { "name": "Guild" },
                "emojis": [{ "id": "8001", "name": "guild_emoji" }]
            }]
        });
        store.ingest_event("READY", &ready.to_string()).unwrap();

        let msg = json!({
            "id": "2001",
            "channel_id": "50",
            "author": { "id": "1", "username": "alice" },
            "content": "<:msg_emoji:8002>"
        });
        store.ingest_event("MESSAGE_CREATE", &msg.to_string()).unwrap();

        // Hold exclusive write lock on self.messages on a background thread.
        let (locked_tx, locked_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let writer_store = store.clone();
        let writer = std::thread::spawn(move || {
            let _write_guard = writer_store.messages.write();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx.recv().unwrap();

        // Run lookups on another thread with a strict timeout so a regression back to
        // self.messages.read() fails immediately instead of hanging the test runner.
        let (done_tx, done_rx) = mpsc::channel();
        let reader_store = store.clone();
        let reader = std::thread::spawn(move || {
            let res = (
                reader_store.expression_name(8001),
                reader_store.expression_name(8002),
                reader_store.expression_name(8999),
            );
            done_tx.send(res).unwrap();
        });

        let result = done_rx.recv_timeout(Duration::from_secs(2));
        release_tx.send(()).unwrap();
        writer.join().unwrap();
        reader.join().unwrap();

        let (guild_hit, msg_hit, miss) =
            result.expect("expression_name blocked while self.messages.write() was held");
        assert_eq!(guild_hit.as_deref(), Some("guild_emoji"));
        assert_eq!(msg_hit.as_deref(), Some("msg_emoji"));
        assert_eq!(miss, None);
    }
}
