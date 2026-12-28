use memchr::memmem;

use super::*;

const ADMINISTRATOR: u64 = 1 << 3;
const MAX_NAME_LEN: usize = 32;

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
                self.sticker_names.insert(id, sticker.name);
            }
        }
        Ok(())
    }

    pub(super) fn take_sticker_names(&self, server: &Value) {
        let stickers = match login::server_field(server, "stickers") {
            Some(Value::Array(stickers)) => stickers.iter().collect(),
            Some(Value::Object(stickers)) => stickers.values().collect(),
            _ => Vec::new(),
        };
        for sticker in stickers {
            let id = sticker.get("id").and_then(parse_snowflake_value);
            let name = sticker.get("name").and_then(Value::as_str);
            if let (Some(id), Some(name)) = (id, name) {
                self.sticker_names.insert(id, name.into());
            }
        }
    }

    /// What an emoji or sticker is called in the user's servers or in the messages that Discord
    /// has loaded.
    pub fn expression_name(&self, id: Snowflake) -> Option<String> {
        if let Some(name) = self.sticker_names.get(&id) {
            return Some(name.to_string());
        }
        let messages = self.messages.read();
        let id = id.to_string();
        let finder = memmem::Finder::new(&id);
        messages.map.values().find_map(|node| {
            finder.find(node.json.as_bytes())?;
            let message: Value = serde_json::from_str(&node.json).ok()?;
            name_in(&message, &id)
        })
    }
}

fn name_in(message: &Value, id: &str) -> Option<String> {
    let text = |value: &Value, field: &str| Some(value.get(field)?.as_str()?.to_owned());
    let is_it = |value: &&Value| value.get("id").and_then(Value::as_str) == Some(id);
    let list = |field: &str| message.get(field).and_then(Value::as_array).into_iter().flatten();
    let stickers = list("sticker_items").chain(list("stickers"));
    let reactions = list("reactions").filter_map(|reaction| reaction.get("emoji"));
    let named = stickers.chain(reactions).find(is_it).and_then(|it| text(it, "name"));
    named
        .or_else(|| emoji_name(message.get("content")?.as_str()?, id))
        .or_else(|| {
            list("message_snapshots").find_map(|sent| name_in(sent.get("message")?, id))
        })
}

fn emoji_name(content: &str, id: &str) -> Option<String> {
    let end = content.find(&format!(":{id}>"))?;
    let start = content[..end].rfind(':')? + 1;
    let name = &content[start..end];
    let is_name = (1..=MAX_NAME_LEN).contains(&name.len())
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        && (content[..start].ends_with("<:") || content[..start].ends_with("<a:"));
    is_name.then(|| name.to_owned())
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
    fn names_come_from_messages() {
        let id = "1300000000000000300";
        let name = |message: Value| name_in(&message, id);
        let content = format!("hi <:other:13> <a:party_cat:{id}>");
        assert_eq!(name(json!({ "content": content })), Some("party_cat".to_owned()));
        assert_eq!(name(json!({ "content": format!("a:b:{id}>") })), None);
        let sticker = json!({ "content": "", "sticker_items": [{ "id": id, "name": "Party Cat!" }] });
        assert_eq!(name(sticker.clone()), Some("Party Cat!".to_owned()));
        let forwarded = json!({ "content": "", "message_snapshots": [{ "message": sticker }] });
        assert_eq!(name(forwarded), Some("Party Cat!".to_owned()));
        let reaction = json!({ "reactions": [{ "emoji": { "id": id, "name": "yes" } }] });
        assert_eq!(name(reaction), Some("yes".to_owned()));
        assert_eq!(name(json!({ "content": id })), None);
    }
}
