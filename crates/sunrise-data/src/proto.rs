use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sunrise_abi::{
    GatewayEvent, GatewayEventRef, GatewayInterceptOutcome, Snowflake, is_login_event,
};

pub const HIGH_FREQUENCY_EVENTS: &[&str] = &["PRESENCE_UPDATE", "TYPING_START"];

pub fn is_high_frequency_event(event_name: &str) -> bool {
    HIGH_FREQUENCY_EVENTS
        .iter()
        .any(|name| name.eq_ignore_ascii_case(event_name))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GatewayDirection {
    Inbound,
    Outbound,
}

pub type HookRegistrationId = u64;

#[derive(Debug, Clone, Default)]
pub struct GatewayMeta {
    pub channel_id: Option<Snowflake>,
    pub guild_id: Option<Snowflake>,
    pub author_id: Option<Snowflake>,
    pub user_id: Option<Snowflake>,
    pub message_id: Option<Snowflake>,
}

pub fn parse_snowflake_value(value: &Value) -> Option<Snowflake> {
    match value {
        Value::String(text) => text.parse::<u64>().ok(),
        Value::Number(num) => num.as_u64(),
        _ => None,
    }
}

pub fn extract_gateway_meta(payload_json: &str) -> GatewayMeta {
    let Ok(val) = serde_json::from_str::<Value>(payload_json) else {
        return GatewayMeta::default();
    };
    let obj = val.get("d").unwrap_or(&val);
    let channel_id = obj.get("channel_id").and_then(parse_snowflake_value);
    let guild_id = obj.get("guild_id").and_then(parse_snowflake_value);
    let author_id = obj
        .get("author")
        .and_then(|author| author.get("id"))
        .and_then(parse_snowflake_value);
    let user_id = obj
        .get("user_id")
        .or_else(|| obj.get("user").and_then(|user| user.get("id")))
        .and_then(parse_snowflake_value);
    let message_id = obj
        .get("message_id")
        .or_else(|| obj.get("id"))
        .and_then(parse_snowflake_value);
    GatewayMeta {
        channel_id,
        guild_id,
        author_id,
        user_id,
        message_id,
    }
}

#[derive(Debug, Clone)]
pub struct EventPredicate {
    events: Option<HashSet<String>>,
    channel_ids: Option<HashSet<Snowflake>>,
    guild_ids: Option<HashSet<Snowflake>>,
    include_high_frequency: bool,
}

impl Default for EventPredicate {
    fn default() -> Self {
        Self {
            events: None,
            channel_ids: None,
            guild_ids: None,
            include_high_frequency: false,
        }
    }
}

impl EventPredicate {
    pub fn for_events<I, S>(events: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut set = HashSet::new();
        let mut include_hf = false;
        for event in events {
            let normalized = event.into().to_ascii_uppercase();
            if is_high_frequency_event(&normalized) {
                include_hf = true;
            }
            set.insert(normalized);
        }
        Self {
            events: Some(set),
            channel_ids: None,
            guild_ids: None,
            include_high_frequency: include_hf,
        }
    }

    pub fn allow_all_including_high_frequency() -> Self {
        Self {
            events: None,
            channel_ids: None,
            guild_ids: None,
            include_high_frequency: true,
        }
    }

    pub fn with_channels<I>(mut self, channel_ids: I) -> Self
    where
        I: IntoIterator<Item = Snowflake>,
    {
        self.channel_ids = Some(channel_ids.into_iter().collect());
        self
    }

    pub fn with_guilds<I>(mut self, guild_ids: I) -> Self
    where
        I: IntoIterator<Item = Snowflake>,
    {
        self.guild_ids = Some(guild_ids.into_iter().collect());
        self
    }

    pub fn with_high_frequency(mut self, include: bool) -> Self {
        self.include_high_frequency = include;
        self
    }

    pub fn matches_event_name(&self, event_name: &str) -> bool {
        let upper = event_name.to_ascii_uppercase();
        if is_high_frequency_event(&upper) && !self.include_high_frequency {
            return false;
        }
        match &self.events {
            Some(allowed) => allowed.contains(&upper),
            None => true,
        }
    }

    pub fn needs_meta(&self) -> bool {
        self.channel_ids.is_some() || self.guild_ids.is_some()
    }

    pub fn matches_meta(&self, meta: &GatewayMeta) -> bool {
        if let Some(channels) = &self.channel_ids {
            match meta.channel_id {
                Some(id) if channels.contains(&id) => {}
                _ => return false,
            }
        }
        if let Some(guilds) = &self.guild_ids {
            match meta.guild_id {
                Some(id) if guilds.contains(&id) => {}
                _ => return false,
            }
        }
        true
    }
}

pub trait GatewayHook: Send + Sync {
    fn plugin_id(&self) -> &str;
    fn predicate(&self) -> &EventPredicate;
    fn on_event(&self, direction: GatewayDirection, event: &GatewayEvent) -> GatewayInterceptOutcome;

    fn on_event_ref(
        &self,
        direction: GatewayDirection,
        event: GatewayEventRef<'_>,
    ) -> GatewayInterceptOutcome {
        self.on_event(direction, &event.to_owned())
    }

    fn prefers_ref(&self) -> bool {
        false
    }
}

struct ClosureGatewayHook<F> {
    plugin_id: String,
    predicate: EventPredicate,
    handler: F,
}

impl<F> GatewayHook for ClosureGatewayHook<F>
where
    F: Fn(GatewayDirection, &GatewayEvent) -> GatewayInterceptOutcome + Send + Sync + 'static,
{
    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn predicate(&self) -> &EventPredicate {
        &self.predicate
    }

    fn on_event(
        &self,
        direction: GatewayDirection,
        event: &GatewayEvent,
    ) -> GatewayInterceptOutcome {
        (self.handler)(direction, event)
    }
}

struct ClosureGatewayRefHook<F> {
    plugin_id: String,
    predicate: EventPredicate,
    handler: F,
}

impl<F> GatewayHook for ClosureGatewayRefHook<F>
where
    F: Fn(GatewayDirection, GatewayEventRef<'_>) -> GatewayInterceptOutcome + Send + Sync + 'static,
{
    fn plugin_id(&self) -> &str {
        &self.plugin_id
    }

    fn predicate(&self) -> &EventPredicate {
        &self.predicate
    }

    fn on_event(
        &self,
        direction: GatewayDirection,
        event: &GatewayEvent,
    ) -> GatewayInterceptOutcome {
        (self.handler)(direction, event.as_ref())
    }

    fn on_event_ref(
        &self,
        direction: GatewayDirection,
        event: GatewayEventRef<'_>,
    ) -> GatewayInterceptOutcome {
        (self.handler)(direction, event)
    }

    fn prefers_ref(&self) -> bool {
        true
    }
}

struct HookEntry {
    id: HookRegistrationId,
    priority: i32,
    direction: GatewayDirection,
    plugin_id: String,
    hook: Arc<dyn GatewayHook>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GatewayPipelineMetrics {
    pub inbound_seen: u64,
    pub inbound_mutated: u64,
    pub inbound_dropped: u64,
    pub outbound_seen: u64,
    pub outbound_mutated: u64,
    pub outbound_dropped: u64,
    pub filtered_skipped: u64,
    pub hooks_invoked: u64,
}

struct PipelineCounters {
    inbound_seen: AtomicU64,
    inbound_mutated: AtomicU64,
    inbound_dropped: AtomicU64,
    outbound_seen: AtomicU64,
    outbound_mutated: AtomicU64,
    outbound_dropped: AtomicU64,
    filtered_skipped: AtomicU64,
    hooks_invoked: AtomicU64,
}

impl Default for PipelineCounters {
    fn default() -> Self {
        Self {
            inbound_seen: AtomicU64::new(0),
            inbound_mutated: AtomicU64::new(0),
            inbound_dropped: AtomicU64::new(0),
            outbound_seen: AtomicU64::new(0),
            outbound_mutated: AtomicU64::new(0),
            outbound_dropped: AtomicU64::new(0),
            filtered_skipped: AtomicU64::new(0),
            hooks_invoked: AtomicU64::new(0),
        }
    }
}

pub struct GatewayPipeline {
    next_id: AtomicU64,
    hooks: RwLock<Vec<HookEntry>>,
    counters: PipelineCounters,
}

impl Default for GatewayPipeline {
    fn default() -> Self {
        Self {
            next_id: AtomicU64::new(1),
            hooks: RwLock::new(Vec::new()),
            counters: PipelineCounters::default(),
        }
    }
}

impl GatewayPipeline {
    pub fn register_hook(
        &self,
        direction: GatewayDirection,
        priority: i32,
        hook: Arc<dyn GatewayHook>,
    ) -> HookRegistrationId {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let plugin_id = hook.plugin_id().to_string();
        let mut guard = self.hooks.write();
        guard.push(HookEntry {
            id,
            priority,
            direction,
            plugin_id,
            hook,
        });
        guard.sort_by_key(|entry| (entry.priority, entry.id));
        id
    }

    pub fn register_inbound_fn<F>(
        &self,
        plugin_id: impl Into<String>,
        priority: i32,
        predicate: EventPredicate,
        handler: F,
    ) -> HookRegistrationId
    where
        F: Fn(&GatewayEvent) -> GatewayInterceptOutcome + Send + Sync + 'static,
    {
        let hook = Arc::new(ClosureGatewayHook {
            plugin_id: plugin_id.into(),
            predicate,
            handler: move |_dir: GatewayDirection, ev: &GatewayEvent| handler(ev),
        });
        self.register_hook(GatewayDirection::Inbound, priority, hook)
    }

    pub fn register_inbound_ref_fn<F>(
        &self,
        plugin_id: impl Into<String>,
        priority: i32,
        predicate: EventPredicate,
        handler: F,
    ) -> HookRegistrationId
    where
        F: Fn(GatewayEventRef<'_>) -> GatewayInterceptOutcome + Send + Sync + 'static,
    {
        let hook = Arc::new(ClosureGatewayRefHook {
            plugin_id: plugin_id.into(),
            predicate,
            handler: move |_dir: GatewayDirection, ev: GatewayEventRef<'_>| handler(ev),
        });
        self.register_hook(GatewayDirection::Inbound, priority, hook)
    }

    pub fn register_outbound_fn<F>(
        &self,
        plugin_id: impl Into<String>,
        priority: i32,
        predicate: EventPredicate,
        handler: F,
    ) -> HookRegistrationId
    where
        F: Fn(&GatewayEvent) -> GatewayInterceptOutcome + Send + Sync + 'static,
    {
        let hook = Arc::new(ClosureGatewayHook {
            plugin_id: plugin_id.into(),
            predicate,
            handler: move |_dir: GatewayDirection, ev: &GatewayEvent| handler(ev),
        });
        self.register_hook(GatewayDirection::Outbound, priority, hook)
    }

    pub fn register_outbound_ref_fn<F>(
        &self,
        plugin_id: impl Into<String>,
        priority: i32,
        predicate: EventPredicate,
        handler: F,
    ) -> HookRegistrationId
    where
        F: Fn(GatewayEventRef<'_>) -> GatewayInterceptOutcome + Send + Sync + 'static,
    {
        let hook = Arc::new(ClosureGatewayRefHook {
            plugin_id: plugin_id.into(),
            predicate,
            handler: move |_dir: GatewayDirection, ev: GatewayEventRef<'_>| handler(ev),
        });
        self.register_hook(GatewayDirection::Outbound, priority, hook)
    }

    pub fn unregister_hook(&self, id: HookRegistrationId) -> bool {
        let mut guard = self.hooks.write();
        let before = guard.len();
        guard.retain(|entry| entry.id != id);
        guard.len() != before
    }

    pub fn unregister_plugin(&self, plugin_id: &str) -> usize {
        let mut guard = self.hooks.write();
        let before = guard.len();
        guard.retain(|entry| entry.plugin_id != plugin_id);
        before - guard.len()
    }

    pub fn hook_count(&self) -> usize {
        self.hooks.read().len()
    }

    pub fn process_inbound_ref(&self, event: GatewayEventRef<'_>) -> GatewayInterceptOutcome {
        self.process_inbound_inner(event, None)
    }

    pub fn process_inbound(
        &self,
        event: &GatewayEvent,
    ) -> (GatewayInterceptOutcome, Option<GatewayEvent>) {
        let outcome = self.process_inbound_inner(event.as_ref(), Some(event));
        match outcome {
            GatewayInterceptOutcome::Pass => (GatewayInterceptOutcome::Pass, Some(event.clone())),
            GatewayInterceptOutcome::MutateJson(ref mutated) => {
                let updated = GatewayEvent {
                    name: event.name.clone(),
                    domain_id: event.domain_id,
                    payload_json: mutated.clone(),
                    seq: event.seq,
                    synthetic: event.synthetic,
                };
                (outcome, Some(updated))
            }
            GatewayInterceptOutcome::Drop => (GatewayInterceptOutcome::Drop, None),
        }
    }

    fn process_inbound_inner(
        &self,
        event: GatewayEventRef<'_>,
        owned_initial: Option<&GatewayEvent>,
    ) -> GatewayInterceptOutcome {
        self.counters.inbound_seen.fetch_add(1, Ordering::Relaxed);
        if is_login_event(event.name) {
            let told = GatewayEventRef {
                payload_json: "{}",
                ..event
            };
            self.run_chain_ref(GatewayDirection::Inbound, told, None);
            return GatewayInterceptOutcome::Pass;
        }
        let outcome = self.run_chain_ref(GatewayDirection::Inbound, event, owned_initial);
        match &outcome {
            GatewayInterceptOutcome::Pass => {}
            GatewayInterceptOutcome::MutateJson(_) => {
                self.counters
                    .inbound_mutated
                    .fetch_add(1, Ordering::Relaxed);
            }
            GatewayInterceptOutcome::Drop => {
                self.counters
                    .inbound_dropped
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        outcome
    }

    pub fn process_outbound_ref(&self, event: GatewayEventRef<'_>) -> GatewayInterceptOutcome {
        self.process_outbound_inner(event, None)
    }

    pub fn process_outbound(&self, event: &GatewayEvent) -> GatewayInterceptOutcome {
        self.process_outbound_inner(event.as_ref(), Some(event))
    }

    fn process_outbound_inner(
        &self,
        event: GatewayEventRef<'_>,
        owned_initial: Option<&GatewayEvent>,
    ) -> GatewayInterceptOutcome {
        self.counters.outbound_seen.fetch_add(1, Ordering::Relaxed);
        let outcome = self.run_chain_ref(GatewayDirection::Outbound, event, owned_initial);
        match &outcome {
            GatewayInterceptOutcome::Pass => {}
            GatewayInterceptOutcome::MutateJson(_) => {
                self.counters
                    .outbound_mutated
                    .fetch_add(1, Ordering::Relaxed);
            }
            GatewayInterceptOutcome::Drop => {
                self.counters
                    .outbound_dropped
                    .fetch_add(1, Ordering::Relaxed);
            }
        }
        outcome
    }

    fn run_chain_ref(
        &self,
        direction: GatewayDirection,
        initial_event: GatewayEventRef<'_>,
        owned_initial: Option<&GatewayEvent>,
    ) -> GatewayInterceptOutcome {
        let snapshot: Vec<Arc<dyn GatewayHook>> = {
            let guard = self.hooks.read();
            let mut matched = Vec::new();
            for entry in guard.iter() {
                if entry.direction != direction {
                    continue;
                }
                if entry.hook.predicate().matches_event_name(initial_event.name) {
                    matched.push(Arc::clone(&entry.hook));
                } else {
                    self.counters
                        .filtered_skipped
                        .fetch_add(1, Ordering::Relaxed);
                }
            }
            matched
        };

        if snapshot.is_empty() {
            return GatewayInterceptOutcome::Pass;
        }

        let mut mutated_json: Option<String> = None;
        let mut cached_meta: Option<GatewayMeta> = None;
        let mut owned_cache: Option<GatewayEvent> = None;

        for hook in snapshot {
            let pred = hook.predicate();
            let current_payload = mutated_json
                .as_deref()
                .unwrap_or(initial_event.payload_json);
            if pred.needs_meta() {
                let meta = cached_meta.get_or_insert_with(|| extract_gateway_meta(current_payload));
                if !pred.matches_meta(meta) {
                    self.counters
                        .filtered_skipped
                        .fetch_add(1, Ordering::Relaxed);
                    continue;
                }
            }
            self.counters.hooks_invoked.fetch_add(1, Ordering::Relaxed);
            let outcome = if hook.prefers_ref() {
                let current_ref = GatewayEventRef {
                    payload_json: current_payload,
                    ..initial_event
                };
                hook.on_event_ref(direction, current_ref)
            } else if mutated_json.is_none() {
                if let Some(owned) = owned_initial {
                    hook.on_event(direction, owned)
                } else {
                    let owned = owned_cache.get_or_insert_with(|| initial_event.to_owned());
                    hook.on_event(direction, owned)
                }
            } else {
                let owned = owned_cache.get_or_insert_with(|| GatewayEvent {
                    name: initial_event.name.to_owned(),
                    domain_id: initial_event.domain_id,
                    payload_json: current_payload.to_owned(),
                    seq: initial_event.seq,
                    synthetic: initial_event.synthetic,
                });
                hook.on_event(direction, owned)
            };

            match outcome {
                GatewayInterceptOutcome::Pass => {}
                GatewayInterceptOutcome::MutateJson(next_json) => {
                    mutated_json = Some(next_json);
                    cached_meta = None;
                    owned_cache = None;
                }
                GatewayInterceptOutcome::Drop => return GatewayInterceptOutcome::Drop,
            }
        }

        if let Some(next_json) = mutated_json {
            GatewayInterceptOutcome::MutateJson(next_json)
        } else {
            GatewayInterceptOutcome::Pass
        }
    }

    pub fn metrics(&self) -> GatewayPipelineMetrics {
        GatewayPipelineMetrics {
            inbound_seen: self.counters.inbound_seen.load(Ordering::Relaxed),
            inbound_mutated: self.counters.inbound_mutated.load(Ordering::Relaxed),
            inbound_dropped: self.counters.inbound_dropped.load(Ordering::Relaxed),
            outbound_seen: self.counters.outbound_seen.load(Ordering::Relaxed),
            outbound_mutated: self.counters.outbound_mutated.load(Ordering::Relaxed),
            outbound_dropped: self.counters.outbound_dropped.load(Ordering::Relaxed),
            filtered_skipped: self.counters.filtered_skipped.load(Ordering::Relaxed),
            hooks_invoked: self.counters.hooks_invoked.load(Ordering::Relaxed),
        }
    }
}
