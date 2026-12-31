use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Bound;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use dashmap::{DashMap, DashSet};
use parking_lot::RwLock;
use serde_json::Value;
use sunrise_abi::{
    ActivityRecord, ChannelRecord, CurrentCall, GuildRecord, HydrationLevel,
    MemberRecord, MessageEdit, MessageRecord, PresenceRecord, ReadStateRecord, RelationshipRecord,
    RoleRecord, ShadowStoreReader, ShadowStoreStats, Snowflake, TypingRecord, UserRecord,
    VoiceStateRecord,
};

use crate::current_call::{CallTracker, now_ms};
use crate::error::DataError;
use crate::presences::{Presences, own_presence, people_in};
use crate::proto::parse_snowflake_value;
use crate::server_mutes::ServerMutes;

mod cached;
mod expressions;
mod login;

pub use expressions::AllowedServer;
use login::update_server;

pub const DEFAULT_MESSAGE_LRU_CAPACITY: usize = 4_000;
pub const DEFAULT_DELETED_TOMBSTONE_CAP: usize = 16_000;
pub const DEFAULT_EDIT_HISTORY_CAP: usize = 4_000;
pub const MAX_MESSAGE_JSON_BYTES: usize = 8 * 1024 * 1024;
const DM_TYPES: [u8; 2] = [1, 3];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShadowEventKind {
    Ready,
    ReadySupplemental,
    GuildCreate,
    InitialGuild,
    PassiveUpdateV1,
    PassiveUpdateV2,
    CallCreate,
    GuildUpdate,
    GuildDelete,
    GuildRoleCreate,
    GuildRoleUpdate,
    GuildRoleDelete,
    ChannelCreate,
    ChannelUpdate,
    ChannelDelete,
    GuildMemberAdd,
    GuildMemberUpdate,
    GuildMemberRemove,
    MessageCreate,
    MessageUpdate,
    MessageDelete,
    MessageDeleteBulk,
    VoiceStateUpdate,
    PresenceUpdate,
    SessionsReplace,
    PresencesReplace,
    GuildMemberListUpdate,
    GuildMembersChunk,
    ThreadMemberListUpdate,
    ChannelRecipientAdd,
    ChannelRecipientRemove,
    RelationshipAdd,
    RelationshipRemove,
    TypingStart,
    MessageAck,
    UserGuildSettingsUpdate,
    UserUpdate,
    GuildStickersUpdate,
    GuildEmojisUpdate,
}

impl ShadowEventKind {
    fn from_name(name: &str) -> Option<Self> {
        let bytes = name.as_bytes();
        let len = bytes.len();
        if len > 32 {
            return None;
        }
        let mut buf = [0u8; 32];
        buf[..len].copy_from_slice(bytes);
        buf[..len].make_ascii_uppercase();
        match &buf[..len] {
            b"READY" => Some(Self::Ready),
            b"READY_SUPPLEMENTAL" => Some(Self::ReadySupplemental),
            b"GUILD_CREATE" => Some(Self::GuildCreate),
            b"INITIAL_GUILD" => Some(Self::InitialGuild),
            b"PASSIVE_UPDATE_V1" => Some(Self::PassiveUpdateV1),
            b"PASSIVE_UPDATE_V2" => Some(Self::PassiveUpdateV2),
            b"CALL_CREATE" => Some(Self::CallCreate),
            b"GUILD_UPDATE" => Some(Self::GuildUpdate),
            b"GUILD_DELETE" => Some(Self::GuildDelete),
            b"GUILD_ROLE_CREATE" => Some(Self::GuildRoleCreate),
            b"GUILD_ROLE_UPDATE" => Some(Self::GuildRoleUpdate),
            b"GUILD_ROLE_DELETE" => Some(Self::GuildRoleDelete),
            b"CHANNEL_CREATE" => Some(Self::ChannelCreate),
            b"CHANNEL_UPDATE" => Some(Self::ChannelUpdate),
            b"CHANNEL_DELETE" => Some(Self::ChannelDelete),
            b"GUILD_MEMBER_ADD" => Some(Self::GuildMemberAdd),
            b"GUILD_MEMBER_UPDATE" => Some(Self::GuildMemberUpdate),
            b"GUILD_MEMBER_REMOVE" => Some(Self::GuildMemberRemove),
            b"MESSAGE_CREATE" => Some(Self::MessageCreate),
            b"MESSAGE_UPDATE" => Some(Self::MessageUpdate),
            b"MESSAGE_DELETE" => Some(Self::MessageDelete),
            b"MESSAGE_DELETE_BULK" => Some(Self::MessageDeleteBulk),
            b"VOICE_STATE_UPDATE" => Some(Self::VoiceStateUpdate),
            b"PRESENCE_UPDATE" => Some(Self::PresenceUpdate),
            b"SESSIONS_REPLACE" => Some(Self::SessionsReplace),
            b"PRESENCES_REPLACE" => Some(Self::PresencesReplace),
            b"GUILD_MEMBER_LIST_UPDATE" => Some(Self::GuildMemberListUpdate),
            b"GUILD_MEMBERS_CHUNK" => Some(Self::GuildMembersChunk),
            b"THREAD_MEMBER_LIST_UPDATE" => Some(Self::ThreadMemberListUpdate),
            b"CHANNEL_RECIPIENT_ADD" => Some(Self::ChannelRecipientAdd),
            b"CHANNEL_RECIPIENT_REMOVE" => Some(Self::ChannelRecipientRemove),
            b"RELATIONSHIP_ADD" => Some(Self::RelationshipAdd),
            b"RELATIONSHIP_REMOVE" => Some(Self::RelationshipRemove),
            b"TYPING_START" => Some(Self::TypingStart),
            b"MESSAGE_ACK" => Some(Self::MessageAck),
            b"USER_GUILD_SETTINGS_UPDATE" => Some(Self::UserGuildSettingsUpdate),
            b"USER_UPDATE" => Some(Self::UserUpdate),
            b"GUILD_STICKERS_UPDATE" => Some(Self::GuildStickersUpdate),
            b"GUILD_EMOJIS_UPDATE" => Some(Self::GuildEmojisUpdate),
            _ => None,
        }
    }
}

struct ParsedLoadedMessage {
    author: UserRecord,
    message: MessageRecord,
    json: Arc<str>,
    expressions: Vec<(Snowflake, Box<str>)>,
}

struct LruNode {
    record: MessageRecord,
    json: Arc<str>,
    prev: Option<Snowflake>,
    next: Option<Snowflake>,
}

struct MessageLru {
    map: HashMap<Snowflake, LruNode>,
    live_by_channel: HashMap<Snowflake, BTreeSet<Snowflake>>,
    head: Option<Snowflake>,
    tail: Option<Snowflake>,
    capacity: usize,
    json_bytes: usize,
}

impl MessageLru {
    fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::new(),
            live_by_channel: HashMap::new(),
            head: None,
            tail: None,
            capacity: capacity.max(1),
            json_bytes: 0,
        }
    }

    fn get(&self, id: Snowflake) -> Option<&MessageRecord> {
        self.map.get(&id).map(|node| &node.record)
    }

    fn get_mut(&mut self, id: Snowflake) -> Option<&mut MessageRecord> {
        self.map.get_mut(&id).map(|node| &mut node.record)
    }

    fn len(&self) -> usize {
        self.map.len()
    }

    fn remove_live(&mut self, channel_id: Snowflake, id: Snowflake) {
        if let Some(ids) = self.live_by_channel.get_mut(&channel_id) {
            ids.remove(&id);
            if ids.is_empty() {
                self.live_by_channel.remove(&channel_id);
            }
        }
    }

    fn mark_deleted(&mut self, id: Snowflake) {
        if let Some(node) = self.map.get_mut(&id) {
            node.record.deleted = true;
            let channel_id = node.record.channel_id;
            self.remove_live(channel_id, id);
        }
    }

    fn unlink(&mut self, id: Snowflake) -> Option<LruNode> {
        let node = self.map.remove(&id)?;
        self.json_bytes -= node.json.len();
        self.remove_live(node.record.channel_id, id);
        match node.prev {
            Some(prev_id) => {
                if let Some(prev) = self.map.get_mut(&prev_id) {
                    prev.next = node.next;
                }
            }
            None => self.head = node.next,
        }
        match node.next {
            Some(next_id) => {
                if let Some(next) = self.map.get_mut(&next_id) {
                    next.prev = node.prev;
                }
            }
            None => self.tail = node.prev,
        }
        Some(node)
    }

    fn push_head(&mut self, id: Snowflake, record: MessageRecord, json: Arc<str>) {
        let old_head = self.head;
        self.json_bytes += json.len();
        if !record.deleted {
            self.live_by_channel
                .entry(record.channel_id)
                .or_default()
                .insert(id);
        }
        let node = LruNode {
            record,
            json,
            prev: None,
            next: old_head,
        };
        if let Some(head_id) = old_head {
            if let Some(head) = self.map.get_mut(&head_id) {
                head.prev = Some(id);
            }
        } else {
            self.tail = Some(id);
        }
        self.head = Some(id);
        self.map.insert(id, node);
    }

    fn upsert(&mut self, record: MessageRecord, json: Arc<str>) {
        let id = record.id;
        self.unlink(id);
        self.push_head(id, record, json);
        self.trim();
    }

    fn set_json(&mut self, id: Snowflake, json: Arc<str>) {
        if let Some(node) = self.map.get_mut(&id) {
            self.json_bytes = self.json_bytes - node.json.len() + json.len();
            node.json = json;
            self.trim();
        }
    }

    fn trim(&mut self) {
        while self.map.len() > self.capacity || self.json_bytes > MAX_MESSAGE_JSON_BYTES {
            match self.tail.filter(|_| self.map.len() > 1) {
                Some(tail) => self.unlink(tail),
                None => break,
            };
        }
    }
}

pub struct ShadowStore {
    current_user_id: AtomicU64,
    ready_seen: AtomicBool,
    hydration: RwLock<HydrationLevel>,
    unavailable_guilds: DashSet<Snowflake>,
    users: DashMap<Snowflake, UserRecord>,
    guilds: DashMap<Snowflake, GuildRecord>,
    channels: DashMap<Snowflake, ChannelRecord>,
    members: DashMap<(Snowflake, Snowflake), MemberRecord>,
    messages: RwLock<MessageLru>,
    voice_states: DashMap<Snowflake, VoiceStateRecord>,
    presences: Presences,
    relationships: DashMap<Snowflake, RelationshipRecord>,
    read_states: DashMap<Snowflake, ReadStateRecord>,
    server_mutes: ServerMutes,
    guild_expression_names: DashMap<Snowflake, Box<str>>,
    message_expression_names: RwLock<expressions::BoundedExpressionNames>,
    cached: cached::CachedRows,
    typing: DashMap<(Snowflake, Snowflake), TypingRecord>,
    deleted_messages: RwLock<HashSet<Snowflake>>,
    deleted_order: RwLock<std::collections::VecDeque<Snowflake>>,
    message_edits: RwLock<HashMap<Snowflake, Vec<MessageEdit>>>,
    edit_order: RwLock<std::collections::VecDeque<Snowflake>>,
    message_capacity: usize,
    call: RwLock<CallTracker>,
}

impl Default for ShadowStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ShadowStore {
    pub fn new() -> Self {
        Self::with_message_capacity(DEFAULT_MESSAGE_LRU_CAPACITY)
    }

    pub fn with_message_capacity(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            current_user_id: AtomicU64::new(0),
            ready_seen: AtomicBool::new(false),
            hydration: RwLock::new(HydrationLevel::Partial),
            unavailable_guilds: DashSet::new(),
            users: DashMap::new(),
            guilds: DashMap::new(),
            channels: DashMap::new(),
            members: DashMap::new(),
            messages: RwLock::new(MessageLru::new(cap)),
            voice_states: DashMap::new(),
            presences: Presences::default(),
            relationships: DashMap::new(),
            read_states: DashMap::new(),
            server_mutes: ServerMutes::default(),
            guild_expression_names: DashMap::new(),
            message_expression_names: RwLock::new(expressions::BoundedExpressionNames::new(cap)),
            cached: cached::CachedRows::default(),
            typing: DashMap::new(),
            deleted_messages: RwLock::new(HashSet::new()),
            deleted_order: RwLock::new(std::collections::VecDeque::new()),
            message_edits: RwLock::new(HashMap::new()),
            edit_order: RwLock::new(std::collections::VecDeque::new()),
            message_capacity: cap,
            call: RwLock::default(),
        }
    }

    pub fn server_ids(&self, include_muted: bool) -> Vec<Snowflake> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        let now_ms = now.as_millis() as i64;
        let ids = self.guilds.iter().map(|server| *server.key());
        ids.filter(|&id| include_muted || !self.server_mutes.is_muted(id, now_ms))
            .collect()
    }

    pub fn unread_dm_ids(&self) -> Vec<Snowflake> {
        let is_unread = |dm: &ChannelRecord| match self.read_states.get(&dm.id) {
            Some(read) => read.mention_count > 0 || read.last_message_id < dm.last_message_id,
            None => dm.last_message_id.is_some(),
        };
        self.channels
            .iter()
            .filter(|dm| dm.guild_id.is_none() && DM_TYPES.contains(&dm.channel_type))
            .filter(|dm| is_unread(dm))
            .map(|dm| dm.id)
            .collect()
    }

    pub fn message_capacity(&self) -> usize {
        self.message_capacity
    }

    pub fn hydration_level(&self) -> HydrationLevel {
        *self.hydration.read()
    }

    pub fn hydration_status(&self) -> &'static str {
        match *self.hydration.read() {
            HydrationLevel::Full => "full",
            HydrationLevel::Partial => "partial",
        }
    }

    pub fn pending_unavailable_guilds(&self) -> usize {
        self.unavailable_guilds.len()
    }

    pub fn get_guild_channels(&self, guild_id: Snowflake) -> Vec<ChannelRecord> {
        self.channels
            .iter()
            .filter(|entry| entry.value().guild_id == Some(guild_id))
            .map(|entry| entry.value().clone())
            .collect()
    }

    pub fn ingest_event(&self, event_name: &str, payload_json: &str) -> Result<(), DataError> {
        let Some(kind) = ShadowEventKind::from_name(event_name) else {
            return Ok(());
        };
        let value: Value = match kind {
            ShadowEventKind::Ready | ShadowEventKind::ReadySupplemental => {
                login::read_login_fields(payload_json)?
            }
            _ => serde_json::from_str(payload_json)?,
        };
        let unwrapped = value.get("d");
        let data = unwrapped.unwrap_or(&value);
        match kind {
            ShadowEventKind::Ready => self.handle_ready(data),
            ShadowEventKind::ReadySupplemental => self.handle_ready_supplemental(data),
            ShadowEventKind::GuildCreate | ShadowEventKind::InitialGuild => {
                self.handle_guild_create(data)
            }
            ShadowEventKind::PassiveUpdateV1 | ShadowEventKind::PassiveUpdateV2 => {
                self.handle_passive_update(data)
            }
            ShadowEventKind::CallCreate => self.handle_call_create(data),
            ShadowEventKind::GuildUpdate => self.handle_guild_update(data),
            ShadowEventKind::GuildDelete => self.handle_guild_delete(data),
            ShadowEventKind::GuildRoleCreate | ShadowEventKind::GuildRoleUpdate => {
                self.handle_role_upsert(data)
            }
            ShadowEventKind::GuildRoleDelete => self.handle_role_delete(data),
            ShadowEventKind::ChannelCreate | ShadowEventKind::ChannelUpdate => {
                self.handle_channel_upsert(data)
            }
            ShadowEventKind::ChannelDelete => self.handle_channel_delete(data),
            ShadowEventKind::GuildMemberAdd => self.handle_member_upsert(data, true),
            ShadowEventKind::GuildMemberUpdate => self.handle_member_upsert(data, false),
            ShadowEventKind::GuildMemberRemove => self.handle_member_remove(data),
            ShadowEventKind::MessageCreate => {
                let raw_json = unwrapped.is_none().then_some(payload_json);
                self.handle_message_create(data, raw_json);
            }
            ShadowEventKind::MessageUpdate => self.handle_message_update(data),
            ShadowEventKind::MessageDelete => self.handle_message_delete(data),
            ShadowEventKind::MessageDeleteBulk => self.handle_message_delete_bulk(data),
            ShadowEventKind::VoiceStateUpdate => self.handle_voice_state_update(data),
            ShadowEventKind::PresenceUpdate => self.handle_presence_update(data),
            ShadowEventKind::SessionsReplace => self.handle_own_sessions(data),
            ShadowEventKind::PresencesReplace => self.handle_people("PRESENCES_REPLACE", data),
            ShadowEventKind::GuildMemberListUpdate => {
                self.handle_people("GUILD_MEMBER_LIST_UPDATE", data)
            }
            ShadowEventKind::GuildMembersChunk => self.handle_people("GUILD_MEMBERS_CHUNK", data),
            ShadowEventKind::ThreadMemberListUpdate => {
                self.handle_people("THREAD_MEMBER_LIST_UPDATE", data)
            }
            ShadowEventKind::ChannelRecipientAdd => self.handle_recipient(data, true),
            ShadowEventKind::ChannelRecipientRemove => self.handle_recipient(data, false),
            ShadowEventKind::RelationshipAdd => self.handle_relationship_add(data),
            ShadowEventKind::RelationshipRemove => self.handle_relationship_remove(data),
            ShadowEventKind::TypingStart => self.handle_typing_start(data),
            ShadowEventKind::MessageAck => self.handle_message_ack(data),
            ShadowEventKind::UserGuildSettingsUpdate => self.server_mutes.read_update(data),
            ShadowEventKind::UserUpdate => self.handle_user_update(data),
            ShadowEventKind::GuildStickersUpdate => self.take_sticker_names(data),
            ShadowEventKind::GuildEmojisUpdate => self.take_emoji_names(data),
        }
        Ok(())
    }

    fn parse_loaded_message(
        &self,
        json: &str,
        last_channel: &mut Option<(Snowflake, Option<Snowflake>)>,
    ) -> Option<ParsedLoadedMessage> {
        let mut value: Value = serde_json::from_str(json).ok()?;
        let author = value.get("author").and_then(parse_user)?;
        let mut message = parse_message(&value)?;
        if message.channel_id == 0 {
            return None;
        }
        let mut modified = false;
        if message.guild_id.is_none() {
            let guild_id = match *last_channel {
                Some((cached_ch, cached_gid)) if cached_ch == message.channel_id => cached_gid,
                _ => {
                    let looked_up = self
                        .channels
                        .get(&message.channel_id)
                        .and_then(|channel| channel.guild_id);
                    *last_channel = Some((message.channel_id, looked_up));
                    looked_up
                }
            };
            message.guild_id = guild_id;
            if let (Some(guild_id), Some(fields)) = (message.guild_id, value.as_object_mut()) {
                fields.insert("guild_id".to_owned(), guild_id.to_string().into());
                modified = true;
            }
        }
        let mut raw_exprs = Vec::new();
        expressions::extract_message_expressions(&value, 0, &mut raw_exprs);
        let expressions = if raw_exprs.is_empty() {
            Vec::new()
        } else {
            raw_exprs
                .into_iter()
                .map(|(id, name)| (id, Box::<str>::from(name)))
                .collect()
        };
        let json: Arc<str> = if modified {
            value.to_string().into()
        } else {
            Arc::from(json)
        };
        Some(ParsedLoadedMessage {
            author,
            message,
            json,
            expressions,
        })
    }

    pub fn ingest_loaded_messages_batch<S: AsRef<str>>(&self, payloads: &[S]) -> Vec<Arc<str>> {
        if payloads.is_empty() {
            return Vec::new();
        }
        let mut last_channel = None;
        let mut parsed = Vec::with_capacity(payloads.len());
        for raw in payloads {
            if let Some(item) = self.parse_loaded_message(raw.as_ref(), &mut last_channel) {
                parsed.push(item);
            }
        }
        if parsed.is_empty() {
            return Vec::new();
        }
        {
            let deleted = self.deleted_messages.read();
            if !deleted.is_empty() {
                parsed.retain(|item| !deleted.contains(&item.message.id));
            }
        }
        if parsed.is_empty() {
            return Vec::new();
        }

        let mut out = Vec::with_capacity(parsed.len());
        let mut authors = Vec::with_capacity(parsed.len());
        let mut expressions_to_index = Vec::new();
        let mut edits_to_record = Vec::new();
        {
            let mut messages = self.messages.write();
            for item in parsed {
                let ParsedLoadedMessage {
                    author,
                    message,
                    json,
                    expressions,
                } = item;
                if let Some(known) = messages.get(message.id) {
                    if known.edited_timestamp >= message.edited_timestamp {
                        continue;
                    }
                    if known.content != message.content {
                        edits_to_record.push((
                            message.id,
                            MessageEdit {
                                edited_at: message.edited_timestamp.clone().unwrap_or_default(),
                                previous_content: known.content.clone(),
                                new_content: message.content.clone(),
                            },
                        ));
                    }
                }
                messages.upsert(message, json.clone());
                out.push(json);
                authors.push(author);
                if !expressions.is_empty() {
                    expressions_to_index.extend(expressions);
                }
            }
        }

        for author in authors {
            self.users.entry(author.id).or_insert(author);
        }
        self.index_message_expressions_batch(expressions_to_index);
        self.record_edits_batch(edits_to_record);
        out
    }

    pub fn ingest_loaded_message(&self, json: &str) -> Option<Arc<str>> {
        self.ingest_loaded_messages_batch(&[json])
            .into_iter()
            .next()
    }

    pub fn loaded_messages(&self, channel_id: Option<Snowflake>, limit: usize) -> Vec<Arc<str>> {
        if limit == 0 {
            return Vec::new();
        }
        let messages = self.messages.read();
        if let Some(channel_id) = channel_id {
            let Some(ids) = messages.live_by_channel.get(&channel_id) else {
                return Vec::new();
            };
            let mut out: Vec<Arc<str>> = ids
                .iter()
                .rev()
                .take(limit)
                .filter_map(|id| messages.map.get(id).map(|node| node.json.clone()))
                .collect();
            out.reverse();
            return out;
        }
        let mut found: Vec<&LruNode> = messages
            .map
            .values()
            .filter(|node| !node.record.deleted)
            .collect();
        found.sort_unstable_by_key(|node| node.record.id);
        found[found.len().saturating_sub(limit)..]
            .iter()
            .map(|node| node.json.clone())
            .collect()
    }

    pub fn has_message_between(&self, channel_id: Snowflake, older: Snowflake, newer: Snowflake) -> bool {
        if older >= newer {
            return false;
        }
        self.messages
            .read()
            .live_by_channel
            .get(&channel_id)
            .is_some_and(|set| {
                set.range((Bound::Excluded(older), Bound::Excluded(newer)))
                    .next()
                    .is_some()
            })
    }

    pub fn forget_message(&self, message_id: Snowflake) {
        self.messages.write().unlink(message_id);
        self.forget_edits(message_id);
    }

    pub fn forget_edits(&self, message_id: Snowflake) {
        self.message_edits.write().remove(&message_id);
        self.edit_order.write().retain(|id| *id != message_id);
    }

    pub fn message_json(&self, message_id: Snowflake) -> Option<Arc<str>> {
        Some(self.messages.read().map.get(&message_id)?.json.clone())
    }

    fn recalculate_hydration(&self) {
        let is_partial = |server: &GuildRecord| server.hydration == HydrationLevel::Partial;
        if self.ready_seen.load(Ordering::Acquire)
            && self.unavailable_guilds.is_empty()
            && !self.guilds.iter().any(|server| is_partial(server.value()))
        {
            *self.hydration.write() = HydrationLevel::Full;
        } else {
            *self.hydration.write() = HydrationLevel::Partial;
        }
    }

    fn handle_guild_create(&self, data: &Value) {
        if let Some(gid) = data.get("id").and_then(parse_snowflake_value) {
            self.handle_server(gid, data);
            self.unavailable_guilds.remove(&gid);
        }
        self.recalculate_hydration();
    }

    fn ingest_full_guild(&self, data: &Value) {
        let Some(gid) = data.get("id").and_then(parse_snowflake_value) else {
            return;
        };
        let mut roles = BTreeMap::new();
        if let Some(role_arr) = data.get("roles").and_then(Value::as_array) {
            for r_val in role_arr {
                if let Some(role) = parse_role(r_val, gid) {
                    roles.insert(role.id, role);
                }
            }
        }
        let member_count = data
            .get("member_count")
            .and_then(Value::as_u64)
            .unwrap_or_else(|| {
                data.get("members")
                    .and_then(Value::as_array)
                    .map(|a| a.len() as u64)
                    .unwrap_or(0)
            }) as u32;
        let mut record = GuildRecord {
            id: gid,
            name: String::new(),
            icon: None,
            owner_id: 0,
            member_count,
            features: Vec::new(),
            roles,
            hydration: HydrationLevel::Full,
        };
        update_server(&mut record, data);
        self.guilds.insert(gid, record);

        if let Some(channels) = data.get("channels").and_then(Value::as_array) {
            for ch in channels.iter().filter_map(|v| parse_channel(v, Some(gid))) {
                self.channels.insert(ch.id, ch);
            }
        }
        if let Some(threads) = data.get("threads").and_then(Value::as_array) {
            for ch in threads.iter().filter_map(|v| parse_channel(v, Some(gid))) {
                self.channels.insert(ch.id, ch);
            }
        }
        if let Some(members) = data.get("members").and_then(Value::as_array) {
            for m_val in members {
                if let Some(user) = m_val.get("user").and_then(parse_user) {
                    self.users.insert(user.id, user);
                }
                if let Some(member) = parse_member(m_val, gid) {
                    self.members.insert((gid, member.user_id), member);
                }
            }
        }
        if let Some(voice_states) = data.get("voice_states").and_then(Value::as_array) {
            for vs_val in voice_states {
                if let Some(mut vs) = parse_voice_state(vs_val) {
                    vs.guild_id = Some(gid);
                    if vs.channel_id.is_some() {
                        self.voice_states.insert(vs.user_id, vs);
                    } else {
                        self.voice_states.remove(&vs.user_id);
                    }
                }
            }
        }
        if let Some(presences) = data.get("presences").and_then(Value::as_array) {
            for p_val in presences {
                if let Some(mut p) = parse_presence(p_val) {
                    p.guild_id = Some(gid);
                    self.presences.set(p);
                }
            }
        }
    }

    fn handle_guild_update(&self, data: &Value) {
        let Some(gid) = data.get("id").and_then(parse_snowflake_value) else {
            return;
        };
        if let Some(mut existing) = self.guilds.get_mut(&gid) {
            update_server(&mut existing, data);
            if let Some(roles) = data.get("roles").and_then(Value::as_array) {
                let mut map = BTreeMap::new();
                for r in roles.iter().filter_map(|v| parse_role(v, gid)) {
                    map.insert(r.id, r);
                }
                existing.roles = map;
            }
        } else {
            self.ingest_full_guild(data);
        }
    }

    fn handle_guild_delete(&self, data: &Value) {
        let Some(gid) = data.get("id").and_then(parse_snowflake_value) else {
            return;
        };
        let unavailable = data
            .get("unavailable")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if unavailable {
            self.unavailable_guilds.insert(gid);
            if let Some(mut g) = self.guilds.get_mut(&gid) {
                g.hydration = HydrationLevel::Partial;
            }
            self.recalculate_hydration();
            return;
        }
        self.unavailable_guilds.remove(&gid);
        self.guilds.remove(&gid);
        self.channels.retain(|_, ch| ch.guild_id != Some(gid));
        self.members.retain(|(g, _), _| *g != gid);
        self.voice_states.retain(|_, vs| vs.guild_id != Some(gid));
        self.recalculate_hydration();
    }

    fn handle_role_upsert(&self, data: &Value) {
        let Some(gid) = data.get("guild_id").and_then(parse_snowflake_value) else {
            return;
        };
        let Some(role_val) = data.get("role") else {
            return;
        };
        let Some(role) = parse_role(role_val, gid) else {
            return;
        };
        if let Some(mut guild) = self.guilds.get_mut(&gid) {
            guild.roles.insert(role.id, role);
        }
    }

    fn handle_role_delete(&self, data: &Value) {
        let Some(gid) = data.get("guild_id").and_then(parse_snowflake_value) else {
            return;
        };
        let Some(rid) = data.get("role_id").and_then(parse_snowflake_value) else {
            return;
        };
        self.cached.is_gone(rid);
        if let Some(mut guild) = self.guilds.get_mut(&gid) {
            guild.roles.remove(&rid);
        }
    }

    fn handle_channel_upsert(&self, data: &Value) {
        let guild_hint = data.get("guild_id").and_then(parse_snowflake_value);
        if let Some(mut channel) = parse_channel(data, guild_hint) {
            if channel.recipient_ids.is_empty() {
                if let Some(known) = self.channels.get(&channel.id) {
                    channel.recipient_ids = known.recipient_ids.clone();
                }
            }
            self.channels.insert(channel.id, channel);
        }
        let recipients = data.get("recipients").and_then(Value::as_array);
        for user in recipients.into_iter().flatten().filter_map(parse_user) {
            self.users.insert(user.id, user);
        }
    }

    fn handle_recipient(&self, data: &Value, has_joined: bool) {
        let channel = data.get("channel_id").and_then(parse_snowflake_value);
        let user = data.get("user").and_then(parse_user);
        let Some((channel, user)) = channel.zip(user) else {
            return;
        };
        if let Some(mut channel) = self.channels.get_mut(&channel) {
            channel.recipient_ids.retain(|known| *known != user.id);
            if has_joined {
                channel.recipient_ids.push(user.id);
            }
        }
        self.users.insert(user.id, user);
    }

    fn handle_channel_delete(&self, data: &Value) {
        if let Some(cid) = data.get("id").and_then(parse_snowflake_value) {
            self.cached.is_gone(cid);
            self.channels.remove(&cid);
            self.read_states.remove(&cid);
        }
    }

    fn handle_member_upsert(&self, data: &Value, is_add: bool) {
        let Some(gid) = data.get("guild_id").and_then(parse_snowflake_value) else {
            return;
        };
        if let Some(user) = data.get("user").and_then(parse_user) {
            self.users.insert(user.id, user);
        }
        if let Some(member) = parse_member(data, gid) {
            let is_new = self.members.insert((gid, member.user_id), member).is_none();
            if is_add && is_new {
                if let Some(mut guild) = self.guilds.get_mut(&gid) {
                    guild.member_count = guild.member_count.saturating_add(1);
                }
            }
        }
    }

    fn handle_member_remove(&self, data: &Value) {
        let Some(gid) = data.get("guild_id").and_then(parse_snowflake_value) else {
            return;
        };
        let uid = data
            .get("user")
            .and_then(|u| u.get("id"))
            .or_else(|| data.get("user_id"))
            .and_then(parse_snowflake_value);
        if let Some(uid) = uid {
            self.members.remove(&(gid, uid));
        }
    }

    fn handle_message_create(&self, data: &Value, raw_json: Option<&str>) {
        if let Some(author) = data.get("author").and_then(parse_user) {
            let author_id = author.id;
            self.users.insert(author_id, author);
            if let Some(cid) = data.get("channel_id").and_then(parse_snowflake_value) {
                self.typing.remove(&(cid, author_id));
            }
            if let (Some(gid), Some(member_val)) = (
                data.get("guild_id").and_then(parse_snowflake_value),
                data.get("member"),
            ) {
                if let Some(mut member) = parse_member(member_val, gid) {
                    if member.user_id == 0 {
                        member.user_id = author_id;
                    }
                    self.members.insert((gid, member.user_id), member);
                }
            }
        }
        if let Some(msg) = parse_message(data) {
            if let Some(mut ch) = self.channels.get_mut(&msg.channel_id) {
                ch.last_message_id = Some(msg.id);
            }
            self.index_message_expressions(data);
            self.insert_message_record(msg, data, raw_json);
        }
    }

    fn insert_message_record(&self, mut msg: MessageRecord, data: &Value, raw_json: Option<&str>) {
        let is_deleted = self.deleted_messages.read().contains(&msg.id);
        if is_deleted {
            msg.deleted = true;
        }
        let json: Arc<str> = match raw_json {
            Some(raw) => Arc::from(raw),
            None => data.to_string().into(),
        };
        self.messages.write().upsert(msg, json);
    }

    fn handle_message_update(&self, data: &Value) {
        let Some(msg_id) = data.get("id").and_then(parse_snowflake_value) else {
            return;
        };
        self.index_message_expressions(data);
        let mut edit_to_record: Option<MessageEdit> = None;
        {
            let mut lru = self.messages.write();
            if let Some(existing) = lru.get_mut(msg_id) {
                if let Some(new_content) = data.get("content").and_then(Value::as_str) {
                    if new_content != existing.content {
                        let edited_at = data
                            .get("edited_timestamp")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        edit_to_record = Some(MessageEdit {
                            edited_at: edited_at.clone(),
                            previous_content: existing.content.clone(),
                            new_content: new_content.to_string(),
                        });
                        existing.content = new_content.to_string();
                        if !edited_at.is_empty() {
                            existing.edited_timestamp = Some(edited_at);
                        }
                    }
                } else if let Some(edited_at) = data.get("edited_timestamp").and_then(Value::as_str)
                {
                    existing.edited_timestamp = Some(edited_at.to_string());
                }
                if let Some(attachments) = data.get("attachments") {
                    existing.attachments_json =
                        serde_json::to_string(attachments).unwrap_or_else(|_| "[]".to_string());
                }
                if let Some(embeds) = data.get("embeds") {
                    existing.embeds_json =
                        serde_json::to_string(embeds).unwrap_or_else(|_| "[]".to_string());
                }
            }
            let json = lru.map.get(&msg_id).and_then(|node| with_update(&node.json, data));
            if let Some(json) = json {
                lru.set_json(msg_id, json);
            }
        }
        if let Some(edit) = edit_to_record {
            self.record_edit(msg_id, edit);
        }
    }

    fn record_edit(&self, msg_id: Snowflake, edit: MessageEdit) {
        let mut edits = self.message_edits.write();
        if !edits.contains_key(&msg_id) {
            let mut order = self.edit_order.write();
            if order.len() >= DEFAULT_EDIT_HISTORY_CAP {
                if let Some(oldest) = order.pop_front() {
                    edits.remove(&oldest);
                }
            }
            order.push_back(msg_id);
        }
        edits.entry(msg_id).or_default().push(edit);
    }

    fn record_edits_batch(&self, batch: Vec<(Snowflake, MessageEdit)>) {
        if batch.is_empty() {
            return;
        }
        let mut edits = self.message_edits.write();
        let mut order = self.edit_order.write();
        for (msg_id, edit) in batch {
            if !edits.contains_key(&msg_id) {
                if order.len() >= DEFAULT_EDIT_HISTORY_CAP {
                    if let Some(oldest) = order.pop_front() {
                        edits.remove(&oldest);
                    }
                }
                order.push_back(msg_id);
            }
            edits.entry(msg_id).or_default().push(edit);
        }
    }

    pub fn mark_message_deleted(&self, msg_id: Snowflake) {
        {
            let mut deleted = self.deleted_messages.write();
            if deleted.insert(msg_id) {
                let mut order = self.deleted_order.write();
                if order.len() >= DEFAULT_DELETED_TOMBSTONE_CAP {
                    if let Some(oldest) = order.pop_front() {
                        deleted.remove(&oldest);
                    }
                }
                order.push_back(msg_id);
            }
        }
        self.messages.write().mark_deleted(msg_id);
    }

    fn handle_message_delete(&self, data: &Value) {
        if let Some(msg_id) = data.get("id").and_then(parse_snowflake_value) {
            self.mark_message_deleted(msg_id);
        }
    }

    fn handle_message_delete_bulk(&self, data: &Value) {
        if let Some(ids) = data.get("ids").and_then(Value::as_array) {
            for id_val in ids {
                if let Some(msg_id) = parse_snowflake_value(id_val) {
                    self.mark_message_deleted(msg_id);
                }
            }
        }
    }

    fn handle_voice_state_update(&self, data: &Value) {
        let Some(vs) = parse_voice_state(data) else {
            return;
        };
        if self.current_user_id() == Some(vs.user_id) {
            self.call.write().on_voice_state(&vs, data, now_ms());
        }
        if vs.channel_id.is_some() {
            self.voice_states.insert(vs.user_id, vs);
        } else {
            self.voice_states.remove(&vs.user_id);
        }
    }

    fn handle_merged_presences(&self, data: &Value) {
        if let Some(merged_presences) = data.get("merged_presences") {
            if let Some(friends) = merged_presences.get("friends").and_then(Value::as_array) {
                for p in friends {
                    self.handle_presence_update(p);
                }
            }
            if let Some(guild_lists) = merged_presences.get("guilds").and_then(Value::as_array) {
                for list in guild_lists {
                    if let Some(arr) = list.as_array() {
                        for p in arr {
                            self.handle_presence_update(p);
                        }
                    }
                }
            }
        }
    }

    fn handle_people(&self, event: &str, data: &Value) {
        for person in people_in(event, data) {
            let user = person.user.and_then(parse_user);
            if let Some(user) = user.filter(|user| !user.username.is_empty()) {
                self.users.insert(user.id, user);
            }
            match person.presence {
                Some(presence) => self.presences.set(parse_presence_of(person.id, presence)),
                None => self.presences.set_offline(person.id),
            }
        }
    }

    fn handle_own_sessions(&self, sessions: &Value) {
        let own = self
            .current_user_id()
            .and_then(|user| own_presence(user, sessions));
        if let Some(own) = own {
            self.presences.set(own);
        }
    }

    pub fn take_changed_presences(&self) -> Vec<Snowflake> {
        self.presences.take_changed()
    }

    fn handle_presence_update(&self, data: &Value) {
        if let Some(user) = data.get("user").and_then(parse_user) {
            if !user.username.is_empty() {
                self.users.insert(user.id, user);
            }
        }
        if let Some(presence) = parse_presence(data) {
            self.presences.set(presence);
        }
    }

    fn handle_relationship_add(&self, data: &Value) {
        if let Some(user) = data.get("user").and_then(parse_user) {
            self.users.insert(user.id, user);
        }
        if let Some(rel) = parse_relationship(data) {
            self.relationships.insert(rel.id, rel);
        }
    }

    fn handle_relationship_remove(&self, data: &Value) {
        if let Some(id) = data.get("id").and_then(parse_snowflake_value) {
            self.relationships.remove(&id);
        }
    }

    fn handle_typing_start(&self, data: &Value) {
        let Some(channel_id) = data.get("channel_id").and_then(parse_snowflake_value) else {
            return;
        };
        let Some(user_id) = data.get("user_id").and_then(parse_snowflake_value) else {
            return;
        };
        if let Some(member_val) = data.get("member") {
            if let Some(user) = member_val.get("user").and_then(parse_user) {
                self.users.insert(user.id, user);
            }
            if let Some(gid) = data.get("guild_id").and_then(parse_snowflake_value) {
                if let Some(member) = parse_member(member_val, gid) {
                    self.members.insert((gid, member.user_id), member);
                }
            }
        }
        let raw_ts = data.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
        let timestamp_ms = if raw_ts < 10_000_000_000 {
            raw_ts.saturating_mul(1000)
        } else {
            raw_ts
        };
        self.typing.insert(
            (channel_id, user_id),
            TypingRecord {
                channel_id,
                user_id,
                timestamp_ms,
            },
        );
    }

    fn handle_message_ack(&self, data: &Value) {
        let Some(channel_id) = data.get("channel_id").and_then(parse_snowflake_value) else {
            return;
        };
        let last_message_id = data.get("message_id").and_then(parse_snowflake_value);
        let mention_count = data
            .get("mention_count")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32;
        self.read_states.insert(
            channel_id,
            ReadStateRecord {
                channel_id,
                last_message_id,
                mention_count,
            },
        );
    }

    fn handle_user_update(&self, data: &Value) {
        if let Some(user) = parse_user(data) {
            self.users.insert(user.id, user);
        }
    }
}

impl ShadowStoreReader for ShadowStore {
    fn get_user(&self, user_id: Snowflake) -> Option<UserRecord> {
        self.users.get(&user_id).map(|v| v.clone())
    }

    fn get_guild(&self, guild_id: Snowflake) -> Option<GuildRecord> {
        self.guilds.get(&guild_id).map(|v| v.clone())
    }

    fn get_channel(&self, channel_id: Snowflake) -> Option<ChannelRecord> {
        self.channels.get(&channel_id).map(|v| v.clone())
    }

    fn get_member(&self, guild_id: Snowflake, user_id: Snowflake) -> Option<MemberRecord> {
        self.members.get(&(guild_id, user_id)).map(|v| v.clone())
    }

    fn get_message(&self, message_id: Snowflake) -> Option<MessageRecord> {
        self.messages.read().get(message_id).cloned()
    }

    fn get_voice_state(&self, user_id: Snowflake) -> Option<VoiceStateRecord> {
        self.voice_states.get(&user_id).map(|v| v.clone())
    }

    fn current_call(&self) -> Option<CurrentCall> {
        self.call.read().current()
    }

    fn get_presence(&self, user_id: Snowflake) -> Option<PresenceRecord> {
        self.presences.get(user_id)
    }

    fn list_presences(&self) -> Vec<PresenceRecord> {
        self.presences.all()
    }

    fn get_relationships(&self) -> Vec<RelationshipRecord> {
        self.relationships
            .iter()
            .map(|entry| entry.value().clone())
            .collect()
    }

    fn get_relationship(&self, user_id: Snowflake) -> Option<RelationshipRecord> {
        if let Some(entry) = self.relationships.get(&user_id) {
            if entry.user_id == user_id {
                return Some(entry.clone());
            }
        }
        self.relationships
            .iter()
            .find(|entry| entry.value().user_id == user_id)
            .map(|entry| entry.value().clone())
    }

    fn get_users(&self, ids: &[Snowflake]) -> Vec<UserRecord> {
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            if let Some(user) = self.users.get(&id) {
                out.push(user.clone());
            }
        }
        out
    }

    fn get_guilds(&self, ids: &[Snowflake]) -> Vec<GuildRecord> {
        let mut out = Vec::with_capacity(ids.len());
        for &id in ids {
            if let Some(guild) = self.guilds.get(&id) {
                out.push(guild.clone());
            }
        }
        out
    }

    fn find_dm_channel(&self, user_id: Snowflake) -> Option<ChannelRecord> {
        self.channels
            .iter()
            .find(|entry| {
                let ch = entry.value();
                ch.channel_type == 1
                    && ch.guild_id.is_none()
                    && ch.recipient_ids.contains(&user_id)
            })
            .map(|entry| entry.value().clone())
    }

    fn is_message_deleted(&self, message_id: Snowflake) -> bool {
        self.deleted_messages.read().contains(&message_id)
    }

    fn get_message_edits(&self, message_id: Snowflake) -> Vec<MessageEdit> {
        self.message_edits
            .read()
            .get(&message_id)
            .cloned()
            .unwrap_or_default()
    }

    fn current_user_id(&self) -> Option<Snowflake> {
        let id = self.current_user_id.load(Ordering::Acquire);
        if id == 0 { None } else { Some(id) }
    }

    fn get_read_state(&self, channel_id: Snowflake) -> Option<ReadStateRecord> {
        self.read_states.get(&channel_id).map(|v| v.clone())
    }

    fn get_typing(&self, channel_id: Snowflake) -> Vec<TypingRecord> {
        let mut out: Vec<TypingRecord> = self
            .typing
            .iter()
            .filter(|entry| entry.key().0 == channel_id)
            .map(|entry| entry.value().clone())
            .collect();
        out.sort_by_key(|rec| rec.timestamp_ms);
        out
    }

    fn stats(&self) -> ShadowStoreStats {
        ShadowStoreStats {
            users: self.users.len(),
            guilds: self.guilds.len(),
            channels: self.channels.len(),
            members: self.members.len(),
            messages: self.messages.read().len(),
            voice_states: self.voice_states.len(),
            presences: self.presences.len(),
            relationships: self.relationships.len(),
            deleted_messages: self.deleted_messages.read().len(),
            edited_messages: self.message_edits.read().len(),
        }
    }
}

fn parse_user(val: &Value) -> Option<UserRecord> {
    let id = val.get("id").and_then(parse_snowflake_value)?;
    Some(UserRecord {
        id,
        username: val
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        discriminator: val
            .get("discriminator")
            .and_then(Value::as_str)
            .unwrap_or("0")
            .to_string(),
        global_name: val
            .get("global_name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        avatar: val
            .get("avatar")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        bot: val.get("bot").and_then(Value::as_bool).unwrap_or(false),
        public_flags: val.get("public_flags").and_then(Value::as_u64).unwrap_or(0),
    })
}

fn parse_role(val: &Value, guild_id: Snowflake) -> Option<RoleRecord> {
    let id = val.get("id").and_then(parse_snowflake_value)?;
    let permissions = val
        .get("permissions")
        .and_then(parse_snowflake_value)
        .unwrap_or(0);
    Some(RoleRecord {
        id,
        guild_id,
        name: val
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        color: val.get("color").and_then(Value::as_u64).unwrap_or(0) as u32,
        position: val.get("position").and_then(Value::as_i64).unwrap_or(0) as i32,
        permissions,
        hoist: val.get("hoist").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn parse_channel(val: &Value, guild_hint: Option<Snowflake>) -> Option<ChannelRecord> {
    let id = val.get("id").and_then(parse_snowflake_value)?;
    Some(ChannelRecord {
        id,
        guild_id: val
            .get("guild_id")
            .and_then(parse_snowflake_value)
            .or(guild_hint),
        channel_type: val.get("type").and_then(Value::as_u64).unwrap_or(0) as u8,
        name: val
            .get("name")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        topic: val
            .get("topic")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        position: val
            .get("position")
            .and_then(Value::as_i64)
            .map(|p| p as i32),
        parent_id: val.get("parent_id").and_then(parse_snowflake_value),
        nsfw: val.get("nsfw").and_then(Value::as_bool).unwrap_or(false),
        last_message_id: val.get("last_message_id").and_then(parse_snowflake_value),
        recipient_ids: parse_recipients(val),
    })
}

fn parse_recipients(channel: &Value) -> Vec<Snowflake> {
    let list = |name: &str| channel.get(name).and_then(Value::as_array);
    if let Some(ids) = list("recipient_ids") {
        return ids.iter().filter_map(parse_snowflake_value).collect();
    }
    let users = list("recipients").into_iter().flatten();
    users.filter_map(|user| user.get("id").and_then(parse_snowflake_value)).collect()
}

fn parse_member(val: &Value, guild_id: Snowflake) -> Option<MemberRecord> {
    let user_id = val
        .get("user")
        .and_then(|u| u.get("id"))
        .or_else(|| val.get("user_id"))
        .and_then(parse_snowflake_value)?;
    let roles = val
        .get("roles")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_snowflake_value).collect())
        .unwrap_or_default();
    Some(MemberRecord {
        guild_id,
        user_id,
        nick: val
            .get("nick")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        avatar: val
            .get("avatar")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        roles,
        joined_at: val
            .get("joined_at")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        communication_disabled_until: val
            .get("communication_disabled_until")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    })
}

fn with_update(json: &str, update: &Value) -> Option<Arc<str>> {
    let mut message: Value = serde_json::from_str(json).ok()?;
    let fields = message.as_object_mut()?;
    for (key, value) in update.as_object()? {
        fields.insert(key.clone(), value.clone());
    }
    Some(message.to_string().into())
}

fn parse_message(val: &Value) -> Option<MessageRecord> {
    let id = val.get("id").and_then(parse_snowflake_value)?;
    let channel_id = val
        .get("channel_id")
        .and_then(parse_snowflake_value)
        .unwrap_or(0);
    let author_id = val
        .get("author")
        .and_then(|a| a.get("id"))
        .or_else(|| val.get("author_id"))
        .and_then(parse_snowflake_value)
        .unwrap_or(0);
    let referenced_message_id = val
        .get("message_reference")
        .and_then(|r| r.get("message_id"))
        .and_then(parse_snowflake_value);
    Some(MessageRecord {
        id,
        channel_id,
        guild_id: val.get("guild_id").and_then(parse_snowflake_value),
        author_id,
        content: val
            .get("content")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        timestamp: val
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        edited_timestamp: val
            .get("edited_timestamp")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        message_type: val.get("type").and_then(Value::as_u64).unwrap_or(0) as u8,
        referenced_message_id,
        attachments_json: val
            .get("attachments")
            .and_then(|v| serde_json::to_string(v).ok())
            .unwrap_or_else(|| "[]".to_string()),
        embeds_json: val
            .get("embeds")
            .and_then(|v| serde_json::to_string(v).ok())
            .unwrap_or_else(|| "[]".to_string()),
        deleted: false,
        received_at_ms: val.get("received_at_ms").and_then(Value::as_u64),
    })
}

fn parse_voice_state(val: &Value) -> Option<VoiceStateRecord> {
    let user_id = val.get("user_id").and_then(parse_snowflake_value)?;
    Some(VoiceStateRecord {
        guild_id: val.get("guild_id").and_then(parse_snowflake_value),
        channel_id: val.get("channel_id").and_then(parse_snowflake_value),
        user_id,
        session_id: val
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        deaf: val.get("deaf").and_then(Value::as_bool).unwrap_or(false),
        mute: val.get("mute").and_then(Value::as_bool).unwrap_or(false),
        self_deaf: val
            .get("self_deaf")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        self_mute: val
            .get("self_mute")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        self_stream: val
            .get("self_stream")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        self_video: val
            .get("self_video")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

pub(crate) fn parse_presence(val: &Value) -> Option<PresenceRecord> {
    let user_id = val
        .get("user")
        .and_then(|u| u.get("id"))
        .or_else(|| val.get("user_id"))
        .and_then(parse_snowflake_value)?;
    Some(parse_presence_of(user_id, val))
}

fn parse_presence_of(user_id: Snowflake, val: &Value) -> PresenceRecord {
    let on_device = |device: &str| {
        let status = val.get("client_status")?.get(device)?.as_str()?;
        Some(status.to_owned())
    };
    let activities = val
        .get("activities")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|act| ActivityRecord {
                    name: act
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    activity_type: act.get("type").and_then(Value::as_u64).unwrap_or(0) as u8,
                    details: act
                        .get("details")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    state: act
                        .get("state")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    start_ms: act
                        .get("timestamps")
                        .and_then(|t| t.get("start"))
                        .and_then(Value::as_u64),
                    end_ms: act
                        .get("timestamps")
                        .and_then(|t| t.get("end"))
                        .and_then(Value::as_u64),
                })
                .collect()
        })
        .unwrap_or_default();
    PresenceRecord {
        user_id,
        guild_id: val.get("guild_id").and_then(parse_snowflake_value),
        status: val
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("offline")
            .to_string(),
        desktop_status: on_device("desktop"),
        mobile_status: on_device("mobile"),
        web_status: on_device("web"),
        embedded_status: on_device("embedded"),
        vr_status: on_device("vr"),
        activities,
    }
}

fn parse_relationship(val: &Value) -> Option<RelationshipRecord> {
    let id = val.get("id").and_then(parse_snowflake_value)?;
    let user_id = val
        .get("user_id")
        .or_else(|| val.get("user").and_then(|u| u.get("id")))
        .and_then(parse_snowflake_value)
        .unwrap_or(id);
    Some(RelationshipRecord {
        id,
        relationship_type: val.get("type").and_then(Value::as_u64).unwrap_or(0) as u8,
        nickname: val
            .get("nickname")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        user_id,
    })
}

fn parse_read_state(val: &Value) -> Option<ReadStateRecord> {
    let channel_id = val
        .get("id")
        .or_else(|| val.get("channel_id"))
        .and_then(parse_snowflake_value)?;
    Some(ReadStateRecord {
        channel_id,
        last_message_id: val.get("last_message_id").and_then(parse_snowflake_value),
        mention_count: val
            .get("mention_count")
            .and_then(Value::as_u64)
            .unwrap_or(0) as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_message(channel_id: Snowflake, id: Snowflake, deleted: bool) -> MessageRecord {
        MessageRecord {
            id,
            channel_id,
            guild_id: None,
            author_id: 1,
            content: String::new(),
            timestamp: String::new(),
            edited_timestamp: None,
            message_type: 0,
            referenced_message_id: None,
            attachments_json: "[]".to_string(),
            embeds_json: "[]".to_string(),
            deleted,
            received_at_ms: None,
        }
    }

    #[test]
    fn live_by_channel_tracks_inserts_deletes_unlinks_and_evictions() {
        let mut lru = MessageLru::new(3);
        lru.upsert(test_message(10, 100, false), Arc::from("{}"));
        lru.upsert(test_message(10, 200, false), Arc::from("{}"));
        lru.upsert(test_message(20, 300, true), Arc::from("{}"));
        assert_eq!(lru.live_by_channel.len(), 1);
        assert_eq!(
            lru.live_by_channel[&10].iter().copied().collect::<Vec<_>>(),
            vec![100, 200]
        );
        assert!(!lru.live_by_channel.contains_key(&20));

        // Capacity eviction removes tail (100) from live_by_channel.
        lru.upsert(test_message(30, 400, false), Arc::from("{}"));
        assert_eq!(
            lru.live_by_channel[&10].iter().copied().collect::<Vec<_>>(),
            vec![200]
        );
        assert_eq!(
            lru.live_by_channel[&30].iter().copied().collect::<Vec<_>>(),
            vec![400]
        );

        // mark_deleted removes entry and cleans up empty channel key.
        lru.mark_deleted(200);
        assert!(!lru.live_by_channel.contains_key(&10));
        assert!(lru.get(200).unwrap().deleted);

        // unlink (forget_message path) removes entry and cleans up empty channel key.
        lru.unlink(400);
        assert!(lru.live_by_channel.is_empty());

        // Byte-budget eviction removes older entries and cleans up empty channel keys.
        let mut budgeted = MessageLru::new(10);
        let big: Arc<str> = "x".repeat(MAX_MESSAGE_JSON_BYTES / 2 + 1).into();
        budgeted.upsert(test_message(1, 10, false), big.clone());
        budgeted.upsert(test_message(2, 20, false), big);
        assert!(!budgeted.live_by_channel.contains_key(&1));
        assert_eq!(
            budgeted.live_by_channel[&2]
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            vec![20]
        );
    }
}
