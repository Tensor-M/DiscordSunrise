use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use parking_lot::{Mutex, RwLock};
use rustc_hash::FxHashMap;
use sunrise_abi::{
    LocatorTable, OFF_ITEM_ID, OFF_ITEM_MESSAGE, OFF_MESSAGE_ID, OFF_MESSAGE_SIZE,
    OFF_TIMELINE_CHANNEL, OFF_TIMELINE_DUE, RVA_CLIENT_NOW, RVA_MESSAGE_DROP, Snowflake,
};

use crate::allocator::global_allocator;
use crate::detour::make_cfg_call_thunk;
use crate::loaded_messages::read_message;

const MAX_KEPT_MESSAGES: usize = 1_000;
const MAX_KEPT_BYTES: usize = 4 * 1024 * 1024;
const MAX_TOTAL_KEPT_MESSAGES: usize = MAX_KEPT_MESSAGES * 4;
const MAX_TOTAL_KEPT_BYTES: usize = MAX_KEPT_BYTES * 4;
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
static KEPT: Mutex<Option<KeptMessages>> = Mutex::new(None);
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

struct Kept {
    owners: BTreeSet<String>,
    json: Arc<str>,
    message: Option<MessageArc>,
}

#[derive(Default)]
struct OwnerQuota {
    order: VecDeque<(Snowflake, Snowflake)>,
    bytes: usize,
}

#[derive(Default)]
struct KeptMessages {
    channels: FxHashMap<Snowflake, BTreeMap<Snowflake, Kept>>,
    order: VecDeque<(Snowflake, Snowflake)>,
    bytes: usize,
    owners: FxHashMap<String, OwnerQuota>,
}

impl KeptMessages {
    fn insert(&mut self, channel_id: Snowflake, id: Snowflake, owner: &str, json: Arc<str>) -> bool {
        let existing_channel = self
            .channels
            .get(&channel_id)
            .and_then(|messages| messages.contains_key(&id).then_some(channel_id))
            .or_else(|| {
                self.order
                    .iter()
                    .find(|(_, kept_id)| *kept_id == id)
                    .map(|&(existing_ch, _)| existing_ch)
            });

        if let Some(existing_ch) = existing_channel {
            let entry_len = {
                let Some(kept) = self
                    .channels
                    .get_mut(&existing_ch)
                    .and_then(|messages| messages.get_mut(&id))
                else {
                    return false;
                };
                if !kept.owners.insert(owner.to_owned()) {
                    return false;
                }
                kept.json.len()
            };
            let quota = self.owners.entry(owner.to_owned()).or_default();
            quota.order.push_back((existing_ch, id));
            quota.bytes += entry_len;
            self.enforce_owner_quota(owner);
            return false;
        }

        let entry_len = json.len();
        self.bytes += entry_len;
        let mut owners = BTreeSet::new();
        owners.insert(owner.to_owned());
        self.channels.entry(channel_id).or_default().insert(
            id,
            Kept {
                owners,
                json,
                message: None,
            },
        );
        self.order.push_back((channel_id, id));
        let quota = self.owners.entry(owner.to_owned()).or_default();
        quota.order.push_back((channel_id, id));
        quota.bytes += entry_len;
        self.enforce_owner_quota(owner);
        self.enforce_global_quota();
        self.find(id).is_some()
    }

    fn enforce_owner_quota(&mut self, owner: &str) {
        loop {
            let evict = self.owners.get(owner).and_then(|quota| {
                if quota.order.len() > MAX_KEPT_MESSAGES || quota.bytes > MAX_KEPT_BYTES {
                    quota.order.front().copied()
                } else {
                    None
                }
            });
            let Some((channel_id, id)) = evict else {
                break;
            };
            self.remove_owner(owner, channel_id, id);
        }
    }

    fn enforce_global_quota(&mut self) {
        while self.order.len() > MAX_TOTAL_KEPT_MESSAGES || self.bytes > MAX_TOTAL_KEPT_BYTES {
            let over_bytes = self.bytes > MAX_TOTAL_KEPT_BYTES;
            let victim = self
                .owners
                .iter()
                .filter(|(_, quota)| !quota.order.is_empty())
                .max_by_key(|(owner, quota)| {
                    if over_bytes {
                        (quota.bytes, quota.order.len(), owner.as_str())
                    } else {
                        (quota.order.len(), quota.bytes, owner.as_str())
                    }
                })
                .and_then(|(owner, quota)| {
                    quota
                        .order
                        .front()
                        .copied()
                        .map(|(ch, id)| (owner.clone(), ch, id))
                });
            let Some((owner, channel_id, id)) = victim else {
                break;
            };
            self.remove_owner(&owner, channel_id, id);
        }
    }

    fn remove_owner(&mut self, owner: &str, channel_id: Snowflake, id: Snowflake) -> bool {
        let Some(messages) = self.channels.get_mut(&channel_id) else {
            return false;
        };
        let Some(kept) = messages.get_mut(&id) else {
            return false;
        };
        if !kept.owners.remove(owner) {
            return false;
        }
        let entry_len = kept.json.len();
        let should_remove_entry = kept.owners.is_empty();
        if let Some(quota) = self.owners.get_mut(owner) {
            quota.order.retain(|at| *at != (channel_id, id));
            quota.bytes = quota.bytes.saturating_sub(entry_len);
            if quota.order.is_empty() {
                self.owners.remove(owner);
            }
        }
        if should_remove_entry {
            if let Some(removed) = messages.remove(&id) {
                self.bytes -= removed.json.len();
                self.order.retain(|at| *at != (channel_id, id));
            }
            if messages.is_empty() {
                self.channels.remove(&channel_id);
            }
            return true;
        }
        false
    }

    #[cfg(test)]
    fn remove(&mut self, channel_id: Snowflake, id: Snowflake) {
        let owners: Vec<String> = self
            .channels
            .get(&channel_id)
            .and_then(|messages| messages.get(&id))
            .map(|kept| kept.owners.iter().cloned().collect())
            .unwrap_or_default();
        for owner in owners {
            self.remove_owner(&owner, channel_id, id);
        }
    }

    fn find(&self, id: Snowflake) -> Option<&Kept> {
        let (channel_id, _) = self.order.iter().find(|(_, kept)| *kept == id)?;
        self.channels.get(channel_id)?.get(&id)
    }

    fn forget(&mut self, owner: &str, id: Option<Snowflake>) -> Vec<Snowflake> {
        let owned: Vec<(Snowflake, Snowflake)> = self
            .owners
            .get(owner)
            .map(|quota| {
                quota
                    .order
                    .iter()
                    .filter(|(_, kept)| id.is_none_or(|target| target == *kept))
                    .copied()
                    .collect()
            })
            .unwrap_or_default();
        let mut forgotten = Vec::new();
        for (channel_id, msg_id) in owned {
            if self.remove_owner(owner, channel_id, msg_id) {
                forgotten.push(msg_id);
            }
        }
        forgotten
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

pub fn keep_message(owner: &str, channel_id: Snowflake, id: Snowflake, json: Arc<str>) {
    if KEPT
        .lock()
        .get_or_insert_default()
        .insert(channel_id, id, owner, json)
    {
        CHANGES.fetch_add(1, Ordering::Release);
    }
}

pub fn forget_kept_messages(owner: &str, id: Option<Snowflake>) -> Vec<Snowflake> {
    let forgotten = KEPT
        .lock()
        .as_mut()
        .map(|kept| kept.forget(owner, id))
        .unwrap_or_default();
    if !forgotten.is_empty() {
        CHANGES.fetch_add(1, Ordering::Release);
    }
    forgotten
}

pub fn is_message_kept(id: Snowflake) -> bool {
    KEPT.lock()
        .as_ref()
        .is_some_and(|kept| kept.find(id).is_some())
}

struct Shown {
    channel_id: Snowflake,
    message_id_off: usize,
    messages: Vec<(Snowflake, MessageArc)>,
    entries: Vec<[usize; 2]>,
}

fn kept_for(timeline: *const u8, rows: &[usize]) -> Option<Shown> {
    let layout = (*LAYOUT.read())?;
    let mut kept = KEPT.lock();
    let kept = kept.as_mut().filter(|kept| !kept.channels.is_empty())?;
    let channel_id = unsafe { timeline.add(layout.channel).cast::<u64>().read_unaligned() };
    let messages: Vec<(Snowflake, MessageArc)> = kept
        .channels
        .get_mut(&channel_id)?
        .iter_mut()
        .filter_map(|(&id, kept)| {
            if kept.message.is_none() {
                kept.message = unsafe { MessageArc::from_rows(layout, rows, id) }
                    .or_else(|| MessageArc::from_json(layout, id, &kept.json));
            }
            Some((id, kept.message.clone()?))
        })
        .collect();
    (!messages.is_empty()).then(|| Shown {
        channel_id,
        message_id_off: layout.message_id,
        messages,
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
    sunrise_abi::ffi_guard!(
        "timeline_rows_detour",
        {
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
            let _waiting_guard = if has_kept {
                SHOWN.set(shown);
                Some(sunrise_abi::ThreadLocalFlagGuard::set(&IS_WAITING, true))
            } else {
                None
            };
            let answer = unsafe { orig(rows, timeline, state, locale, old_rows, old_len, changed) };
            if has_kept {
                drop(SHOWN.take());
            }
            answer
        },
        fallback => {
            let orig_addr = ORIG_TIMELINE_ROWS.load(Ordering::Acquire);
            if orig_addr == 0 {
                0
            } else {
                let orig: FnTimelineRows = unsafe { std::mem::transmute(orig_addr) };
                unsafe { orig(rows, timeline, state, locale, old_rows, old_len, changed) }
            }
        }
    )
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
    sunrise_abi::ffi_guard!(
        "message_slices_detour",
        {
            let orig: FnMessageSlices =
                unsafe { std::mem::transmute(ORIG_MESSAGE_SLICES.load(Ordering::Acquire)) };
            let answer = unsafe { orig(slices, messages) };
            if IS_WAITING.replace(false) {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    SHOWN.with_borrow_mut(|shown| unsafe {
                        if let Some(with_kept) =
                            shown.as_mut().and_then(|shown| shown.add_to(*slices))
                        {
                            *slices = with_kept;
                        }
                    });
                }));
            }
            answer
        },
        fallback => {
            let orig_addr = ORIG_MESSAGE_SLICES.load(Ordering::Acquire);
            if orig_addr == 0 {
                0
            } else {
                let orig: FnMessageSlices = unsafe { std::mem::transmute(orig_addr) };
                unsafe { orig(slices, messages) }
            }
        }
    )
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
    sunrise_abi::ffi_guard!(
        "timeline_update_detour",
        {
            let orig: FnTimelineUpdate =
                unsafe { std::mem::transmute(ORIG_TIMELINE_UPDATE.load(Ordering::Acquire)) };
            let is_changed =
                catch_unwind(AssertUnwindSafe(|| unsafe { before_update(timeline) }))
                    .unwrap_or(false);
            let answer = unsafe { orig(timeline, client, u8::from(force != 0 || is_changed)) };
            let _ = catch_unwind(AssertUnwindSafe(|| {
                unsafe { set_alarm(timeline, client) };
                let on_change = is_changed.then(|| *ON_SHOWN_CHANGE.read()).flatten();
                if let Some(on_change) = on_change {
                    on_change();
                }
            }));
            answer
        },
        fallback => {
            let orig_addr = ORIG_TIMELINE_UPDATE.load(Ordering::Acquire);
            if orig_addr == 0 {
                0
            } else {
                let orig: FnTimelineUpdate = unsafe { std::mem::transmute(orig_addr) };
                unsafe { orig(timeline, client, force) }
            }
        }
    )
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
    let Some((layout, clock)) = LAYOUT
        .read()
        .and_then(|layout| Some((layout, layout.clock?)))
    else {
        return;
    };
    let timeline = timeline as usize;
    let channel_id = || unsafe { ((timeline + layout.channel) as *const u64).read() };
    let has_kept = KEPT
        .lock()
        .as_ref()
        .is_some_and(|kept| !kept.channels.is_empty() && kept.channels.contains_key(&channel_id()));
    if !has_kept {
        return;
    }
    let due = (timeline + clock.due) as *mut Due;
    let discords = unsafe { due.read() };
    let sunrises = [1, unsafe { (clock.now)(client) } + ALARM_MS];
    if discords[0] == 1 && discords[1] <= sunrises[1] {
        return;
    }
    if let Some(known) = KNOWN_TIMELINES
        .lock()
        .as_mut()
        .and_then(|known| known.get_mut(&timeline))
    {
        known.alarm = Some(Alarm { sunrises, discords });
        unsafe { due.write(sunrises) };
    }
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
    sunrise_abi::ffi_guard!(
        "message_action_detour",
        {
            if !COPY_ACTIONS.contains(&action) && is_message_kept(message_id) {
                return 0;
            }
            let orig: FnMessageAction =
                unsafe { std::mem::transmute(ORIG_MESSAGE_ACTION.load(Ordering::Acquire)) };
            unsafe { orig(chat, action, message_id, no_ping) }
        },
        fallback => {
            let orig_addr = ORIG_MESSAGE_ACTION.load(Ordering::Acquire);
            if orig_addr == 0 {
                0
            } else {
                let orig: FnMessageAction = unsafe { std::mem::transmute(orig_addr) };
                unsafe { orig(chat, action, message_id, no_ping) }
            }
        }
    )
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

    static UPDATES: Mutex<Vec<(u8, Due)>> = Mutex::new(Vec::new());
    static SHOWN_CHANGES: AtomicUsize = AtomicUsize::new(0);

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
        assert_eq!(update(), Some(ALARM_MS), "the chat is updated again soon");
        assert_eq!(update(), Some(ALARM_MS));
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
        assert_eq!(update(), Some(ALARM_MS));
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
        assert_eq!(SHOWN_CHANGES.load(Ordering::SeqCst), 3);
        assert!(
            discords
                .iter()
                .all(|message| message.strong_count().load(Ordering::SeqCst) == 1)
        );
        drop(discords);
        assert_eq!(LIVE_MESSAGES.load(Ordering::SeqCst), 0);
    }

    fn json_of_len(len: usize) -> Arc<str> {
        "x".repeat(len).into()
    }

    #[test]
    fn the_messages_that_were_deleted_first_are_let_go_first() {
        let mut messages = KeptMessages::default();
        for id in 0..=MAX_KEPT_MESSAGES as u64 {
            messages.insert(id % 2, id, "logger", json_of_len(1));
        }
        assert_eq!(messages.order.len(), MAX_KEPT_MESSAGES);
        assert!(messages.find(0).is_none());
        assert!(messages.find(1).is_some());

        messages.insert(5, 5_000, "logger", json_of_len(MAX_KEPT_BYTES));
        assert_eq!(messages.order, [(5, 5_000)]);
        messages.remove(5, 5_000);
        assert_eq!((messages.bytes, messages.channels.len()), (0, 0));
    }

    #[test]
    fn a_plugin_only_forgets_its_own_messages() {
        let mut messages = KeptMessages::default();
        for (id, owner) in [(1, "logger"), (2, "other"), (3, "logger")] {
            messages.insert(400, id, owner, json_of_len(1));
        }
        assert!(messages.forget("logger", Some(2)).is_empty());
        assert_eq!(messages.forget("logger", Some(1)), [1]);
        assert_eq!(messages.forget("logger", None), [3]);
        assert!(messages.find(2).is_some());
    }

    #[test]
    fn multi_owner_kept_message_survives_until_last_owner_forgets() {
        let mut messages = KeptMessages::default();
        assert!(messages.insert(400, 10, "plugin-a", "original".into()));
        assert!(!messages.insert(400, 10, "plugin-b", "tampered".into()));
        // Re-inserting by the same owner is a no-op and does not double-count quota.
        assert!(!messages.insert(400, 10, "plugin-b", "tampered-again".into()));

        let kept = messages.find(10).expect("message should remain kept");
        assert_eq!(kept.json.as_ref(), "original");
        assert_eq!(kept.owners.len(), 2);
        assert!(kept.owners.contains("plugin-a"));
        assert!(kept.owners.contains("plugin-b"));

        // Plugin B forgetting does not remove plugin A's kept entry or return its ID.
        assert!(messages.forget("plugin-b", Some(10)).is_empty());
        let kept = messages.find(10).expect("plugin A still owns the message");
        assert_eq!(kept.owners.len(), 1);
        assert!(kept.owners.contains("plugin-a"));

        // Only when plugin A also forgets does the entry get removed and returned.
        assert_eq!(messages.forget("plugin-a", Some(10)), [10]);
        assert!(messages.find(10).is_none());
        assert_eq!((messages.bytes, messages.channels.len(), messages.owners.len()), (0, 0, 0));
    }

    #[test]
    fn one_plugin_cannot_evict_another_plugins_kept_messages() {
        let mut messages = KeptMessages::default();
        messages.insert(400, 1, "plugin-a", json_of_len(16));
        messages.insert(400, 1, "plugin-b", json_of_len(16));

        // Plugin B floods past MAX_KEPT_MESSAGES; plugin A's message 1 must stay kept.
        for id in 10..=(10 + MAX_KEPT_MESSAGES as u64 + 5) {
            messages.insert(401, id, "plugin-b", json_of_len(1));
        }
        let kept = messages.find(1).expect("plugin A's kept message must survive plugin B flood");
        assert!(kept.owners.contains("plugin-a"));
        assert!(!kept.owners.contains("plugin-b"));
        assert_eq!(messages.owners["plugin-b"].order.len(), MAX_KEPT_MESSAGES);

        // Plugin B inserts a MAX_KEPT_BYTES payload; plugin A's message 1 still survives.
        messages.insert(402, 999_999, "plugin-b", json_of_len(MAX_KEPT_BYTES));
        assert!(messages.find(1).is_some());
        assert_eq!(messages.owners["plugin-b"].order, [(402, 999_999)]);
    }
}
