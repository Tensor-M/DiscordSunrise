use super::login::{self, server_field};
use super::*;

const DIRECT_MESSAGE: u8 = 1;
const GROUP: u8 = 3;

#[derive(Default)]
pub(super) struct CachedRows {
    servers: DashMap<Snowflake, GuildRecord>,
    guild_channels: DashMap<Snowflake, HashMap<Snowflake, ChannelRecord>>,
    private_channels: DashMap<Snowflake, ChannelRecord>,
    whole: DashSet<Snowflake>,
    deleted: DashSet<Snowflake>,
    #[cfg(test)]
    guild_channel_inspections: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    private_channel_inspections: std::sync::atomic::AtomicUsize,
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
        self.guild_channels
            .retain(|guild_id, _| come_later.contains(guild_id));
        self.private_channels.clear();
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
        self.take_guild_expression_names(&row);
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
        match channel.guild_id {
            Some(server) => {
                self.cached
                    .guild_channels
                    .entry(server)
                    .or_default()
                    .insert(channel.id, channel.clone());
                self.fill_channel(server, channel);
            }
            None => {
                self.cached
                    .private_channels
                    .insert(channel.id, channel.clone());
                self.fill_private_channel(channel);
            }
        }
        Ok(())
    }

    /// Discord does not send the ones at login that it already has in its cache.
    pub(super) fn fill_private_channels(&self) {
        let channels: Vec<ChannelRecord> = self
            .cached
            .private_channels
            .iter()
            .map(|channel| {
                #[cfg(test)]
                self.cached
                    .private_channel_inspections
                    .fetch_add(1, Ordering::Relaxed);
                channel.value().clone()
            })
            .collect();
        for channel in channels {
            self.fill_private_channel(channel);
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
        let channels: Vec<ChannelRecord> = self
            .cached
            .guild_channels
            .get(&server)
            .map(|bucket| {
                #[cfg(test)]
                self.cached
                    .guild_channel_inspections
                    .fetch_add(bucket.len(), Ordering::Relaxed);
                bucket.values().cloned().collect()
            })
            .unwrap_or_default();
        for channel in channels {
            self.fill_channel(server, channel);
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ready_channel_hydration_scales_linearly_with_partitioned_cache() {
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

        assert_eq!(store.cached.guild_channels.len(), GUILD_COUNT as usize);
        assert_eq!(store.cached.private_channels.len(), DM_COUNT as usize);

        let ready_payload = json!({
            "v": 9,
            "session_id": "unit-bench",
            "user": { "id": "100", "username": "me", "discriminator": "0" },
            "guilds": ready_guilds,
            "merged_members": [],
            "relationships": []
        })
        .to_string();

        store.ingest_event("READY", &ready_payload).unwrap();

        let guild_inspections = store
            .cached
            .guild_channel_inspections
            .load(Ordering::Relaxed);
        let private_inspections = store
            .cached
            .private_channel_inspections
            .load(Ordering::Relaxed);

        // Linear O(C): each guild channel is inspected exactly once (10,000 total),
        // rather than O(G * C) = 200 * 10,200 = 2,040,000.
        assert_eq!(guild_inspections, (GUILD_COUNT * CHANNELS_PER_GUILD) as usize);
        // Only private channels are inspected (200 total), skipping all guild channels.
        assert_eq!(private_inspections, DM_COUNT as usize);
        assert_eq!(
            store.stats().channels as u64,
            GUILD_COUNT * CHANNELS_PER_GUILD + DM_COUNT
        );
        // login_is_over clears private channels and all non-unavailable guild buckets.
        assert!(store.cached.private_channels.is_empty());
        assert!(store.cached.guild_channels.is_empty());
    }

    #[test]
    fn login_is_over_retains_only_unavailable_guild_buckets_and_clears_private_channels() {
        let store = ShadowStore::new();
        for g in 0..5u64 {
            let guild_id = 2_000_000 + g;
            let server_row = json!({
                "member_count": 3,
                "properties": {
                    "name": format!("Server {g}"),
                    "icon": null,
                    "owner_id": "100",
                    "features": []
                },
                "roles": []
            });
            store
                .ingest_cached_server(&guild_id.to_string(), &server_row.to_string())
                .unwrap();
            for c in 0..10u64 {
                let channel_id = 20_000_000 + g * 10 + c;
                let channel_row = json!({
                    "id": channel_id.to_string(),
                    "guild_id": guild_id.to_string(),
                    "type": 0,
                    "name": format!("s-{g}-c-{c}")
                });
                store
                    .ingest_cached_channel(&channel_row.to_string())
                    .unwrap();
            }
        }
        for d in 0..3u64 {
            let dm_row = json!({
                "id": (30_000_000 + d).to_string(),
                "type": 1,
                "recipient_ids": [(40_000_000 + d).to_string()]
            });
            store.ingest_cached_channel(&dm_row.to_string()).unwrap();
        }

        let unavailable_guild = 2_000_002u64;
        let ready_guilds: Vec<Value> = (0..5u64)
            .map(|g| {
                let guild_id = 2_000_000 + g;
                if guild_id == unavailable_guild {
                    json!({ "id": guild_id.to_string(), "unavailable": true })
                } else {
                    json!({
                        "id": guild_id.to_string(),
                        "data_mode": "partial",
                        "member_count": 3,
                        "partial_updates": {}
                    })
                }
            })
            .collect();

        let ready_payload = json!({
            "v": 9,
            "session_id": "unavailable-test",
            "user": { "id": "100", "username": "me", "discriminator": "0" },
            "guilds": ready_guilds,
            "merged_members": [],
            "relationships": []
        })
        .to_string();

        store.ingest_event("READY", &ready_payload).unwrap();

        assert_eq!(
            store
                .cached
                .guild_channel_inspections
                .load(Ordering::Relaxed),
            40
        );
        assert_eq!(
            store
                .cached
                .private_channel_inspections
                .load(Ordering::Relaxed),
            3
        );
        assert!(store.cached.private_channels.is_empty());
        assert_eq!(store.cached.guild_channels.len(), 1);
        assert!(store.cached.guild_channels.contains_key(&unavailable_guild));

        let delayed_guild_create = json!({
            "id": unavailable_guild.to_string(),
            "data_mode": "partial",
            "member_count": 3,
            "partial_updates": {}
        })
        .to_string();
        store
            .ingest_event("GUILD_CREATE", &delayed_guild_create)
            .unwrap();

        assert_eq!(
            store
                .cached
                .guild_channel_inspections
                .load(Ordering::Relaxed),
            50
        );
        assert_eq!(store.get_guild(unavailable_guild).unwrap().name, "Server 2");
        assert_eq!(store.get_guild_channels(unavailable_guild).len(), 10);
    }
}
