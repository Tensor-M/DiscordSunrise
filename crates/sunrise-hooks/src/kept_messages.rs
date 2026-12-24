use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use parking_lot::{Mutex, RwLock};
use rustc_hash::{FxHashMap, FxHashSet};
use sunrise_abi::{
    LocatorTable, OFF_ITEM_ID, OFF_ITEM_MESSAGE, OFF_MESSAGE_ID, OFF_MESSAGE_SIZE,
    OFF_TIMELINE_CHANNEL, OFF_TIMELINE_DUE, RVA_CLIENT_NOW, RVA_MESSAGE_DROP, Snowflake,
};

use crate::allocator::global_allocator;
use crate::detour::make_cfg_call_thunk;
use crate::loaded_messages::read_message;

const MAX_KEPT_MESSAGES: usize = 1_000;
const MAX_KEPT_BYTES: usize = 4 * 1024 * 1024;
const MAX_WINDOW: usize = 1 << 16;
const MAX_KNOWN_TIMELINES: usize = 64;
const ALARM_MS: u64 = 250;
const ARC_HEADER: usize = 16;
const ENTRY_SIZE: usize = 16;
const COPY_ACTIONS: [u8; 2] = [5, 6];

type FnTimelineRows = unsafe extern "C" fn(
    rows: *mut c_void,
    timeline: *const u8,
    state: *const c_void,
    locale: usize,
    old_rows: usize,
    old_len: usize,
    changed: usize,
) -> usize;
type FnMessageSlices =
    unsafe extern "C" fn(slices: *mut [usize; 4], messages: *const c_void) -> usize;
type FnTimelineUpdate =
    unsafe extern "C" fn(timeline: *mut c_void, client: *const c_void, force: u8) -> usize;
type FnMessageAction =
    unsafe extern "C" fn(chat: *const c_void, action: u8, message_id: u64, no_ping: u8) -> usize;
type FnNow = unsafe extern "C" fn(client: *const c_void) -> u64;
type FnDropMessage = unsafe extern "C" fn(message: *mut NonNull<u8>);
type GapCheck = Arc<dyn Fn(Snowflake, Snowflake, Snowflake) -> bool + Send + Sync>;

static ORIG_TIMELINE_ROWS: AtomicUsize = AtomicUsize::new(0);
static ORIG_MESSAGE_SLICES: AtomicUsize = AtomicUsize::new(0);
static ORIG_TIMELINE_UPDATE: AtomicUsize = AtomicUsize::new(0);
static ORIG_MESSAGE_ACTION: AtomicUsize = AtomicUsize::new(0);
static LAYOUT: RwLock<Option<Layout>> = RwLock::new(None);
static KEPT: RwLock<Option<KeptMessages>> = RwLock::new(None);
static HAS_NOTHING_BETWEEN: RwLock<Option<GapCheck>> = RwLock::new(None);
static CHANGES: AtomicU64 = AtomicU64::new(0);
static KNOWN_TIMELINES: Mutex<Option<FxHashMap<usize, Known>>> = Mutex::new(None);
static ON_SHOWN_CHANGE: RwLock<Option<fn()>> = RwLock::new(None);

thread_local! {
    static IS_WAITING: Cell<bool> = const { Cell::new(false) };
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy)]
struct Layout {
    channel: usize,
    message_id: usize,
    arc_size: usize,
    drop_message: FnDropMessage,
    clock: Option<Clock>,
    row: Option<RowLayout>,
}

#[derive(Clone, Copy)]
struct RowLayout {
    id: usize,
    message: usize,
}

#[derive(Clone, Copy)]
struct Clock {
    now: FnNow,
    due: usize,
}

struct MessageArc {
    message: NonNull<u8>,
    drop_message: FnDropMessage,
}

unsafe impl Send for MessageArc {}
unsafe impl Sync for MessageArc {}

impl MessageArc {
    fn from_json(layout: Layout, id: Snowflake, json: &str) -> Option<Self> {
        let allocator = global_allocator()?;
        let message = allocator.alloc(layout.arc_size, 8).ok()?;
        unsafe {
            message.cast::<[usize; 2]>().write([1, 1]);
            if !read_message(message.add(ARC_HEADER).as_ptr(), json) {
                allocator.dealloc(message, layout.arc_size, 8);
                return None;
            }
            let read_id = message.add(layout.message_id).cast::<u64>().read();
            let message = Self {
                message,
                drop_message: layout.drop_message,
            };
            (read_id == id).then_some(message)
        }
    }

    unsafe fn from_rows(layout: Layout, rows: &[usize], id: Snowflake) -> Option<Self> {
        let row_layout = layout.row?;
        rows.iter().find_map(|row| unsafe {
            if ((row + row_layout.id) as *const u64).read() != id {
                return None;
            }
            let message = ((row + row_layout.message) as *const *mut u8).read();
            let message = ManuallyDrop::new(Self {
                message: NonNull::new(message)?,
                drop_message: layout.drop_message,
            });
            let message_id = message.message.add(layout.message_id).cast::<u64>().read();
            (message_id == id).then(|| Self::clone(&message))
        })
    }

    fn strong_count(&self) -> &AtomicUsize {
        unsafe { self.message.cast::<AtomicUsize>().as_ref() }
    }
}

impl Clone for MessageArc {
    fn clone(&self) -> Self {
        self.strong_count().fetch_add(1, Ordering::Relaxed);
        Self { ..*self }
    }
}

impl Drop for MessageArc {
    fn drop(&mut self) {
        if self.strong_count().fetch_sub(1, Ordering::Release) == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            unsafe { (self.drop_message)(&mut self.message) };
        }
    }
}

enum KeptMessage {
    Pending,
    Ready(MessageArc),
    Failed,
}

struct Kept {
    owner: String,
    json: Arc<str>,
    message: KeptMessage,
}

#[derive(Default)]
struct KeptMessages {
    channels: FxHashMap<Snowflake, BTreeMap<Snowflake, Kept>>,
    order: VecDeque<(Snowflake, Snowflake)>,
    ids: FxHashSet<Snowflake>,
    bytes: usize,
}

impl KeptMessages {
    fn insert(&mut self, channel_id: Snowflake, id: Snowflake, kept: Kept) {
        self.remove(channel_id, id);
        self.bytes += kept.json.len();
        self.channels
            .entry(channel_id)
            .or_default()
            .insert(id, kept);
        self.order.push_back((channel_id, id));
        self.ids.insert(id);
        while self.order.len() > MAX_KEPT_MESSAGES || self.bytes > MAX_KEPT_BYTES {
            let Some(&(channel_id, id)) = self.order.front() else {
                break;
            };
            self.remove(channel_id, id);
        }
    }

    fn remove(&mut self, channel_id: Snowflake, id: Snowflake) {
        let Some(messages) = self.channels.get_mut(&channel_id) else {
            return;
        };
        if let Some(kept) = messages.remove(&id) {
            self.bytes -= kept.json.len();
            self.order.retain(|at| *at != (channel_id, id));
            if !self.order.iter().any(|(_, kept_id)| *kept_id == id) {
                self.ids.remove(&id);
            }
        }
        if messages.is_empty() {
            self.channels.remove(&channel_id);
        }
    }

    fn contains(&self, id: Snowflake) -> bool {
        self.ids.contains(&id)
    }

    fn find(&self, id: Snowflake) -> Option<&Kept> {
        if !self.ids.contains(&id) {
            return None;
        }
        let (channel_id, _) = self.order.iter().find(|(_, kept)| *kept == id)?;
        self.channels.get(channel_id)?.get(&id)
    }

    fn forget(&mut self, owner: &str, id: Option<Snowflake>) -> Vec<Snowflake> {
        let forgotten: Vec<(Snowflake, Snowflake)> = self
            .order
            .iter()
            .filter(|(_, kept)| id.is_none_or(|id| id == *kept))
            .filter(|(_, kept)| self.find(*kept).is_some_and(|kept| kept.owner == owner))
            .copied()
            .collect();
        for &(channel_id, id) in &forgotten {
            self.remove(channel_id, id);
        }
        forgotten.into_iter().map(|(_, id)| id).collect()
    }
}

pub fn install_kept_messages(
    module_base: usize,
    locators: &LocatorTable,
    has_nothing_between: impl Fn(Snowflake, Snowflake, Snowflake) -> bool + Send + Sync + 'static,
) -> bool {
    let layout = find_layout(module_base, locators);
    *LAYOUT.write() = layout;
    *HAS_NOTHING_BETWEEN.write() = Some(Arc::new(has_nothing_between));
    layout.is_some()
}

pub fn set_shown_change_callback(callback: fn()) {
    *ON_SHOWN_CHANGE.write() = Some(callback);
}

fn find_clock(module_base: usize, locators: &LocatorTable) -> Option<Clock> {
    let now = locators.rva(RVA_CLIENT_NOW).filter(|rva| *rva > 0)?;
    let now = make_cfg_call_thunk(module_base.wrapping_add(now as usize)).ok()?;
    Some(Clock {
        now: unsafe { std::mem::transmute::<usize, FnNow>(now) },
        due: locators.offset(OFF_TIMELINE_DUE)?,
    })
}

fn find_layout(module_base: usize, locators: &LocatorTable) -> Option<Layout> {
    let drop_message = locators.rva(RVA_MESSAGE_DROP).filter(|rva| *rva > 0)?;
    let drop_message = make_cfg_call_thunk(module_base.wrapping_add(drop_message as usize)).ok()?;
    let layout = Layout {
        channel: locators.offset(OFF_TIMELINE_CHANNEL)?,
        message_id: locators.offset(OFF_MESSAGE_ID)?,
        arc_size: ARC_HEADER + locators.offset(OFF_MESSAGE_SIZE)?,
        drop_message: unsafe { std::mem::transmute::<usize, FnDropMessage>(drop_message) },
        clock: find_clock(module_base, locators),
        row: locators
            .offset(OFF_ITEM_ID)
            .zip(locators.offset(OFF_ITEM_MESSAGE))
            .map(|(id, message)| RowLayout { id, message }),
    };
    (layout.message_id >= ARC_HEADER && layout.message_id + 8 <= layout.arc_size).then_some(layout)
}

pub fn can_keep_messages() -> bool {
    LAYOUT.read().is_some()
        && ORIG_TIMELINE_ROWS.load(Ordering::Acquire) != 0
        && ORIG_MESSAGE_SLICES.load(Ordering::Acquire) != 0
}

fn notify_shown_change() {
    if let Some(on_change) = *ON_SHOWN_CHANGE.read() {
        on_change();
    }
}

pub fn keep_message(owner: &str, channel_id: Snowflake, id: Snowflake, json: Arc<str>) {
    let kept = Kept {
        owner: owner.to_owned(),
        json,
        message: KeptMessage::Pending,
    };
    KEPT.write()
        .get_or_insert_default()
        .insert(channel_id, id, kept);
    CHANGES.fetch_add(1, Ordering::Release);
    notify_shown_change();
}

pub fn forget_kept_messages(owner: &str, id: Option<Snowflake>) -> Vec<Snowflake> {
    let forgotten = KEPT
        .write()
        .as_mut()
        .map(|kept| kept.forget(owner, id))
        .unwrap_or_default();
    if !forgotten.is_empty() {
        CHANGES.fetch_add(1, Ordering::Release);
        notify_shown_change();
    }
    forgotten
}

pub fn is_message_kept(id: Snowflake) -> bool {
    KEPT.read().as_ref().is_some_and(|kept| kept.contains(id))
}

struct Shown {
    channel_id: Snowflake,
    message_id_off: usize,
    messages: Vec<(Snowflake, MessageArc)>,
    entries: Vec<[usize; 2]>,
}

fn kept_for(timeline: *const u8, rows: &[usize]) -> Option<Shown> {
    let layout = (*LAYOUT.read())?;
    let channel_id = unsafe { timeline.add(layout.channel).cast::<u64>().read_unaligned() };

    let mut ready = Vec::new();
    let mut pending = Vec::new();
    {
        let kept = KEPT.read();
        let kept = kept.as_ref().filter(|kept| !kept.channels.is_empty())?;
        let channel = kept.channels.get(&channel_id)?;
        for (&id, entry) in channel {
            match &entry.message {
                KeptMessage::Ready(message) => ready.push((id, message.clone())),
                KeptMessage::Pending => pending.push((id, Arc::clone(&entry.json))),
                KeptMessage::Failed => {}
            }
        }
    }

    if !pending.is_empty() {
        let resolved: Vec<(Snowflake, Arc<str>, Option<MessageArc>)> = pending
            .into_iter()
            .map(|(id, json)| {
                let message = unsafe { MessageArc::from_rows(layout, rows, id) }
                    .or_else(|| MessageArc::from_json(layout, id, &json));
                (id, json, message)
            })
            .collect();

        let mut discarded = Vec::new();
        {
            let mut kept = KEPT.write();
            let mut channel = kept
                .as_mut()
                .and_then(|kept| kept.channels.get_mut(&channel_id));
            for (id, json, message) in resolved {
                let Some(entry) = channel
                    .as_deref_mut()
                    .and_then(|messages| messages.get_mut(&id))
                    .filter(|entry| {
                        Arc::ptr_eq(&entry.json, &json) || entry.json.as_ref() == json.as_ref()
                    })
                else {
                    discarded.push(message);
                    continue;
                };
                match (&entry.message, message) {
                    (KeptMessage::Pending, Some(msg)) => {
                        ready.push((id, msg.clone()));
                        entry.message = KeptMessage::Ready(msg);
                    }
                    (KeptMessage::Pending, None) => {
                        entry.message = KeptMessage::Failed;
                    }
                    (KeptMessage::Ready(existing), extra) => {
                        ready.push((id, existing.clone()));
                        discarded.push(extra);
                    }
                    (KeptMessage::Failed, extra) => {
                        discarded.push(extra);
                    }
                }
            }
        }
        drop(discarded);
        ready.sort_unstable_by_key(|(id, _)| *id);
    }

    (!ready.is_empty()).then(|| Shown {
        channel_id,
        message_id_off: layout.message_id,
        messages: ready,
        entries: Vec::new(),
    })
}

pub fn timeline_rows_hook_target() -> usize {
    timeline_rows_detour as *const () as usize
}

pub fn install_timeline_rows_orig(orig: usize) {
    ORIG_TIMELINE_ROWS.store(orig, Ordering::Release);
}

unsafe extern "C" fn timeline_rows_detour(
    rows: *mut c_void,
    timeline: *const u8,
    state: *const c_void,
    locale: usize,
    old_rows: usize,
    old_len: usize,
    changed: usize,
) -> usize {
    let orig: FnTimelineRows =
        unsafe { std::mem::transmute(ORIG_TIMELINE_ROWS.load(Ordering::Acquire)) };
    let shown = catch_unwind(AssertUnwindSafe(|| {
        let rows = match old_rows {
            0 => &[],
            _ if old_len > MAX_WINDOW => &[],
            _ => unsafe { std::slice::from_raw_parts(old_rows as *const usize, old_len) },
        };
        kept_for(timeline, rows)
    }))
    .unwrap_or(None);
    let has_kept = shown.is_some();
    if has_kept {
        SHOWN.set(shown);
        IS_WAITING.set(true);
    }
    let answer = unsafe { orig(rows, timeline, state, locale, old_rows, old_len, changed) };
    if has_kept {
        IS_WAITING.set(false);
        drop(SHOWN.take());
    }
    answer
}

pub fn message_slices_hook_target() -> usize {
    message_slices_detour as *const () as usize
}

pub fn install_message_slices_orig(orig: usize) {
    ORIG_MESSAGE_SLICES.store(orig, Ordering::Release);
}

unsafe extern "C" fn message_slices_detour(
    slices: *mut [usize; 4],
    messages: *const c_void,
) -> usize {
    let orig: FnMessageSlices =
        unsafe { std::mem::transmute(ORIG_MESSAGE_SLICES.load(Ordering::Acquire)) };
    let answer = unsafe { orig(slices, messages) };
    if IS_WAITING.replace(false) {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            SHOWN.with_borrow_mut(|shown| unsafe {
                if let Some(with_kept) = shown.as_mut().and_then(|shown| shown.add_to(*slices)) {
                    *slices = with_kept;
                }
            });
        }));
    }
    answer
}

impl Shown {
    unsafe fn add_to(&mut self, slices: [usize; 4]) -> Option<[usize; 4]> {
        let [start, end, more, more_end] = slices;
        let mut window: Vec<[usize; 2]> = Vec::new();
        for (start, end) in [(start, end), (more, more_end)] {
            let size = end.checked_sub(start)?;
            if size % ENTRY_SIZE != 0 || size > MAX_WINDOW * ENTRY_SIZE {
                return None;
            }
            window.extend(
                (0..size / ENTRY_SIZE)
                    .map(|at| unsafe { (start as *const [usize; 2]).add(at).read() }),
            );
        }
        let ids: Vec<(Snowflake, bool)> = window
            .iter()
            .map(|[message, flag]| {
                let id = unsafe { ((message + self.message_id_off) as *const u64).read() };
                (id, *flag as u8 == 0)
            })
            .collect();
        let kept: Vec<Snowflake> = self.messages.iter().map(|(id, _)| *id).collect();
        let has_nothing_between = HAS_NOTHING_BETWEEN.read().clone()?;
        let places = place_kept(&ids, &kept, |a, b| {
            has_nothing_between(self.channel_id, a, b)
        })?;
        self.entries = places
            .into_iter()
            .map(|place| match place {
                Place::Discord(at) => window[at],
                Place::Kept(at) => [self.messages[at].1.message.as_ptr() as usize, 0],
            })
            .collect();
        let entries = self.entries.as_ptr_range();
        let end = entries.end as usize;
        Some([entries.start as usize, end, end, end])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Place {
    Discord(usize),
    Kept(usize),
}

fn place_kept(
    window: &[(Snowflake, bool)],
    kept: &[Snowflake],
    has_nothing_between: impl Fn(Snowflake, Snowflake) -> bool,
) -> Option<Vec<Place>> {
    let sent: Vec<Snowflake> = window
        .iter()
        .filter(|(_, is_sent)| *is_sent)
        .map(|(id, _)| *id)
        .collect();
    if !sent.is_sorted() || !kept.is_sorted() {
        return None;
    }
    let is_shown = |id: Snowflake| match (sent.first(), sent.last()) {
        (Some(&oldest), _) if id < oldest => has_nothing_between(id, oldest),
        (_, Some(&newest)) if id > newest => has_nothing_between(newest, id),
        (Some(_), Some(_)) => sent.binary_search(&id).is_err(),
        _ => has_nothing_between(0, Snowflake::MAX),
    };
    let mut kept = kept
        .iter()
        .enumerate()
        .filter(|(_, id)| is_shown(**id))
        .peekable();
    kept.peek()?;
    let sent_end = window
        .iter()
        .rposition(|(_, is_sent)| *is_sent)
        .map_or(0, |at| at + 1);
    let mut places = Vec::with_capacity(window.len() + 8);
    for (at, &(id, is_sent)) in window.iter().enumerate() {
        while let Some((kept_at, _)) =
            kept.next_if(|(_, kept)| at >= sent_end || (is_sent && **kept < id))
        {
            places.push(Place::Kept(kept_at));
        }
        places.push(Place::Discord(at));
    }
    places.extend(kept.map(|(at, _)| Place::Kept(at)));
    Some(places)
}

pub fn timeline_update_hook_target() -> usize {
    timeline_update_detour as *const () as usize
}

pub fn install_timeline_update_orig(orig: usize) {
    ORIG_TIMELINE_UPDATE.store(orig, Ordering::Release);
}

unsafe extern "C" fn timeline_update_detour(
    timeline: *mut c_void,
    client: *const c_void,
    force: u8,
) -> usize {
    let orig: FnTimelineUpdate =
        unsafe { std::mem::transmute(ORIG_TIMELINE_UPDATE.load(Ordering::Acquire)) };
    let is_changed =
        catch_unwind(AssertUnwindSafe(|| unsafe { before_update(timeline) })).unwrap_or(false);
    let answer = unsafe { orig(timeline, client, u8::from(force != 0 || is_changed)) };
    let _ = catch_unwind(AssertUnwindSafe(|| {
        unsafe { set_alarm(timeline, client) };
        let on_change = is_changed.then(|| *ON_SHOWN_CHANGE.read()).flatten();
        if let Some(on_change) = on_change {
            on_change();
        }
    }));
    answer
}

#[derive(Default)]
struct Known {
    changes: u64,
    alarm: Option<Alarm>,
}

struct Alarm {
    sunrises: Due,
    discords: Due,
}

type Due = [u64; 2];

unsafe fn before_update(timeline: *mut c_void) -> bool {
    let latest = CHANGES.load(Ordering::Acquire);
    if latest == 0 {
        return false;
    }
    let mut known = KNOWN_TIMELINES.lock();
    let known = known.get_or_insert_default();
    let timeline = timeline as usize;
    if known.len() >= MAX_KNOWN_TIMELINES && !known.contains_key(&timeline) {
        known.clear();
    }
    let known = known.entry(timeline).or_default();
    let clock = LAYOUT.read().and_then(|layout| layout.clock);
    if let Some((alarm, clock)) = known.alarm.take().zip(clock) {
        let due = (timeline + clock.due) as *mut Due;
        unsafe {
            if due.read() == alarm.sunrises {
                due.write(alarm.discords);
            }
        }
    }
    std::mem::replace(&mut known.changes, latest) != latest
}

unsafe fn set_alarm(timeline: *mut c_void, client: *const c_void) {
    let Some(clock) = LAYOUT.read().and_then(|layout| layout.clock) else {
        return;
    };
    let latest = CHANGES.load(Ordering::Acquire);
    if latest == 0 {
        return;
    }
    let timeline = timeline as usize;
    let has_pending_change = KNOWN_TIMELINES
        .lock()
        .as_ref()
        .and_then(|known| known.get(&timeline))
        .is_none_or(|known| known.changes != latest);
    if !has_pending_change {
        return;
    }
    let due = (timeline + clock.due) as *mut Due;
    let discords = unsafe { due.read() };
    let sunrises = [1, unsafe { (clock.now)(client) } + ALARM_MS];
    if discords[0] == 1 && discords[1] <= sunrises[1] {
        return;
    }
    let mut known_map = KNOWN_TIMELINES.lock();
    let known_map = known_map.get_or_insert_default();
    if known_map.len() >= MAX_KNOWN_TIMELINES && !known_map.contains_key(&timeline) {
        known_map.clear();
    }
    let known = known_map.entry(timeline).or_default();
    if known.changes == CHANGES.load(Ordering::Acquire) {
        return;
    }
    known.alarm = Some(Alarm { sunrises, discords });
    unsafe { due.write(sunrises) };
}

pub fn message_action_hook_target() -> usize {
    message_action_detour as *const () as usize
}

pub fn install_message_action_orig(orig: usize) {
    ORIG_MESSAGE_ACTION.store(orig, Ordering::Release);
}

unsafe extern "C" fn message_action_detour(
    chat: *const c_void,
    action: u8,
    message_id: u64,
    no_ping: u8,
) -> usize {
    if !COPY_ACTIONS.contains(&action) && is_message_kept(message_id) {
        return 0;
    }
    let orig: FnMessageAction =
        unsafe { std::mem::transmute(ORIG_MESSAGE_ACTION.load(Ordering::Acquire)) };
    unsafe { orig(chat, action, message_id, no_ping) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(window: &[(u64, bool)], kept: &[u64], live: &[u64]) -> Option<Vec<u64>> {
        let has_nothing_between = |a: u64, b: u64| !live.iter().any(|id| *id > a && *id < b);
        let places = place_kept(window, kept, has_nothing_between)?;
        let id = |place: &Place| match *place {
            Place::Discord(at) => window[at].0,
            Place::Kept(at) => kept[at],
        };
        Some(places.iter().map(id).collect())
    }

    fn sent(ids: &[u64]) -> Vec<(u64, bool)> {
        ids.iter().map(|id| (*id, true)).collect()
    }

    #[test]
    fn kept_messages_go_where_they_were() {
        let live = [10, 20, 30];
        assert_eq!(
            drawn(&sent(&live), &[15, 25], &live),
            Some(vec![10, 15, 20, 25, 30])
        );
        assert_eq!(
            drawn(&sent(&live), &[5, 35, 36], &live),
            Some(vec![5, 10, 20, 30, 35, 36])
        );
        assert_eq!(drawn(&[], &[5, 6], &[]), Some(vec![5, 6]));
    }

    #[test]
    fn kept_messages_outside_of_the_loaded_part_are_not_drawn() {
        let live = [10, 20, 30, 40, 50];
        let window = sent(&[30, 40]);
        assert_eq!(
            drawn(&window, &[15, 35, 45, 55], &live),
            Some(vec![30, 35, 40, 45])
        );
        assert_eq!(drawn(&window, &[5, 55], &live), None);
        assert_eq!(drawn(&[], &[5], &live), None);
    }

    #[test]
    fn messages_that_are_being_sent_stay_last() {
        let window = [(10, true), (20, true), (7, false), (8, false)];
        assert_eq!(
            drawn(&window, &[15, 25], &[10, 20]),
            Some(vec![10, 15, 20, 25, 7, 8])
        );
        assert_eq!(drawn(&[(7, false)], &[15], &[]), Some(vec![15, 7]));
        let between = [(10, true), (7, false), (20, true)];
        assert_eq!(drawn(&between, &[15], &[10, 20]), Some(vec![10, 7, 15, 20]));
    }

    #[test]
    fn a_window_that_is_not_understood_stays_as_it_is() {
        assert_eq!(drawn(&sent(&[20, 10]), &[15], &[]), None);
        assert_eq!(drawn(&sent(&[10, 20]), &[], &[]), None);
        assert_eq!(drawn(&sent(&[10, 15, 20]), &[15], &[]), None);
    }

    const TEST_LAYOUT: Layout = Layout {
        channel: 8,
        message_id: ARC_HEADER + 24,
        arc_size: 64,
        drop_message: drop_test_message,
        clock: Some(Clock {
            now: test_now,
            due: 16,
        }),
        row: Some(RowLayout { id: 8, message: 16 }),
    };
    static LIVE_MESSAGES: AtomicUsize = AtomicUsize::new(0);
    static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);

    unsafe extern "C" fn test_alloc(size: usize, align: usize) -> *mut u8 {
        LIVE_MESSAGES.fetch_add(1, Ordering::SeqCst);
        unsafe { std::alloc::alloc(std::alloc::Layout::from_size_align(size, align).unwrap()) }
    }

    unsafe extern "C" fn test_dealloc(ptr: *mut u8, size: usize, align: usize) {
        LIVE_MESSAGES.fetch_sub(1, Ordering::SeqCst);
        unsafe {
            std::alloc::dealloc(
                ptr,
                std::alloc::Layout::from_size_align(size, align).unwrap(),
            )
        }
    }

    unsafe extern "C" fn drop_test_message(message: *mut NonNull<u8>) {
        unsafe { test_dealloc((*message).as_ptr(), TEST_LAYOUT.arc_size, 8) }
    }

    unsafe extern "C" fn read_test_message(
        message: *mut u8,
        json: *const u8,
        len: usize,
    ) -> *mut u8 {
        let json = unsafe { std::str::from_utf8(std::slice::from_raw_parts(json, len)) }.unwrap();
        unsafe {
            match json.parse::<u64>() {
                Ok(id) => {
                    message.cast::<u32>().write(0);
                    message.add(24).cast::<u64>().write(id);
                }
                Err(_) => message.cast::<u32>().write(2),
            }
        }
        message
    }

    unsafe extern "C" fn test_slices(slices: *mut [usize; 4], messages: *const c_void) -> usize {
        let entries = unsafe { &*messages.cast::<Vec<[usize; 2]>>() }.as_ptr_range();
        let end = entries.end as usize;
        unsafe { slices.write([entries.start as usize, end, end, end]) };
        slices as usize
    }

    unsafe fn read_ids(messages: *const c_void) -> Vec<u64> {
        let mut slices = [0; 4];
        unsafe { message_slices_detour(&mut slices, messages) };
        let [start, end, more, more_end] = slices;
        assert_eq!(more, more_end);
        (start..end)
            .step_by(ENTRY_SIZE)
            .map(|entry| unsafe {
                let message = *(entry as *const usize);
                *((message + TEST_LAYOUT.message_id) as *const u64)
            })
            .collect()
    }

    unsafe extern "C" fn test_rows(
        rows: *mut c_void,
        _timeline: *const u8,
        messages: *const c_void,
        _locale: usize,
        _old_rows: usize,
        _old_len: usize,
        _changed: usize,
    ) -> usize {
        unsafe {
            *rows.cast::<Vec<u64>>() = read_ids(messages);
            assert_eq!(
                read_ids(messages),
                [10, 20],
                "only the first list is changed"
            );
        }
        77
    }

    unsafe extern "C" fn test_now(client: *const c_void) -> u64 {
        unsafe { client.cast::<u64>().read() }
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static UPDATES: Mutex<Vec<(u8, Due)>> = Mutex::new(Vec::new());
    static SHOWN_CHANGES: AtomicUsize = AtomicUsize::new(0);
    static READ_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn reset_test_state() {
        *KEPT.write() = None;
        *KNOWN_TIMELINES.lock() = None;
        *ON_SHOWN_CHANGE.write() = None;
        *LAYOUT.write() = None;
        *HAS_NOTHING_BETWEEN.write() = None;
        CHANGES.store(0, Ordering::SeqCst);
        ORIG_TIMELINE_ROWS.store(0, Ordering::SeqCst);
        ORIG_MESSAGE_SLICES.store(0, Ordering::SeqCst);
        ORIG_TIMELINE_UPDATE.store(0, Ordering::SeqCst);
        ORIG_MESSAGE_ACTION.store(0, Ordering::SeqCst);
        crate::loaded_messages::install_message_from_json_orig(0);
        UPDATES.lock().clear();
        ACTIONS.lock().clear();
        SHOWN_CHANGES.store(0, Ordering::SeqCst);
        READ_CALLS.store(0, Ordering::SeqCst);
        LIVE_MESSAGES.store(0, Ordering::SeqCst);
        LIVE_BYTES.store(0, Ordering::SeqCst);
    }

    fn install_test_hooks(read_fn: unsafe extern "C" fn(*mut u8, *const u8, usize) -> *mut u8) {
        let allocator = unsafe {
            crate::allocator::TrackingAllocatorBridge::from_raw_fns(
                test_alloc,
                test_dealloc,
                &LIVE_BYTES,
            )
        };
        crate::allocator::register_global_allocator(allocator.unwrap());
        crate::loaded_messages::install_message_from_json_orig(read_fn as *const () as usize);
        install_timeline_rows_orig(test_rows as *const () as usize);
        install_message_slices_orig(test_slices as *const () as usize);
        install_timeline_update_orig(test_update as *const () as usize);
        install_message_action_orig(test_action as *const () as usize);
        *LAYOUT.write() = Some(TEST_LAYOUT);
        *HAS_NOTHING_BETWEEN.write() =
            Some(Arc::new(|_, a, b| !(a < 10 && b > 10 || a < 20 && b > 20)));
    }

    unsafe extern "C" fn test_update(
        timeline: *mut c_void,
        _client: *const c_void,
        force: u8,
    ) -> usize {
        let due = unsafe {
            timeline
                .byte_add(TEST_LAYOUT.clock.unwrap().due)
                .cast::<Due>()
                .read()
        };
        UPDATES.lock().push((force, due));
        0
    }

    static ACTIONS: Mutex<Vec<(u8, u64)>> = Mutex::new(Vec::new());

    unsafe extern "C" fn test_action(
        _chat: *const c_void,
        action: u8,
        id: u64,
        _no_ping: u8,
    ) -> usize {
        ACTIONS.lock().push((action, id));
        0
    }

    #[test]
    fn discord_draws_kept_messages_and_nothing_is_left_of_forgotten_ones() {
        let _guard = TEST_LOCK.lock();
        reset_test_state();

        let allocator = unsafe {
            crate::allocator::TrackingAllocatorBridge::from_raw_fns(
                test_alloc,
                test_dealloc,
                &LIVE_BYTES,
            )
        };
        crate::allocator::register_global_allocator(allocator.unwrap());
        crate::loaded_messages::install_message_from_json_orig(
            read_test_message as *const () as usize,
        );
        install_timeline_rows_orig(test_rows as *const () as usize);
        install_message_slices_orig(test_slices as *const () as usize);
        install_timeline_update_orig(test_update as *const () as usize);
        install_message_action_orig(test_action as *const () as usize);
        assert!(!can_keep_messages());
        *LAYOUT.write() = Some(TEST_LAYOUT);
        *HAS_NOTHING_BETWEEN.write() =
            Some(Arc::new(|_, a, b| !(a < 10 && b > 10 || a < 20 && b > 20)));
        assert!(can_keep_messages());

        let discords: Vec<MessageArc> = ["10", "20"]
            .map(|id| MessageArc::from_json(TEST_LAYOUT, id.parse().unwrap(), id).unwrap())
            .into();
        let window: Vec<[usize; 2]> = discords
            .iter()
            .map(|message| [message.message.as_ptr() as usize, 0])
            .collect();
        let last_seen = MessageArc::from_json(TEST_LAYOUT, 30, "30").unwrap();
        let old_rows = [
            [0, 29, last_seen.message.as_ptr() as usize],
            [0, 30, last_seen.message.as_ptr() as usize],
        ];
        let old_rows = old_rows.each_ref().map(|row| row.as_ptr() as usize);
        let drawn_in = |channel: u64| {
            let timeline = [0, channel];
            let mut rows: Vec<u64> = Vec::new();
            let answer = unsafe {
                timeline_rows_detour(
                    (&raw mut rows).cast(),
                    timeline.as_ptr().cast(),
                    (&raw const window).cast(),
                    0,
                    old_rows.as_ptr() as usize,
                    old_rows.len(),
                    0,
                )
            };
            assert_eq!(answer, 77);
            rows
        };
        set_shown_change_callback(|| {
            SHOWN_CHANGES.fetch_add(1, Ordering::SeqCst);
        });
        let discords_due = [1, 100_000];
        let mut open_chat = [0, 400, discords_due[0], discords_due[1]];
        let mut now = 5_000u64;
        let mut update = || {
            now += ALARM_MS;
            let client = &raw const now;
            unsafe { timeline_update_detour(open_chat.as_mut_ptr().cast(), client.cast(), 0) };
            (open_chat[2] == 1).then(|| open_chat[3] - now)
        };

        assert_eq!(update(), Some(94_750));
        assert_eq!(drawn_in(400), [10, 20]);
        keep_message("logger", 400, 15, "15".into());
        keep_message("logger", 400, 25, "25".into());
        keep_message("logger", 400, 16, "not a message".into());
        keep_message("logger", 400, 17, "18".into());
        assert_eq!(
            update(),
            Some(94_500),
            "consumed changes keep Discord's own due time"
        );
        assert_eq!(update(), Some(94_250));
        for _ in 0..3 {
            assert_eq!(drawn_in(400), [10, 15, 20, 25]);
        }
        assert_eq!(drawn_in(401), [10, 20]);
        assert_eq!(LIVE_MESSAGES.load(Ordering::SeqCst), 5);

        let reply = 0;
        for (action, id) in [(reply, 15), (reply, 20), (COPY_ACTIONS[0], 15)] {
            unsafe { message_action_detour(std::ptr::null(), action, id, 0) };
        }
        assert_eq!(*ACTIONS.lock(), [(reply, 20), (COPY_ACTIONS[0], 15)]);

        keep_message("logger", 402, 30, "30".into());
        assert_eq!(drawn_in(402), [10, 20, 30]);
        assert_eq!(
            LIVE_MESSAGES.load(Ordering::SeqCst),
            5,
            "Discord's own message is shown on"
        );
        assert_eq!(last_seen.strong_count().load(Ordering::SeqCst), 2);
        assert_eq!(forget_kept_messages("logger", Some(30)), [30]);
        assert_eq!(last_seen.strong_count().load(Ordering::SeqCst), 1);
        drop(last_seen);

        assert_eq!(forget_kept_messages("logger", Some(15)), [15]);
        assert_eq!(update(), Some(94_000));
        assert_eq!(drawn_in(400), [10, 20, 25]);
        assert_eq!(LIVE_MESSAGES.load(Ordering::SeqCst), 3);
        assert_eq!(forget_kept_messages("logger", None).len(), 3);
        assert_eq!(drawn_in(400), [10, 20]);
        assert_eq!(update(), Some(93_750), "Discord has its own time back");
        let updates = [0, 1, 0, 1, 1].map(|force| (force, discords_due));
        assert_eq!(
            *UPDATES.lock(),
            updates,
            "Discord never sees the time that Sunrise set"
        );
        // 8 mutations (5 keeps + 3 forgets) + 3 forced timeline updates = 11 wakes.
        assert_eq!(SHOWN_CHANGES.load(Ordering::SeqCst), 11);
        assert!(
            discords
                .iter()
                .all(|message| message.strong_count().load(Ordering::SeqCst) == 1)
        );
        drop(discords);
        assert_eq!(LIVE_MESSAGES.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn malformed_kept_json_is_only_parsed_once() {
        let _guard = TEST_LOCK.lock();
        reset_test_state();

        unsafe extern "C" fn counting_read_message(
            message: *mut u8,
            json: *const u8,
            len: usize,
        ) -> *mut u8 {
            READ_CALLS.fetch_add(1, Ordering::SeqCst);
            unsafe { read_test_message(message, json, len) }
        }

        install_test_hooks(counting_read_message);

        let discords: Vec<MessageArc> = ["10", "20"]
            .map(|id| MessageArc::from_json(TEST_LAYOUT, id.parse().unwrap(), id).unwrap())
            .into();
        let window: Vec<[usize; 2]> = discords
            .iter()
            .map(|message| [message.message.as_ptr() as usize, 0])
            .collect();
        READ_CALLS.store(0, Ordering::SeqCst);

        keep_message("logger", 400, 15, "15".into());
        keep_message("logger", 400, 16, "not a message".into());
        keep_message("logger", 400, 17, "18".into());

        let timeline = [0u64, 400];
        for _ in 0..4 {
            let mut rows: Vec<u64> = Vec::new();
            let answer = unsafe {
                timeline_rows_detour(
                    (&raw mut rows).cast(),
                    timeline.as_ptr().cast(),
                    (&raw const window).cast(),
                    0,
                    0,
                    0,
                    0,
                )
            };
            assert_eq!(answer, 77);
            assert_eq!(rows, [10, 15, 20]);
        }

        assert_eq!(
            READ_CALLS.load(Ordering::SeqCst),
            3,
            "each pending entry (including malformed ones) should only be parsed once"
        );
        assert_eq!(forget_kept_messages("logger", None).len(), 3);
        drop(discords);
        assert_eq!(LIVE_MESSAGES.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn plugin_calls_do_not_block_while_read_message_runs_on_ui_thread() {
        use std::sync::mpsc;
        use std::time::Duration;

        static SLOW_HOOK: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>> = Mutex::new(None);

        unsafe extern "C" fn slow_read_message(
            message: *mut u8,
            json: *const u8,
            len: usize,
        ) -> *mut u8 {
            let text =
                unsafe { std::str::from_utf8(std::slice::from_raw_parts(json, len)) }.unwrap();
            if text == "15" {
                let channels = SLOW_HOOK.lock().take();
                if let Some((entered_tx, release_rx)) = channels {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv_timeout(Duration::from_secs(5));
                }
            }
            unsafe { read_test_message(message, json, len) }
        }

        let _guard = TEST_LOCK.lock();
        reset_test_state();
        install_test_hooks(slow_read_message);

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        *SLOW_HOOK.lock() = Some((entered_tx, release_rx));

        keep_message("logger", 400, 15, "15".into());
        keep_message("logger", 400, 18, "18".into());

        let discords: Vec<MessageArc> = ["10", "20"]
            .map(|id| MessageArc::from_json(TEST_LAYOUT, id.parse().unwrap(), id).unwrap())
            .into();
        let window: Vec<[usize; 2]> = discords
            .iter()
            .map(|message| [message.message.as_ptr() as usize, 0])
            .collect();
        let window_addr = (&raw const window) as usize;

        let ui_thread = std::thread::spawn(move || {
            let timeline = [0u64, 400];
            let mut rows: Vec<u64> = Vec::new();
            let answer = unsafe {
                timeline_rows_detour(
                    (&raw mut rows).cast(),
                    timeline.as_ptr().cast(),
                    window_addr as *const c_void,
                    0,
                    0,
                    0,
                    0,
                )
            };
            assert_eq!(answer, 77);
            rows
        });

        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("UI thread should enter slow read_message");

        // While UI thread is blocked inside read_message, plugin operations must not block.
        let (plugin_done_tx, plugin_done_rx) = mpsc::channel();
        let plugin_thread = std::thread::spawn(move || {
            assert!(is_message_kept(15));
            assert!(!is_message_kept(25));
            keep_message("logger", 400, 25, "25".into());
            assert!(is_message_kept(25));
            // Forget 18 while UI thread is still mid-materialization.
            assert_eq!(forget_kept_messages("logger", Some(18)), [18]);
            assert!(!is_message_kept(18));
            let _ = plugin_done_tx.send(());
        });

        plugin_done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("plugin calls must complete without waiting for read_message");
        plugin_thread.join().unwrap();

        let _ = release_tx.send(());
        let rows = ui_thread.join().unwrap();
        assert_eq!(rows, [10, 15, 20]);
        assert!(!is_message_kept(18));
        assert!(is_message_kept(25));

        assert_eq!(forget_kept_messages("logger", None).len(), 2);
        drop(discords);
        assert_eq!(LIVE_MESSAGES.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn idle_updates_keep_discords_due_and_arm_once_for_mid_update_changes() {
        let _guard = TEST_LOCK.lock();
        reset_test_state();

        static MUTATE_MID_UPDATE: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn test_update_with_mid_mutation(
            timeline: *mut c_void,
            client: *const c_void,
            force: u8,
        ) -> usize {
            let answer = unsafe { test_update(timeline, client, force) };
            if MUTATE_MID_UPDATE.swap(0, Ordering::SeqCst) == 1 {
                keep_message("logger", 400, 25, "25".into());
            }
            answer
        }

        install_test_hooks(read_test_message);
        install_timeline_update_orig(test_update_with_mid_mutation as *const () as usize);

        let discords_due = [1, 100_000];
        let mut open_chat = [0u64, 400, discords_due[0], discords_due[1]];
        let mut now = 5_000u64;
        let mut update = || {
            now += ALARM_MS;
            let client = &raw const now;
            unsafe { timeline_update_detour(open_chat.as_mut_ptr().cast(), client.cast(), 0) };
            ([open_chat[2], open_chat[3]], now)
        };

        keep_message("logger", 400, 15, "15".into());
        // Consumes the keep_message change -> Discord's due is preserved.
        assert_eq!(update().0, discords_due);
        // Subsequent idle updates do not re-arm ALARM_MS.
        assert_eq!(update().0, discords_due);
        assert_eq!(update().0, discords_due);

        // If a plugin mutates KEPT *during* orig(), set_alarm arms ALARM_MS once.
        MUTATE_MID_UPDATE.store(1, Ordering::SeqCst);
        let (armed_due, current_now) = update();
        assert_eq!(armed_due, [1, current_now + ALARM_MS]);

        // Next update restores Discord's original due, consumes the change, and stops re-arming.
        assert_eq!(update().0, discords_due);
        assert_eq!(update().0, discords_due);

        let expected = [
            (1, discords_due),
            (0, discords_due),
            (0, discords_due),
            (0, discords_due),
            (1, discords_due),
            (0, discords_due),
        ];
        assert_eq!(*UPDATES.lock(), expected);
    }

    #[test]
    fn keep_and_forget_while_idle_trigger_wake_and_single_refresh() {
        let _guard = TEST_LOCK.lock();
        reset_test_state();
        install_test_hooks(read_test_message);
        set_shown_change_callback(|| {
            SHOWN_CHANGES.fetch_add(1, Ordering::SeqCst);
        });

        let discords_due = [1, 100_000];
        let mut open_chat = [0u64, 400, discords_due[0], discords_due[1]];
        let mut now = 5_000u64;
        let mut update = || {
            now += ALARM_MS;
            let client = &raw const now;
            unsafe { timeline_update_detour(open_chat.as_mut_ptr().cast(), client.cast(), 0) };
            [open_chat[2], open_chat[3]]
        };

        // Idle baseline: no wake, not forced.
        assert_eq!(update(), discords_due);
        assert_eq!(SHOWN_CHANGES.load(Ordering::SeqCst), 0);

        // Keeping a message while idle wakes UI immediately and forces one refresh.
        keep_message("logger", 400, 15, "15".into());
        assert_eq!(SHOWN_CHANGES.load(Ordering::SeqCst), 1);
        assert_eq!(update(), discords_due);
        assert_eq!(update(), discords_due);

        // No-op forget for another owner does not wake or force a refresh.
        let wakes_before_noop = SHOWN_CHANGES.load(Ordering::SeqCst);
        assert!(forget_kept_messages("other", Some(15)).is_empty());
        assert_eq!(SHOWN_CHANGES.load(Ordering::SeqCst), wakes_before_noop);
        assert_eq!(update(), discords_due);

        // Forgetting the kept message while idle wakes UI and forces one refresh.
        assert_eq!(forget_kept_messages("logger", Some(15)), [15]);
        assert_eq!(SHOWN_CHANGES.load(Ordering::SeqCst), wakes_before_noop + 1);
        assert_eq!(update(), discords_due);
        assert_eq!(update(), discords_due);

        let expected = [
            (0, discords_due),
            (1, discords_due),
            (0, discords_due),
            (0, discords_due),
            (1, discords_due),
            (0, discords_due),
        ];
        assert_eq!(*UPDATES.lock(), expected);
    }

    fn kept(owner: &str, len: usize) -> Kept {
        Kept {
            owner: owner.to_owned(),
            json: "x".repeat(len).into(),
            message: KeptMessage::Pending,
        }
    }

    #[test]
    fn the_messages_that_were_deleted_first_are_let_go_first() {
        let mut messages = KeptMessages::default();
        for id in 0..=MAX_KEPT_MESSAGES as u64 {
            messages.insert(id % 2, id, kept("logger", 1));
        }
        assert_eq!(messages.order.len(), MAX_KEPT_MESSAGES);
        assert!(messages.find(0).is_none());
        assert!(messages.find(1).is_some());

        messages.insert(5, 5_000, kept("logger", MAX_KEPT_BYTES));
        assert_eq!(messages.order, [(5, 5_000)]);
        messages.remove(5, 5_000);
        assert_eq!((messages.bytes, messages.channels.len()), (0, 0));
    }

    #[test]
    fn a_plugin_only_forgets_its_own_messages() {
        let mut messages = KeptMessages::default();
        for (id, owner) in [(1, "logger"), (2, "other"), (3, "logger")] {
            messages.insert(400, id, kept(owner, 1));
        }
        assert!(messages.forget("logger", Some(2)).is_empty());
        assert_eq!(messages.forget("logger", Some(1)), [1]);
        assert_eq!(messages.forget("logger", None), [3]);
        assert!(messages.find(2).is_some());
    }
}
