use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Map;
use std::fmt;

use super::*;

type IsWanted = fn(&str) -> bool;

fn is_login_field(name: &str) -> bool {
    matches!(
        name,
        "user"
            | "users"
            | "session_id"
            | "guilds"
            | "merged_members"
            | "merged_presences"
            | "presences"
            | "private_channels"
            | "lazy_private_channels"
            | "relationships"
            | "read_state"
            | "user_guild_settings"
            | "sessions"
            | "d"
    )
}

fn is_user_field(name: &str) -> bool {
    matches!(
        name,
        "id" | "username" | "discriminator" | "global_name" | "avatar" | "bot" | "public_flags"
    )
}

fn is_session_field(name: &str) -> bool {
    matches!(name, "status" | "client_info" | "activities")
}

fn is_server_field(name: &str) -> bool {
    !matches!(
        name,
        "experiments" | "guild_scheduled_events" | "activity_instances"
    )
}

fn is_emoji_field(name: &str) -> bool {
    matches!(name, "id" | "name")
}

fn is_channel_field(name: &str) -> bool {
    matches!(
        name,
        "id" | "guild_id"
            | "type"
            | "name"
            | "topic"
            | "position"
            | "parent_id"
            | "nsfw"
            | "last_message_id"
            | "recipient_ids"
            | "recipients"
    )
}

struct Fields(IsWanted);

impl<'de> DeserializeSeed<'de> for Fields {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Fields {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("an object")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Value, A::Error> {
        let mut kept = Map::new();
        while let Some(name) = fields.next_key::<String>()? {
            if !(self.0)(&name) {
                fields.next_value::<IgnoredAny>()?;
                continue;
            }
            let value = match name.as_str() {
                "user" => fields.next_value_seed(Fields(is_user_field))?,
                "guilds" => fields.next_value_seed(List(is_server_field))?,
                "sessions" => fields.next_value_seed(List(is_session_field))?,
                "channels" | "threads" | "private_channels" | "lazy_private_channels" => {
                    fields.next_value_seed(List(is_channel_field))?
                }
                "emojis" => fields.next_value_seed(MapOrList(is_emoji_field))?,
                "d" => fields.next_value_seed(Fields(is_login_field))?,
                _ => fields.next_value()?,
            };
            kept.insert(name, value);
        }
        Ok(Value::Object(kept))
    }
}

struct List(IsWanted);

impl<'de> DeserializeSeed<'de> for List {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for List {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Value, A::Error> {
        let mut kept = Vec::new();
        while let Some(item) = items.next_element_seed(Fields(self.0))? {
            kept.push(item);
        }
        Ok(Value::Array(kept))
    }
}

struct MapOrList(IsWanted);

impl<'de> DeserializeSeed<'de> for MapOrList {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for MapOrList {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a list or map")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Value, A::Error> {
        let mut kept = Vec::new();
        while let Some(item) = items.next_element_seed(Fields(self.0))? {
            kept.push(item);
        }
        Ok(Value::Array(kept))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut fields: A) -> Result<Value, A::Error> {
        let mut kept = Map::new();
        while let Some(name) = fields.next_key::<String>()? {
            let value = fields.next_value_seed(Fields(self.0))?;
            kept.insert(name, value);
        }
        Ok(Value::Object(kept))
    }
}

pub(super) fn read_login_fields(json: &str) -> Result<Value, DataError> {
    read_fields(json, is_login_field)
}

pub(super) fn read_server_fields(json: &str) -> Result<Value, DataError> {
    read_fields(json, is_server_field)
}

pub(super) fn read_channel_fields(json: &str) -> Result<Value, DataError> {
    read_fields(json, is_channel_field)
}

fn read_fields(json: &str, is_wanted: IsWanted) -> Result<Value, DataError> {
    let mut deserializer = serde_json::Deserializer::from_str(json);
    Fields(is_wanted)
        .deserialize(&mut deserializer)
        .map_err(|err| {
            let (line, column) = (err.line(), err.column());
            DataError::Codec(format!("unexpected layout at line {line}, column {column}"))
        })
}

fn list<'a>(data: &'a Value, name: &str) -> impl Iterator<Item = &'a Value> {
    data.get(name).and_then(Value::as_array).into_iter().flatten()
}

fn id_of(data: &Value) -> Option<Snowflake> {
    data.get("id").and_then(parse_snowflake_value)
}

pub(super) fn server_field<'a>(server: &'a Value, name: &str) -> Option<&'a Value> {
    let properties = server.get("properties").and_then(|properties| properties.get(name));
    properties.or_else(|| server.get(name))
}

fn has_only_changes(server: &Value) -> bool {
    server.get("data_mode").and_then(Value::as_str) == Some("partial")
}

fn is_unavailable(server: &Value) -> bool {
    server.get("unavailable").and_then(Value::as_bool) == Some(true)
}

pub(super) fn unknown_server(id: Snowflake) -> GuildRecord {
    GuildRecord {
        id,
        name: String::new(),
        icon: None,
        owner_id: 0,
        member_count: 0,
        features: Vec::new(),
        roles: BTreeMap::new(),
        hydration: HydrationLevel::Partial,
    }
}

pub(super) fn roles_of(server: &Value, id: Snowflake) -> BTreeMap<Snowflake, RoleRecord> {
    let roles = match server.get("roles") {
        Some(Value::Array(roles)) => roles.iter().collect(),
        Some(Value::Object(roles)) => roles.values().collect(),
        _ => Vec::new(),
    };
    let roles = roles.into_iter().filter_map(|role| parse_role(role, id));
    roles.map(|role| (role.id, role)).collect()
}

impl ShadowStore {
    pub(super) fn handle_ready(&self, data: &Value) {
        if let Some(user) = data.get("user").and_then(parse_user) {
            let before = self.current_user_id.swap(user.id, Ordering::AcqRel);
            if before != 0 && before != user.id {
                self.forget_other_account();
            }
            self.users.insert(user.id, user);
        }
        self.call.write().on_ready(data, now_ms());
        for user in list(data, "users").filter_map(parse_user) {
            self.users.insert(user.id, user);
        }

        self.forget_old_servers(data);
        for server in list(data, "guilds") {
            let Some(id) = id_of(server) else {
                continue;
            };
            if is_unavailable(server) {
                self.unavailable_guilds.insert(id);
                self.guilds.entry(id).or_insert_with(|| unknown_server(id));
            } else {
                self.handle_server(id, server);
            }
        }
        self.handle_merged_members(data);
        for channel in list(data, "private_channels").filter_map(|v| parse_channel(v, None)) {
            self.channels.insert(channel.id, channel);
        }
        self.fill_private_channels();
        if data.get("relationships").is_some_and(Value::is_array) {
            self.relationships.clear();
        }
        for relationship in list(data, "relationships") {
            self.handle_relationship_add(relationship);
        }
        self.handle_read_states(data);
        self.server_mutes.read_ready(data);
        for presence in list(data, "presences") {
            self.handle_presence_update(presence);
        }
        if let Some(sessions) = data.get("sessions") {
            self.handle_own_sessions(sessions);
        }
        self.cached.login_is_over(&self.unavailable_guilds);
        self.ready_seen.store(true, Ordering::Release);
        self.recalculate_hydration();
    }

    fn forget_other_account(&self) {
        self.guilds.clear();
        self.channels.clear();
        self.members.clear();
        self.read_states.clear();
        self.cached.is_another_account();
    }

    fn forget_old_servers(&self, data: &Value) {
        self.voice_states.clear();
        self.presences.clear();
        self.unavailable_guilds.clear();
        if !data.get("guilds").is_some_and(Value::is_array) {
            return;
        }
        let mut keeps_channels = HashSet::new();
        let mut listed = HashSet::new();
        for server in list(data, "guilds") {
            if let Some(id) = id_of(server) {
                listed.insert(id);
                if is_unavailable(server) || has_only_changes(server) {
                    keeps_channels.insert(id);
                }
            }
        }
        self.guilds.retain(|id, _| listed.contains(id));
        self.members.retain(|(server, _), _| listed.contains(server));
        self.channels
            .retain(|_, channel| channel.guild_id.is_none_or(|id| keeps_channels.contains(&id)));
    }

    pub(super) fn handle_ready_supplemental(&self, data: &Value) {
        for channel in list(data, "lazy_private_channels").filter_map(|v| parse_channel(v, None)) {
            self.channels.insert(channel.id, channel);
        }
        for server in list(data, "guilds") {
            let id = id_of(server);
            for state in list(server, "voice_states") {
                self.take_voice_state(state, id);
            }
        }
        self.handle_merged_members(data);
        self.handle_merged_presences(data);
        self.recalculate_hydration();
    }

    fn handle_merged_members(&self, data: &Value) {
        for (server, members) in list(data, "guilds").zip(list(data, "merged_members")) {
            let (Some(id), Some(members)) = (id_of(server), members.as_array()) else {
                continue;
            };
            for value in members {
                self.take_member(value, id);
            }
        }
    }

    fn take_member(&self, value: &Value, server: Snowflake) {
        if let Some(user) = value.get("user").and_then(parse_user) {
            self.users.insert(user.id, user);
        }
        if let Some(member) = parse_member(value, server) {
            self.members.insert((server, member.user_id), member);
        }
    }

    fn take_voice_state(&self, value: &Value, server: Option<Snowflake>) {
        let Some(mut state) = parse_voice_state(value) else {
            return;
        };
        state.guild_id = state.guild_id.or(server);
        if state.channel_id.is_some() {
            self.voice_states.insert(state.user_id, state);
        } else {
            self.voice_states.remove(&state.user_id);
        }
    }

    fn handle_read_states(&self, data: &Value) {
        let Some(read_state) = data.get("read_state") else {
            return;
        };
        if read_state.get("partial").and_then(Value::as_bool) != Some(true) {
            self.read_states.clear();
        }
        let entries = read_state.get("entries").unwrap_or(read_state).as_array();
        for entry in entries.into_iter().flatten() {
            let kind = entry.get("read_state_type").and_then(Value::as_u64);
            if kind.unwrap_or(0) == 0 {
                if let Some(record) = parse_read_state(entry) {
                    self.read_states.insert(record.channel_id, record);
                }
            }
        }
    }

    pub(super) fn handle_server(&self, id: Snowflake, server: &Value) {
        self.take_guild_expression_names(server);
        if has_only_changes(server) {
            self.handle_server_changes(id, server);
        } else {
            self.cached.came_whole(id);
            self.ingest_full_guild(server);
        }
    }

    fn handle_server_changes(&self, id: Snowflake, server: &Value) {
        let nothing = Value::Null;
        let changes = server.get("partial_updates").unwrap_or(&nothing);
        self.guilds.entry(id).or_insert_with(|| unknown_server(id));
        self.take_guild_expression_names(changes);
        self.fill_from_cache(id);
        if let Some(mut record) = self.guilds.get_mut(&id) {
            update_server(&mut record, server);
            for role in list(changes, "deleted_role_ids").filter_map(parse_snowflake_value) {
                self.cached.is_gone(role);
                record.roles.remove(&role);
            }
            for role in list(changes, "roles").filter_map(|v| parse_role(v, id)) {
                record.roles.insert(role.id, role);
            }
        }
        for channel in list(changes, "deleted_channel_ids").filter_map(parse_snowflake_value) {
            self.cached.is_gone(channel);
            self.channels.remove(&channel);
        }
        let channels = list(changes, "channels").chain(list(server, "threads"));
        for channel in channels.filter_map(|v| parse_channel(v, Some(id))) {
            self.channels.insert(channel.id, channel);
        }
        for member in list(server, "members") {
            self.take_member(member, id);
        }
        for state in list(server, "voice_states") {
            self.take_voice_state(state, Some(id));
        }
    }

    pub(super) fn handle_passive_update(&self, data: &Value) {
        let Some(server) = data.get("guild_id").and_then(parse_snowflake_value) else {
            return;
        };
        for update in list(data, "updated_channels") {
            let last = update.get("last_message_id").and_then(parse_snowflake_value);
            if let (Some(id), Some(last)) = (id_of(update), last) {
                if let Some(mut channel) = self.channels.get_mut(&id) {
                    channel.last_message_id = Some(last);
                }
            }
        }
        for member in list(data, "updated_members") {
            self.take_member(member, server);
        }
        for user in list(data, "removed_voice_states").filter_map(parse_snowflake_value) {
            self.voice_states
                .remove_if(&user, |_, state| state.guild_id == Some(server));
        }
        for state in list(data, "updated_voice_states") {
            self.take_voice_state(state, Some(server));
        }
    }

    pub(super) fn handle_call_create(&self, data: &Value) {
        for state in list(data, "voice_states") {
            self.take_voice_state(state, None);
        }
    }
}

pub(super) fn update_server(record: &mut GuildRecord, server: &Value) {
    if let Some(name) = server_field(server, "name").and_then(Value::as_str) {
        record.name = name.to_owned();
    }
    if let Some(icon) = server_field(server, "icon") {
        record.icon = icon.as_str().map(ToOwned::to_owned);
    }
    if let Some(owner) = server_field(server, "owner_id").and_then(parse_snowflake_value) {
        record.owner_id = owner;
    }
    if let Some(count) = server_field(server, "member_count").and_then(Value::as_u64) {
        record.member_count = count as u32;
    }
    if let Some(features) = server_field(server, "features").and_then(Value::as_array) {
        let features = features.iter().filter_map(Value::as_str);
        record.features = features.map(ToOwned::to_owned).collect();
    }
}
