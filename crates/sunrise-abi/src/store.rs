use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub type Snowflake = u64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HydrationLevel {
    Partial,
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserRecord {
    pub id: Snowflake,
    pub username: String,
    pub discriminator: String,
    pub global_name: Option<String>,
    pub avatar: Option<String>,
    pub bot: bool,
    pub public_flags: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoleRecord {
    pub id: Snowflake,
    pub guild_id: Snowflake,
    pub name: String,
    pub color: u32,
    pub position: i32,
    pub permissions: u64,
    pub hoist: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GuildRecord {
    pub id: Snowflake,
    pub name: String,
    pub icon: Option<String>,
    pub owner_id: Snowflake,
    pub member_count: u32,
    pub features: Vec<String>,
    pub roles: BTreeMap<Snowflake, RoleRecord>,
    pub hydration: HydrationLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelRecord {
    pub id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub channel_type: u8,
    pub name: Option<String>,
    pub topic: Option<String>,
    pub position: Option<i32>,
    pub parent_id: Option<Snowflake>,
    pub nsfw: bool,
    pub last_message_id: Option<Snowflake>,
    #[serde(default)]
    pub recipient_ids: Vec<Snowflake>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberRecord {
    pub guild_id: Snowflake,
    pub user_id: Snowflake,
    pub nick: Option<String>,
    pub avatar: Option<String>,
    pub roles: Vec<Snowflake>,
    pub joined_at: Option<String>,
    pub communication_disabled_until: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageEdit {
    pub edited_at: String,
    pub previous_content: String,
    pub new_content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRecord {
    pub id: Snowflake,
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub author_id: Snowflake,
    pub content: String,
    pub timestamp: String,
    pub edited_timestamp: Option<String>,
    pub message_type: u8,
    pub referenced_message_id: Option<Snowflake>,
    pub attachments_json: String,
    pub embeds_json: String,
    pub deleted: bool,
    pub received_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VoiceStateRecord {
    pub guild_id: Option<Snowflake>,
    pub channel_id: Option<Snowflake>,
    pub user_id: Snowflake,
    pub session_id: String,
    pub deaf: bool,
    pub mute: bool,
    pub self_deaf: bool,
    pub self_mute: bool,
    pub self_stream: bool,
    pub self_video: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentCall {
    pub channel_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub since_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityRecord {
    pub name: String,
    pub activity_type: u8,
    pub details: Option<String>,
    pub state: Option<String>,
    pub start_ms: Option<u64>,
    pub end_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PresenceRecord {
    pub user_id: Snowflake,
    pub guild_id: Option<Snowflake>,
    pub status: String,
    pub desktop_status: Option<String>,
    pub mobile_status: Option<String>,
    pub web_status: Option<String>,
    #[serde(default)]
    pub embedded_status: Option<String>,
    #[serde(default)]
    pub vr_status: Option<String>,
    pub activities: Vec<ActivityRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationshipRecord {
    pub id: Snowflake,
    pub relationship_type: u8,
    pub nickname: Option<String>,
    pub user_id: Snowflake,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadStateRecord {
    pub channel_id: Snowflake,
    pub last_message_id: Option<Snowflake>,
    pub mention_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypingRecord {
    pub channel_id: Snowflake,
    pub user_id: Snowflake,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowStoreStats {
    pub users: usize,
    pub guilds: usize,
    pub channels: usize,
    pub members: usize,
    pub messages: usize,
    pub voice_states: usize,
    pub presences: usize,
    pub relationships: usize,
    pub deleted_messages: usize,
    pub edited_messages: usize,
}

pub trait ShadowStoreReader: Send + Sync {
    fn get_user(&self, user_id: Snowflake) -> Option<UserRecord>;
    fn get_guild(&self, guild_id: Snowflake) -> Option<GuildRecord>;
    fn get_channel(&self, channel_id: Snowflake) -> Option<ChannelRecord>;
    fn get_member(&self, guild_id: Snowflake, user_id: Snowflake) -> Option<MemberRecord>;
    fn get_message(&self, message_id: Snowflake) -> Option<MessageRecord>;
    fn get_voice_state(&self, user_id: Snowflake) -> Option<VoiceStateRecord>;
    fn get_presence(&self, user_id: Snowflake) -> Option<PresenceRecord>;
    fn get_relationships(&self) -> Vec<RelationshipRecord>;

    fn get_relationship(&self, user_id: Snowflake) -> Option<RelationshipRecord> {
        self.get_relationships()
            .into_iter()
            .find(|r| r.user_id == user_id)
    }

    fn get_users(&self, ids: &[Snowflake]) -> Vec<UserRecord> {
        ids.iter().filter_map(|&id| self.get_user(id)).collect()
    }

    fn get_guilds(&self, ids: &[Snowflake]) -> Vec<GuildRecord> {
        ids.iter().filter_map(|&id| self.get_guild(id)).collect()
    }

    fn find_dm_channel(&self, _user_id: Snowflake) -> Option<ChannelRecord> {
        None
    }

    fn is_message_deleted(&self, message_id: Snowflake) -> bool;
    fn get_message_edits(&self, message_id: Snowflake) -> Vec<MessageEdit>;

    fn get_message_edits_for_plugin(
        &self,
        _plugin_id: &str,
        message_id: Snowflake,
    ) -> Vec<MessageEdit> {
        self.get_message_edits(message_id)
    }

    fn current_user_id(&self) -> Option<Snowflake>;

    fn current_call(&self) -> Option<CurrentCall> {
        None
    }

    fn list_presences(&self) -> Vec<PresenceRecord> {
        Vec::new()
    }

    fn get_read_state(&self, _channel_id: Snowflake) -> Option<ReadStateRecord> {
        None
    }

    fn get_typing(&self, _channel_id: Snowflake) -> Vec<TypingRecord> {
        Vec::new()
    }

    fn stats(&self) -> ShadowStoreStats {
        ShadowStoreStats::default()
    }
}
