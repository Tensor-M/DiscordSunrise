use crossbeam_channel::{Receiver, Sender, bounded};
use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use sunrise_abi::{
    IntrinsicSize, NodeId, ScrollPolicy, ShadowStoreReader, SlotCommitBatch, SlotDiagnostics,
    SlotStatus, Snowflake, StyleProps, TemplateDef, UiEvent, UiNode, UiOp,
};

use crate::error::RuntimeError;
use crate::template_eval::{CompiledTemplate, FastMetaStore, RenderedTemplate, TemplateScratch};

pub const DEFAULT_VIEWPORT_LRU_CAPACITY: usize = 256;
pub const DEFAULT_EVENT_QUEUE_CAPACITY: usize = 1024;

#[derive(Debug, Clone, PartialEq)]
pub struct UiArena {
    pub plugin_id: String,
    pub slot_id: String,
    pub target_id: Snowflake,
    pub root: Option<NodeId>,
    pub nodes: FxHashMap<NodeId, UiNode>,
    pub intrinsic_size: IntrinsicSize,
    pub scroll_policy: ScrollPolicy,
    pub generation: u64,
}

impl UiArena {
    pub fn new(
        plugin_id: String,
        slot_id: String,
        target_id: Snowflake,
        generation: u64,
    ) -> Self {
        Self {
            plugin_id,
            slot_id,
            target_id,
            root: None,
            nodes: FxHashMap::default(),
            intrinsic_size: IntrinsicSize::default(),
            scroll_policy: ScrollPolicy::Reserve,
            generation,
        }
    }

    pub fn apply_ops(&mut self, ops: &[UiOp]) {
        for op in ops {
            match op {
                UiOp::ReplaceTree { root, nodes } => {
                    self.nodes.clear();
                    self.root = *root;
                    for node in nodes {
                        self.nodes.insert(node.id, node.clone());
                    }
                }
                UiOp::UpsertNode(node) => {
                    self.nodes.insert(node.id, node.clone());
                    if self.root.is_none() {
                        self.root = Some(node.id);
                    }
                }
                UiOp::RemoveNode(id) => {
                    self.nodes.remove(id);
                    for node in self.nodes.values_mut() {
                        node.children.retain(|child| child != id);
                    }
                    if self.root == Some(*id) {
                        self.root = None;
                    }
                }
                UiOp::PatchStyle { id, style } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        merge_style_props(&mut node.style, style);
                    }
                }
                UiOp::SetChildren { id, children } => {
                    if let Some(node) = self.nodes.get_mut(id) {
                        node.children = children.clone();
                    }
                }
            }
        }
    }

    pub fn collect_handlers(&self) -> Vec<(u32, NodeId)> {
        let mut out = Vec::new();
        for node in self.nodes.values() {
            if let Some(h) = node.on_click {
                out.push((h, node.id));
            }
            if let Some(h) = node.on_change {
                out.push((h, node.id));
            }
        }
        out
    }
}

pub fn merge_style_props(dst: &mut StyleProps, patch: &StyleProps) {
    if patch.direction.is_some() {
        dst.direction = patch.direction;
    }
    if patch.gap.is_some() {
        dst.gap = patch.gap;
    }
    if patch.padding.is_some() {
        dst.padding = patch.padding;
    }
    if patch.margin.is_some() {
        dst.margin = patch.margin;
    }
    if patch.width.is_some() {
        dst.width = patch.width;
    }
    if patch.height.is_some() {
        dst.height = patch.height;
    }
    if patch.radius.is_some() {
        dst.radius = patch.radius;
    }
    if patch.bg.is_some() {
        dst.bg = patch.bg.clone();
    }
    if patch.fg.is_some() {
        dst.fg = patch.fg.clone();
    }
    if patch.border_width.is_some() {
        dst.border_width = patch.border_width;
    }
    if patch.border_color.is_some() {
        dst.border_color = patch.border_color.clone();
    }
    if patch.opacity.is_some() {
        dst.opacity = patch.opacity;
    }
    if patch.font_size.is_some() {
        dst.font_size = patch.font_size;
    }
    if patch.font_weight.is_some() {
        dst.font_weight = patch.font_weight;
    }
    if patch.monospace.is_some() {
        dst.monospace = patch.monospace;
    }
    if patch.flex_grow.is_some() {
        dst.flex_grow = patch.flex_grow;
    }
    if patch.flex_shrink.is_some() {
        dst.flex_shrink = patch.flex_shrink;
    }
    if patch.flex_wrap.is_some() {
        dst.flex_wrap = patch.flex_wrap;
    }
    if patch.align_items.is_some() {
        dst.align_items = patch.align_items.clone();
    }
    if patch.justify_content.is_some() {
        dst.justify_content = patch.justify_content.clone();
    }
    if patch.min_width.is_some() {
        dst.min_width = patch.min_width;
    }
    if patch.min_height.is_some() {
        dst.min_height = patch.min_height;
    }
    if patch.max_width.is_some() {
        dst.max_width = patch.max_width;
    }
    if patch.max_height.is_some() {
        dst.max_height = patch.max_height;
    }
    if patch.show_on_hover.is_some() {
        dst.show_on_hover = patch.show_on_hover;
    }
    if patch.overflow.is_some() {
        dst.overflow = patch.overflow.clone();
    }
    if patch.cursor.is_some() {
        dst.cursor = patch.cursor.clone();
    }
    if let Some(hover) = &patch.hover {
        match &mut dst.hover {
            Some(existing) => merge_style_props(existing, hover),
            None => dst.hover = Some(hover.clone()),
        }
    }
    if let Some(focus) = &patch.focus {
        match &mut dst.focus {
            Some(existing) => merge_style_props(existing, focus),
            None => dst.focus = Some(focus.clone()),
        }
    }
    if patch.motion.is_some() {
        dst.motion = patch.motion.clone();
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArenaKey {
    pub slot_id: String,
    pub target_id: Snowflake,
    pub plugin_id: String,
}

struct LruNode {
    key: ArenaKey,
    arena: UiArena,
    prev: Option<usize>,
    next: Option<usize>,
}

pub struct LruArenaCache {
    capacity: usize,
    map: FxHashMap<ArenaKey, usize>,
    entries: Vec<Option<LruNode>>,
    free: Vec<usize>,
    head: Option<usize>,
    tail: Option<usize>,
    eviction_count: u64,
}

impl LruArenaCache {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            map: FxHashMap::default(),
            entries: Vec::new(),
            free: Vec::new(),
            head: None,
            tail: None,
            eviction_count: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn eviction_count(&self) -> u64 {
        self.eviction_count
    }

    pub fn get_touch(&mut self, key: &ArenaKey) -> Option<&UiArena> {
        let idx = *self.map.get(key)?;
        self.move_to_front(idx);
        self.entries[idx].as_ref().map(|n| &n.arena)
    }

    pub fn get_mut_touch(&mut self, key: &ArenaKey) -> Option<&mut UiArena> {
        let idx = *self.map.get(key)?;
        self.move_to_front(idx);
        self.entries[idx].as_mut().map(|n| &mut n.arena)
    }

    pub fn peek(&self, key: &ArenaKey) -> Option<&UiArena> {
        let idx = *self.map.get(key)?;
        self.entries[idx].as_ref().map(|n| &n.arena)
    }

    pub fn insert(&mut self, key: ArenaKey, arena: UiArena) -> Vec<ArenaKey> {
        if let Some(&idx) = self.map.get(&key) {
            if let Some(node) = self.entries[idx].as_mut() {
                node.arena = arena;
            }
            self.move_to_front(idx);
            return Vec::new();
        }
        let mut evicted = Vec::new();
        while self.map.len() >= self.capacity {
            if let Some(old_key) = self.evict_tail() {
                evicted.push(old_key);
            } else {
                break;
            }
        }
        let idx = if let Some(slot) = self.free.pop() {
            self.entries[slot] = Some(LruNode {
                key: key.clone(),
                arena,
                prev: None,
                next: self.head,
            });
            slot
        } else {
            let slot = self.entries.len();
            self.entries.push(Some(LruNode {
                key: key.clone(),
                arena,
                prev: None,
                next: self.head,
            }));
            slot
        };
        if let Some(h) = self.head {
            if let Some(hn) = self.entries[h].as_mut() {
                hn.prev = Some(idx);
            }
        }
        self.head = Some(idx);
        if self.tail.is_none() {
            self.tail = Some(idx);
        }
        self.map.insert(key, idx);
        evicted
    }

    pub fn remove(&mut self, key: &ArenaKey) -> Option<UiArena> {
        let idx = self.map.remove(key)?;
        self.unlink(idx);
        let node = self.entries[idx].take()?;
        self.free.push(idx);
        Some(node.arena)
    }

    pub fn remove_by_plugin(&mut self, plugin_id: &str) -> Vec<ArenaKey> {
        let keys: Vec<ArenaKey> = self
            .map
            .keys()
            .filter(|k| k.plugin_id == plugin_id)
            .cloned()
            .collect();
        for key in &keys {
            self.remove(key);
        }
        keys
    }

    pub fn remove_by_plugin_slot(&mut self, plugin_id: &str, slot_id: &str) -> Vec<ArenaKey> {
        let keys: Vec<ArenaKey> = self
            .map
            .keys()
            .filter(|k| k.plugin_id == plugin_id && k.slot_id == slot_id)
            .cloned()
            .collect();
        for key in &keys {
            self.remove(key);
        }
        keys
    }

    pub fn collect_slot_target(&self, slot_id: &str, target_id: Snowflake) -> Vec<UiArena> {
        let mut out = Vec::new();
        for entry in self.entries.iter().flatten() {
            if entry.key.slot_id == slot_id && entry.key.target_id == target_id {
                out.push(entry.arena.clone());
            }
        }
        out
    }

    pub fn active_node_count(&self, slot_id: &str) -> usize {
        self.entries
            .iter()
            .flatten()
            .filter(|e| e.key.slot_id == slot_id)
            .map(|e| e.arena.nodes.len())
            .sum()
    }

    pub fn mounted_plugin_count(&self, slot_id: &str) -> usize {
        let mut plugins: Vec<&str> = self
            .entries
            .iter()
            .flatten()
            .filter(|e| e.key.slot_id == slot_id)
            .map(|e| e.key.plugin_id.as_str())
            .collect();
        plugins.sort_unstable();
        plugins.dedup();
        plugins.len()
    }

    fn move_to_front(&mut self, idx: usize) {
        if self.head == Some(idx) {
            return;
        }
        self.unlink(idx);
        if let Some(node) = self.entries[idx].as_mut() {
            node.prev = None;
            node.next = self.head;
        }
        if let Some(h) = self.head {
            if let Some(hn) = self.entries[h].as_mut() {
                hn.prev = Some(idx);
            }
        }
        self.head = Some(idx);
        if self.tail.is_none() {
            self.tail = Some(idx);
        }
    }

    fn unlink(&mut self, idx: usize) {
        let (prev, next) = match self.entries[idx].as_ref() {
            Some(node) => (node.prev, node.next),
            None => return,
        };
        if let Some(p) = prev {
            if let Some(pn) = self.entries[p].as_mut() {
                pn.next = next;
            }
        } else {
            self.head = next;
        }
        if let Some(n) = next {
            if let Some(nn) = self.entries[n].as_mut() {
                nn.prev = prev;
            }
        } else {
            self.tail = prev;
        }
        if let Some(node) = self.entries[idx].as_mut() {
            node.prev = None;
            node.next = None;
        }
    }

    fn evict_tail(&mut self) -> Option<ArenaKey> {
        let idx = self.tail?;
        self.unlink(idx);
        let node = self.entries[idx].take()?;
        self.free.push(idx);
        self.map.remove(&node.key);
        self.eviction_count += 1;
        Some(node.key)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HandlerKey {
    pub plugin_id: String,
    pub handler_id: u32,
}

#[derive(Debug, Clone)]
pub struct HandlerRoute {
    pub plugin_id: String,
    pub slot_id: String,
    pub target_id: Snowflake,
    pub node_id: NodeId,
    pub handler_id: u32,
    pub generation: u64,
}

#[derive(Debug, Clone)]
pub struct DispatchedUiEvent {
    pub plugin_id: String,
    pub slot_id: String,
    pub target_id: Snowflake,
    pub node_id: NodeId,
    pub handler_id: u32,
    pub generation: u64,
    pub event: UiEvent,
}

#[derive(Debug, Clone)]
pub struct GutterReservation {
    pub slot_id: String,
    pub target_id: Snowflake,
    pub intrinsic_size: IntrinsicSize,
    pub scroll_policy: ScrollPolicy,
}

#[derive(Debug, Clone)]
pub enum SlotEvalResult {
    Arena(UiArena),
    Template(RenderedTemplate),
}

pub struct SlotEvaluator {
    meta: Arc<FastMetaStore>,
    arenas: Mutex<LruArenaCache>,
    templates: RwLock<FxHashMap<String, Vec<CompiledTemplate>>>,
    handlers: RwLock<FxHashMap<HandlerKey, HandlerRoute>>,
    slot_statuses: RwLock<FxHashMap<String, SlotStatus>>,
    plugin_generations: RwLock<FxHashMap<String, u64>>,
    event_tx: Sender<DispatchedUiEvent>,
    event_rx: Receiver<DispatchedUiEvent>,
    dropped_stale_events: AtomicU64,
    precommit_hits: AtomicU64,
    template_hits: AtomicU64,
}

impl SlotEvaluator {
    pub fn new(meta: Arc<FastMetaStore>) -> Self {
        Self::with_capacity(meta, DEFAULT_VIEWPORT_LRU_CAPACITY, DEFAULT_EVENT_QUEUE_CAPACITY)
    }

    pub fn with_capacity(
        meta: Arc<FastMetaStore>,
        lru_capacity: usize,
        event_queue_capacity: usize,
    ) -> Self {
        let (event_tx, event_rx) = bounded(event_queue_capacity.max(16));
        Self {
            meta,
            arenas: Mutex::new(LruArenaCache::new(lru_capacity)),
            templates: RwLock::new(FxHashMap::default()),
            handlers: RwLock::new(FxHashMap::default()),
            slot_statuses: RwLock::new(FxHashMap::default()),
            plugin_generations: RwLock::new(FxHashMap::default()),
            event_tx,
            event_rx,
            dropped_stale_events: AtomicU64::new(0),
            precommit_hits: AtomicU64::new(0),
            template_hits: AtomicU64::new(0),
        }
    }

    pub fn meta_store(&self) -> &Arc<FastMetaStore> {
        &self.meta
    }

    pub fn bump_plugin_generation(&self, plugin_id: &str) -> u64 {
        let mut gens = self.plugin_generations.write();
        let entry = gens.entry(plugin_id.to_owned()).or_insert(0);
        *entry += 1;
        *entry
    }

    pub fn plugin_generation(&self, plugin_id: &str) -> u64 {
        self.plugin_generations
            .read()
            .get(plugin_id)
            .copied()
            .unwrap_or(1)
    }

    pub fn set_slot_status(&self, slot_id: &str, status: SlotStatus) {
        self.slot_statuses.write().insert(slot_id.to_owned(), status);
    }

    pub fn slot_status(&self, slot_id: &str) -> SlotStatus {
        self.slot_statuses
            .read()
            .get(slot_id)
            .copied()
            .unwrap_or(SlotStatus::ActiveNative)
    }

    pub fn precommit_batch(&self, batch: SlotCommitBatch) -> Result<Vec<ArenaKey>, RuntimeError> {
        self.commit_ops(batch)
    }

    pub fn commit_ops(&self, batch: SlotCommitBatch) -> Result<Vec<ArenaKey>, RuntimeError> {
        if batch.slot_id.is_empty() {
            return Err(RuntimeError::InvalidArgument("slot_id must not be empty".to_owned()));
        }
        let generation = {
            let mut gens = self.plugin_generations.write();
            *gens.entry(batch.plugin_id.clone()).or_insert(1)
        };
        let key = ArenaKey {
            slot_id: batch.slot_id.clone(),
            target_id: batch.target_id,
            plugin_id: batch.plugin_id.clone(),
        };
        let (old_handlers, new_handlers, evicted) = {
            let mut cache = self.arenas.lock();
            if let Some(existing) = cache.get_mut_touch(&key) {
                let old = existing.collect_handlers();
                existing.generation = generation;
                existing.intrinsic_size = batch.intrinsic_size;
                existing.scroll_policy = batch.scroll_policy;
                existing.apply_ops(&batch.ops);
                let new = existing.collect_handlers();
                (old, new, Vec::new())
            } else {
                let mut arena = UiArena::new(
                    batch.plugin_id.clone(),
                    batch.slot_id.clone(),
                    batch.target_id,
                    generation,
                );
                arena.intrinsic_size = batch.intrinsic_size;
                arena.scroll_policy = batch.scroll_policy;
                arena.apply_ops(&batch.ops);
                let new = arena.collect_handlers();
                let evicted = cache.insert(key, arena);
                (Vec::new(), new, evicted)
            }
        };

        let mut handlers = self.handlers.write();
        for (h, _) in old_handlers {
            let hk = HandlerKey {
                plugin_id: batch.plugin_id.clone(),
                handler_id: h,
            };
            if handlers
                .get(&hk)
                .is_some_and(|r| r.slot_id == batch.slot_id && r.target_id == batch.target_id)
            {
                handlers.remove(&hk);
            }
        }
        for evicted_key in &evicted {
            handlers.retain(|_, route| {
                !(route.plugin_id == evicted_key.plugin_id
                    && route.slot_id == evicted_key.slot_id
                    && route.target_id == evicted_key.target_id)
            });
        }
        for (h, node_id) in new_handlers {
            handlers.insert(
                HandlerKey {
                    plugin_id: batch.plugin_id.clone(),
                    handler_id: h,
                },
                HandlerRoute {
                    plugin_id: batch.plugin_id.clone(),
                    slot_id: batch.slot_id.clone(),
                    target_id: batch.target_id,
                    node_id,
                    handler_id: h,
                    generation,
                },
            );
        }
        Ok(evicted)
    }

    pub fn mount_template(&self, template: TemplateDef) -> Result<(), RuntimeError> {
        self.mount_template_with_store_access(template, false)
    }

    pub fn mount_template_with_store_access(
        &self,
        template: TemplateDef,
        allow_store_read: bool,
    ) -> Result<(), RuntimeError> {
        if template.slot_id.is_empty() {
            return Err(RuntimeError::InvalidArgument("template slot_id must not be empty".to_owned()));
        }
        let generation = {
            let mut gens = self.plugin_generations.write();
            *gens.entry(template.plugin_id.clone()).or_insert(1)
        };
        let compiled = self
            .meta
            .compile_template_with_store_access(&template, allow_store_read);
        if let Some(h) = compiled.on_click {
            self.handlers.write().insert(
                HandlerKey {
                    plugin_id: template.plugin_id.clone(),
                    handler_id: h,
                },
                HandlerRoute {
                    plugin_id: template.plugin_id.clone(),
                    slot_id: template.slot_id.clone(),
                    target_id: 0,
                    node_id: 0,
                    handler_id: h,
                    generation,
                },
            );
        }
        let mut map = self.templates.write();
        let list = map.entry(template.slot_id).or_default();
        list.retain(|t| t.plugin_id.as_ref() != template.plugin_id.as_str());
        list.push(compiled);
        Ok(())
    }

    pub fn unmount_plugin_slot(&self, plugin_id: &str, slot_id: &str) {
        self.arenas.lock().remove_by_plugin_slot(plugin_id, slot_id);
        if let Some(list) = self.templates.write().get_mut(slot_id) {
            list.retain(|t| t.plugin_id.as_ref() != plugin_id);
        }
        self.handlers
            .write()
            .retain(|_, r| !(r.plugin_id == plugin_id && r.slot_id == slot_id));
    }

    pub fn unmount_plugin_slot_target(
        &self,
        plugin_id: &str,
        slot_id: &str,
        target_id: Option<Snowflake>,
    ) {
        let Some(tid) = target_id else {
            self.unmount_plugin_slot(plugin_id, slot_id);
            return;
        };
        let key = ArenaKey {
            slot_id: slot_id.to_owned(),
            target_id: tid,
            plugin_id: plugin_id.to_owned(),
        };
        self.arenas.lock().remove(&key);
        self.handlers.write().retain(|_, r| {
            !(r.plugin_id == plugin_id && r.slot_id == slot_id && r.target_id == tid)
        });
    }

    pub fn unmount_plugin(&self, plugin_id: &str) {
        self.arenas.lock().remove_by_plugin(plugin_id);
        for list in self.templates.write().values_mut() {
            list.retain(|t| t.plugin_id.as_ref() != plugin_id);
        }
        self.handlers.write().retain(|_, r| r.plugin_id != plugin_id);
        self.bump_plugin_generation(plugin_id);
    }

    pub fn get_arena(&self, slot_id: &str, target_id: Snowflake, plugin_id: &str) -> Option<UiArena> {
        let key = ArenaKey {
            slot_id: slot_id.to_owned(),
            target_id,
            plugin_id: plugin_id.to_owned(),
        };
        let arena = self.arenas.lock().get_touch(&key).cloned();
        if arena.is_some() {
            self.precommit_hits.fetch_add(1, Ordering::Relaxed);
        }
        arena
    }

    pub fn evaluate_slot(
        &self,
        slot_id: &str,
        target_id: Snowflake,
        store: Option<&dyn ShadowStoreReader>,
    ) -> Vec<SlotEvalResult> {
        let mut results = Vec::new();
        let arenas = self.arenas.lock().collect_slot_target(slot_id, target_id);
        if !arenas.is_empty() {
            self.precommit_hits.fetch_add(arenas.len() as u64, Ordering::Relaxed);
            for arena in arenas {
                results.push(SlotEvalResult::Arena(arena));
            }
        }
        let templates = self.templates.read();
        if let Some(list) = templates.get(slot_id) {
            let mut rendered = Vec::new();
            self.meta.eval_templates_batch(list, target_id, store, &mut rendered);
            if !rendered.is_empty() {
                self.template_hits.fetch_add(rendered.len() as u64, Ordering::Relaxed);
                for item in rendered {
                    results.push(SlotEvalResult::Template(item));
                }
            }
        }
        results
    }

    pub fn evaluate_templates_fast(
        &self,
        slot_id: &str,
        target_id: Snowflake,
        store: Option<&dyn ShadowStoreReader>,
        scratch: &mut TemplateScratch,
    ) -> bool {
        let templates = self.templates.read();
        let Some(list) = templates.get(slot_id) else {
            return false;
        };
        for template in list {
            if self
                .meta
                .eval_template_into_with_locks(template, target_id, store, scratch)
            {
                self.template_hits.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
        false
    }

    pub fn gutter_reservations(&self, slot_id: &str, target_id: Snowflake) -> Vec<GutterReservation> {
        self.arenas
            .lock()
            .collect_slot_target(slot_id, target_id)
            .into_iter()
            .map(|a| GutterReservation {
                slot_id: a.slot_id,
                target_id: a.target_id,
                intrinsic_size: a.intrinsic_size,
                scroll_policy: a.scroll_policy,
            })
            .collect()
    }

    pub fn dispatch_ui_event(
        &self,
        plugin_id: &str,
        handler_id: u32,
        event: UiEvent,
    ) -> Result<bool, RuntimeError> {
        let route = {
            let handlers = self.handlers.read();
            let hk = HandlerKey {
                plugin_id: plugin_id.to_owned(),
                handler_id,
            };
            handlers.get(&hk).cloned()
        };
        let Some(route) = route else {
            self.dropped_stale_events.fetch_add(1, Ordering::Relaxed);
            return Ok(false);
        };
        let current_gen = self.plugin_generation(plugin_id);
        if route.generation != current_gen {
            self.dropped_stale_events.fetch_add(1, Ordering::Relaxed);
            return Ok(false);
        }
        let msg = DispatchedUiEvent {
            plugin_id: route.plugin_id,
            slot_id: route.slot_id,
            target_id: route.target_id,
            node_id: route.node_id,
            handler_id: route.handler_id,
            generation: route.generation,
            event,
        };
        self.event_tx
            .try_send(msg)
            .map_err(|e| RuntimeError::InvalidArgument(format!("ui event queue full: {e}")))?;
        Ok(true)
    }

    pub fn try_recv_ui_event(&self) -> Option<DispatchedUiEvent> {
        self.event_rx.try_recv().ok()
    }

    pub fn drain_ui_events(&self) -> Vec<DispatchedUiEvent> {
        let mut out = Vec::new();
        while let Ok(evt) = self.event_rx.try_recv() {
            out.push(evt);
        }
        out
    }

    pub fn cached_row_count(&self) -> usize {
        self.arenas.lock().len()
    }

    pub fn eviction_count(&self) -> u64 {
        self.arenas.lock().eviction_count()
    }

    pub fn dropped_stale_events(&self) -> u64 {
        self.dropped_stale_events.load(Ordering::Relaxed)
    }

    pub fn precommit_hits(&self) -> u64 {
        self.precommit_hits.load(Ordering::Relaxed)
    }

    pub fn template_hits(&self) -> u64 {
        self.template_hits.load(Ordering::Relaxed)
    }

    pub fn diagnostics(&self) -> Vec<SlotDiagnostics> {
        let arenas = self.arenas.lock();
        let templates = self.templates.read();
        let statuses = self.slot_statuses.read();
        let mut slot_ids: Vec<String> = sunrise_abi::CANONICAL_SLOTS
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        for s in templates.keys() {
            if !slot_ids.contains(s) {
                slot_ids.push(s.clone());
            }
        }
        for s in statuses.keys() {
            if !slot_ids.contains(s) {
                slot_ids.push(s.clone());
            }
        }
        slot_ids
            .into_iter()
            .map(|slot_id| {
                let arena_plugins = arenas.mounted_plugin_count(&slot_id);
                let tmpl_plugins = templates.get(&slot_id).map_or(0, Vec::len);
                let status = statuses
                    .get(&slot_id)
                    .copied()
                    .unwrap_or(SlotStatus::ActiveNative);
                let fallback_reason = if status == SlotStatus::DegradedOverlay {
                    Some("native slot anchor unavailable; using overlay fallback".to_owned())
                } else if status == SlotStatus::Unavailable {
                    Some("slot anchor unresolved".to_owned())
                } else {
                    None
                };
                SlotDiagnostics {
                    active_nodes: arenas.active_node_count(&slot_id),
                    mounted_plugins: arena_plugins + tmpl_plugins,
                    status,
                    fallback_reason,
                    slot_id,
                }
            })
            .collect()
    }
}
