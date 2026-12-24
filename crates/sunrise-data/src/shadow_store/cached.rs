use super::login::{self, server_field};
use super::*;

const DIRECT_MESSAGE: u8 = 1;
const GROUP: u8 = 3;

#[derive(Default)]
pub(super) struct CachedRows {
    servers: DashMap<Snowflake, GuildRecord>,
    channels: DashMap<Snowflake, ChannelRecord>,
    whole: DashSet<Snowflake>,
    deleted: DashSet<Snowflake>,
}

impl CachedRows {
    pub(super) fn came_whole(&self, server: Snowflake) {
        self.whole.insert(server);
    }

    pub(super) fn is_gone(&self, id: Snowflake) {
        self.deleted.insert(id);
    }

    pub(super) fn is_another_account(&self) {
        self.whole.clear();
    }

    pub(super) fn login_is_over(&self, come_later: &DashSet<Snowflake>) {
        self.servers.retain(|id, _| come_later.contains(id));
        self.channels
            .retain(|_, channel| channel.guild_id.is_some_and(|id| come_later.contains(&id)));
    }
}

impl ShadowStore {
    pub fn ingest_cached_server(&self, id: &str, json: &str) -> Result<(), DataError> {
        let row = login::read_server_fields(json)?;
        let Ok(id) = id.parse::<Snowflake>() else {
            return Ok(());
        };
        let mut record = login::unknown_server(id);
        login::update_server(&mut record, &row);
        record.roles = login::roles_of(&row, id);
        if server_field(&row, "name").is_some() {
            record.hydration = HydrationLevel::Full;
        }
        self.cached.servers.insert(id, record.clone());
        self.fill_server(id, record);
        self.recalculate_hydration();
        Ok(())
    }

    pub fn ingest_cached_channel(&self, json: &str) -> Result<(), DataError> {
        let row = login::read_channel_fields(json)?;
        let Some(channel) = parse_channel(&row, None) else {
            return Ok(());
        };
        self.cached.channels.insert(channel.id, channel.clone());
        match channel.guild_id {
            Some(server) => self.fill_channel(server, channel),
            None => self.fill_private_channel(channel),
        }
        Ok(())
    }

    /// Discord does not send the ones at login that it already has in its cache.
    pub(super) fn fill_private_channels(&self) {
        for channel in self.cached.channels.iter().filter(|row| row.guild_id.is_none()) {
            self.fill_private_channel(channel.clone());
        }
    }

    fn fill_private_channel(&self, channel: ChannelRecord) {
        let is_private = matches!(channel.channel_type, DIRECT_MESSAGE | GROUP);
        if is_private && !self.cached.deleted.contains(&channel.id) {
            self.channels.entry(channel.id).or_insert(channel);
        }
    }

    pub(super) fn fill_from_cache(&self, server: Snowflake) {
        let record = self.cached.servers.get(&server).map(|record| record.clone());
        if let Some(record) = record {
            self.fill_server(server, record);
        }
        for channel in self.cached.channels.iter().filter(|row| row.guild_id == Some(server)) {
            self.fill_channel(server, channel.clone());
        }
    }

    fn fill_server(&self, id: Snowflake, cached: GuildRecord) {
        let Some(mut known) = self.guilds.get_mut(&id) else {
            return;
        };
        if known.hydration == HydrationLevel::Full || self.cached.whole.contains(&id) {
            return;
        }
        for (role_id, role) in cached.roles {
            if !self.cached.deleted.contains(&role_id) {
                known.roles.entry(role_id).or_insert(role);
            }
        }
        if known.name.is_empty() {
            known.name = cached.name;
            known.icon = cached.icon;
            known.owner_id = cached.owner_id;
            known.features = cached.features;
        }
        if known.member_count == 0 {
            known.member_count = cached.member_count;
        }
        if !self.unavailable_guilds.contains(&id) {
            known.hydration = cached.hydration;
        }
    }

    fn fill_channel(&self, server: Snowflake, channel: ChannelRecord) {
        let is_wanted = self.guilds.contains_key(&server)
            && !self.cached.whole.contains(&server)
            && !self.cached.deleted.contains(&channel.id);
        if is_wanted {
            self.channels.entry(channel.id).or_insert(channel);
        }
    }
}
