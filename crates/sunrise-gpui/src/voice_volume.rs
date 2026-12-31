use parking_lot::{Mutex, RwLock};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::mpsc;
use std::time::Duration;
use sunrise_abi::{
    DISCORD_MAX_VOLUME, GLOBAL_VOLUME_SLIDERS, HIGHEST_MAX_VOLUME, HandlerId, LocatorTable,
    OFF_ACCOUNT_CLIENT, OFF_ACCOUNT_ID, RVA_ACCOUNT_BY_ID, RVA_ACCOUNT_GENERATION, RVA_ACCOUNTS,
    RVA_FIRST_ACCOUNT, RVA_VOLUME_APPLY_PERSON, RVA_VOLUME_APPLY_STREAM, RVA_VOLUME_GET_PERSON,
    RVA_VOLUME_GET_STREAM, RVA_VOLUME_QUEUE, RVA_VOLUME_SEND, RVA_VOLUME_SEND_GAIN,
    RVA_VOLUME_SET_PERSON, RVA_VOLUME_SET_STREAM, RVA_VOLUME_SLIDERS, RVA_VOLUME_SLIDERS_DROP,
    RVA_VOLUME_SLIDERS_TAKE, Snowflake, UiEvent, VoiceBoosts, VoiceSource, VolumeLimit,
};

use crate::interaction::emit_owned_ui_event;
use crate::redraw::{AppUpdateBindings, read_at, with_app_update};
use crate::wndproc::{
    is_on_ui_thread, post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd,
};

const RETRY_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RETRIES: u32 = 100;
const LONGEST_READ: Duration = Duration::from_millis(40);

const SAVED_FOR_PERSON: f32 = 199.9;
const SAVED_FOR_STREAM: f32 = 199.8;
const SAVED_TOLERANCE: f32 = 0.02;
const HIGHEST_SAVED: f32 = 200.0;
const MAX_SAVED_BOOSTS: usize = 1024;

type FnGet = unsafe extern "C" fn(client: *const usize, user_id: u64) -> f32;
type FnSet = unsafe extern "C" fn(client: *const usize, commit: u8, user_id: u64, volume: f32);
type FnApply = unsafe extern "C" fn(client: *const usize, user_id: u64);
type FnQueue = unsafe extern "C" fn(
    account_id: u64,
    account_generation: u64,
    user_id: u64,
    is_stream: u8,
    volume: f32,
    unmute: u8,
    commit: u8,
    app: *mut c_void,
);
type FnSend = unsafe extern "C" fn(call: *const c_void, user_id: *const u8, len: usize, value: f32);
type FnAccounts = unsafe extern "C" fn(app: *mut c_void) -> usize;
type FnFirstAccount = unsafe extern "C" fn(accounts: usize) -> usize;
type FnAccountById = unsafe extern "C" fn(accounts: usize, id: u64) -> usize;
type FnAccountGeneration = unsafe extern "C" fn(client: usize) -> u64;
type FnSliders = unsafe extern "C" fn(
    slot: usize,
    account_id: u64,
    account_generation: u64,
    app: *mut c_void,
) -> *mut c_void;
type FnTakeSliders =
    unsafe extern "C" fn(taken: *mut [usize; 3], sliders: *mut c_void, keep: usize);
type FnDropSliders = unsafe extern "C" fn(taken: *mut [usize; 3]);

#[derive(Clone, Copy)]
struct Bindings {
    app: AppUpdateBindings,
    accounts: FnAccounts,
    first_account: FnFirstAccount,
    account_by_id: FnAccountById,
    account_generation: FnAccountGeneration,
    client_off: usize,
    id_off: usize,
    apply_person: FnApply,
    apply_stream: FnApply,
    queue: FnQueue,
    sliders: FnSliders,
    sliders_slot: usize,
    take_sliders: FnTakeSliders,
    drop_sliders: FnDropSliders,
}

pub struct VolumeHook {
    pub rva: &'static str,
    pub id: u32,
    pub name: &'static str,
    pub detour: *const c_void,
    orig: &'static AtomicPtr<c_void>,
}

impl VolumeHook {
    pub fn set_orig(&self, orig: *mut c_void) {
        self.orig.store(orig, Ordering::Release);
    }
}

type SetSliderMax = Box<dyn Fn(f32) + Send + Sync>;

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);
static SLIDER_MAX: Mutex<Option<SetSliderMax>> = Mutex::new(None);
static STATE: RwLock<State> = RwLock::new(State::new());
static CALLS: Mutex<Calls> = Mutex::new(Calls(BTreeMap::new()));
static HAS_BOOSTED: AtomicBool = AtomicBool::new(false);
static NEXT_LIMIT: AtomicU32 = AtomicU32::new(1);

static ORIG_GET_PERSON: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_GET_STREAM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_PERSON: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SET_STREAM: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SEND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_SEND_GAIN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn volume_hooks() -> [VolumeHook; 6] {
    let hook = |rva, id, name, detour, orig| VolumeHook {
        rva,
        id,
        name,
        detour,
        orig,
    };
    [
        hook(
            RVA_VOLUME_GET_PERSON,
            69,
            "volume_get",
            sunrise_get_person_detour as *const c_void,
            &ORIG_GET_PERSON,
        ),
        hook(
            RVA_VOLUME_GET_STREAM,
            69,
            "volume_get",
            sunrise_get_stream_detour as *const c_void,
            &ORIG_GET_STREAM,
        ),
        hook(
            RVA_VOLUME_SET_PERSON,
            70,
            "volume_set",
            sunrise_set_person_detour as *const c_void,
            &ORIG_SET_PERSON,
        ),
        hook(
            RVA_VOLUME_SET_STREAM,
            70,
            "volume_set",
            sunrise_set_stream_detour as *const c_void,
            &ORIG_SET_STREAM,
        ),
        hook(
            RVA_VOLUME_SEND,
            71,
            "volume_send",
            sunrise_send_volume_detour as *const c_void,
            &ORIG_SEND,
        ),
        hook(
            RVA_VOLUME_SEND_GAIN,
            72,
            "volume_send_gain",
            sunrise_send_gain_detour as *const c_void,
            &ORIG_SEND_GAIN,
        ),
    ]
}

pub fn set_slider_max(set: impl Fn(f32) + Send + Sync + 'static) {
    *SLIDER_MAX.lock() = Some(Box::new(set));
}

pub fn install_voice_volume_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) -> bool {
    let bindings = find_bindings(module_base, locators, wrap);
    let is_found = bindings.is_some();
    *BINDINGS.lock() = bindings;
    is_found
}

fn find_bindings(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) -> Option<Bindings> {
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .and_then(|rva| wrap(module_base.saturating_add(rva as usize)))
    };
    let accounts = function(RVA_ACCOUNTS)?;
    let first_account = function(RVA_FIRST_ACCOUNT)?;
    let account_by_id = function(RVA_ACCOUNT_BY_ID)?;
    let account_generation = function(RVA_ACCOUNT_GENERATION)?;
    let apply_person = function(RVA_VOLUME_APPLY_PERSON)?;
    let apply_stream = function(RVA_VOLUME_APPLY_STREAM)?;
    let queue = function(RVA_VOLUME_QUEUE)?;
    let sliders = function(RVA_VOLUME_SLIDERS)?;
    let take_sliders = function(RVA_VOLUME_SLIDERS_TAKE)?;
    let drop_sliders = function(RVA_VOLUME_SLIDERS_DROP)?;
    let sliders_slot = locators.global(GLOBAL_VOLUME_SLIDERS)? as usize;
    Some(unsafe {
        Bindings {
            app: AppUpdateBindings::from_locators(module_base, locators, &wrap)?,
            accounts: std::mem::transmute::<usize, FnAccounts>(accounts),
            first_account: std::mem::transmute::<usize, FnFirstAccount>(first_account),
            account_by_id: std::mem::transmute::<usize, FnAccountById>(account_by_id),
            account_generation: std::mem::transmute::<usize, FnAccountGeneration>(
                account_generation,
            ),
            client_off: locators.offset(OFF_ACCOUNT_CLIENT)?,
            id_off: locators.offset(OFF_ACCOUNT_ID)?,
            apply_person: std::mem::transmute::<usize, FnApply>(apply_person),
            apply_stream: std::mem::transmute::<usize, FnApply>(apply_stream),
            queue: std::mem::transmute::<usize, FnQueue>(queue),
            sliders: std::mem::transmute::<usize, FnSliders>(sliders),
            sliders_slot: module_base.saturating_add(sliders_slot),
            take_sliders: std::mem::transmute::<usize, FnTakeSliders>(take_sliders),
            drop_sliders: std::mem::transmute::<usize, FnDropSliders>(drop_sliders),
        }
    })
}

fn volume_of(percent: f32) -> f32 {
    if percent <= 0.0 {
        return 0.0;
    }
    let part = f64::from(percent) / 100.0;
    let gain = if part < 1.0 {
        part.powf(2.8)
    } else {
        10f64.powf((part - 1.0) * 6.0 / 20.0)
    };
    (gain * 100.0) as f32
}

fn percent_of(volume: f32) -> f32 {
    if volume <= 0.0 {
        return 0.0;
    }
    let gain = f64::from(volume) / 100.0;
    let part = if gain < 1.0 {
        gain.powf(1.0 / 2.8)
    } else {
        gain.log10() * 20.0 / 6.0 + 1.0
    };
    (part * 100.0) as f32
}

fn is_boost(percent: f32, max: f32) -> bool {
    percent > DISCORD_MAX_VOLUME && percent <= max
}

fn saved_volume(source: VoiceSource) -> f32 {
    match source {
        VoiceSource::Person(_) => SAVED_FOR_PERSON,
        VoiceSource::Stream(_) => SAVED_FOR_STREAM,
    }
}

fn is_saved_volume(source: VoiceSource, volume: f32) -> bool {
    (volume - saved_volume(source)).abs() < SAVED_TOLERANCE
}

fn user_of(source: VoiceSource) -> Snowflake {
    match source {
        VoiceSource::Person(id) | VoiceSource::Stream(id) => id,
    }
}

struct Limit {
    id: u32,
    max: f32,
    plugin_id: String,
    handler_id: HandlerId,
}

struct State {
    limit: Option<Limit>,
    boosts: VoiceBoosts,
}

impl State {
    const fn new() -> Self {
        Self {
            limit: None,
            boosts: VoiceBoosts {
                people: BTreeMap::new(),
                streams: BTreeMap::new(),
            },
        }
    }

    fn boosts_of(&mut self, source: VoiceSource) -> &mut BTreeMap<Snowflake, f32> {
        match source {
            VoiceSource::Person(_) => &mut self.boosts.people,
            VoiceSource::Stream(_) => &mut self.boosts.streams,
        }
    }

    fn boost(&self, source: VoiceSource) -> Option<f32> {
        let max = self.limit.as_ref()?.max;
        let boosts = match source {
            VoiceSource::Person(_) => &self.boosts.people,
            VoiceSource::Stream(_) => &self.boosts.streams,
        };
        boosts
            .get(&user_of(source))
            .filter(|percent| is_boost(**percent, HIGHEST_MAX_VOLUME))
            .map(|percent| percent.min(max))
            .filter(|percent| is_boost(*percent, max))
    }

    fn change(&mut self, source: VoiceSource, volume: f32) -> (f32, bool) {
        let Some(max) = self.limit.as_ref().map(|limit| limit.max) else {
            return (volume, false);
        };
        let user_id = user_of(source);
        let percent = (percent_of(volume) * 100.0).round() / 100.0;
        if volume <= HIGHEST_SAVED || !is_boost(percent, max) {
            let was_boosted = self.boosts_of(source).remove(&user_id).is_some();
            return (volume, was_boosted);
        }
        let boosts = self.boosts_of(source);
        if !boosts.contains_key(&user_id) && boosts.len() >= MAX_SAVED_BOOSTS {
            return (volume, false);
        }
        let old = boosts.insert(user_id, percent);
        (saved_volume(source), old != Some(percent))
    }

    fn shown(&self, source: VoiceSource, volume: f32) -> f32 {
        match self.boost(source) {
            Some(percent) if is_saved_volume(source, volume) => volume_of(percent),
            _ => volume,
        }
    }

    fn gain(&self, user_id: Snowflake, volume: f32) -> f32 {
        [VoiceSource::Person(user_id), VoiceSource::Stream(user_id)]
            .into_iter()
            .filter(|&source| is_saved_volume(source, volume))
            .find_map(|source| self.boost(source))
            .map(|percent| volume_of(percent) / volume)
            .filter(|gain| (1.0..=highest_gain()).contains(gain))
            .unwrap_or(1.0)
    }
}

fn highest_gain() -> f32 {
    volume_of(HIGHEST_MAX_VOLUME) / (SAVED_FOR_STREAM - SAVED_TOLERANCE)
}

#[derive(Clone, Copy, PartialEq, Debug)]
struct Gains {
    discord: f32,
    boost: f32,
}

struct Calls(BTreeMap<(usize, Snowflake), Gains>);

impl Calls {
    fn update(&mut self, call: usize, user_id: Snowflake, change: impl FnOnce(&mut Gains)) -> f32 {
        let unchanged = Gains {
            discord: 1.0,
            boost: 1.0,
        };
        let mut gains = self.0.get(&(call, user_id)).copied().unwrap_or(unchanged);
        change(&mut gains);
        if gains == unchanged {
            self.0.remove(&(call, user_id));
        } else {
            self.0.insert((call, user_id), gains);
        }
        gains.discord * gains.boost
    }
}

unsafe fn get_volume(
    orig: &AtomicPtr<c_void>,
    client: *const usize,
    source: VoiceSource,
) -> Option<f32> {
    let orig = orig.load(Ordering::Acquire);
    if orig.is_null() {
        return None;
    }
    let orig: FnGet = unsafe { std::mem::transmute(orig) };
    let volume = unsafe { orig(client, user_of(source)) };
    Some(STATE.read().shown(source, volume))
}

pub unsafe extern "C" fn sunrise_get_person_detour(client: *const usize, user_id: u64) -> f32 {
    sunrise_abi::ffi_guard!(
        "sunrise_get_person_detour",
        {
        unsafe { get_volume(&ORIG_GET_PERSON, client, VoiceSource::Person(user_id)) }
            .unwrap_or(100.0)
    },
        fallback => 100.0,
    )
}

pub unsafe extern "C" fn sunrise_get_stream_detour(client: *const usize, user_id: u64) -> f32 {
    sunrise_abi::ffi_guard!(
        "sunrise_get_stream_detour",
        {
        unsafe { get_volume(&ORIG_GET_STREAM, client, VoiceSource::Stream(user_id)) }
            .unwrap_or(18.0)
    },
        fallback => 18.0,
    )
}

unsafe fn set_volume(
    orig: &AtomicPtr<c_void>,
    client: *const usize,
    commit: u8,
    source: VoiceSource,
    volume: f32,
) {
    let (volume, has_changed) = STATE.write().change(source, volume);
    let orig = orig.load(Ordering::Acquire);
    if !orig.is_null() {
        let orig: FnSet = unsafe { std::mem::transmute(orig) };
        unsafe { orig(client, commit, user_of(source), volume) };
    }
    if has_changed {
        tell_plugin();
    }
}

pub unsafe extern "C" fn sunrise_set_person_detour(
    client: *const usize,
    commit: u8,
    user_id: u64,
    volume: f32,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_set_person_detour",
        {
        unsafe {
            set_volume(
                &ORIG_SET_PERSON,
                client,
                commit,
                VoiceSource::Person(user_id),
                volume,
            );
        }
    },
        fallback => (),
    )
}

pub unsafe extern "C" fn sunrise_set_stream_detour(
    client: *const usize,
    commit: u8,
    user_id: u64,
    volume: f32,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_set_stream_detour",
        {
        unsafe {
            set_volume(
                &ORIG_SET_STREAM,
                client,
                commit,
                VoiceSource::Stream(user_id),
                volume,
            );
        }
    },
        fallback => (),
    )
}

fn tell_plugin() {
    let listener = STATE
        .read()
        .limit
        .as_ref()
        .map(|limit| (limit.plugin_id.clone(), limit.handler_id));
    if let Some((plugin_id, handler_id)) = listener {
        let changed = UiEvent::Input(String::new());
        emit_owned_ui_event(Some(&plugin_id), handler_id, None, None, changed);
    }
}

pub fn boosts() -> VoiceBoosts {
    STATE.read().boosts.clone()
}

unsafe fn user_id_from(text: *const u8, len: usize) -> Option<Snowflake> {
    if text.is_null() || !(1..=20).contains(&len) {
        return None;
    }
    let text = unsafe { std::slice::from_raw_parts(text, len) };
    std::str::from_utf8(text).ok()?.parse().ok()
}

unsafe fn send(
    orig: &AtomicPtr<c_void>,
    call: *const c_void,
    user_id: *const u8,
    len: usize,
    value: f32,
) {
    let orig = orig.load(Ordering::Acquire);
    if !orig.is_null() {
        let orig: FnSend = unsafe { std::mem::transmute(orig) };
        unsafe { orig(call, user_id, len, value) };
    }
}

pub unsafe extern "C" fn sunrise_send_volume_detour(
    call: *const c_void,
    user_id: *const u8,
    len: usize,
    volume: f32,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_send_volume_detour",
        {
        unsafe { send(&ORIG_SEND, call, user_id, len, volume) };
        if !HAS_BOOSTED.load(Ordering::Acquire) {
            return;
        }
        let Some(user) = (unsafe { user_id_from(user_id, len) }) else {
            return;
        };
        let boost = STATE.read().gain(user, volume);
        let gain = CALLS
            .lock()
            .update(call as usize, user, |gains| gains.boost = boost);
        unsafe { send(&ORIG_SEND_GAIN, call, user_id, len, gain) };
        tracing::debug!(volume, gain, "sent a volume");
    },
        fallback => (),
    )
}

pub unsafe extern "C" fn sunrise_send_gain_detour(
    call: *const c_void,
    user_id: *const u8,
    len: usize,
    gain: f32,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_send_gain_detour",
        {
            let gain = match unsafe { user_id_from(user_id, len) } {
                Some(user) if gain.is_finite() => {
                    let is_boosted = {
                        let state = STATE.read();
                        state.boost(VoiceSource::Person(user)).is_some()
                            || state.boost(VoiceSource::Stream(user)).is_some()
                    };
                    CALLS.lock().update(call as usize, user, |gains| {
                        gains.discord = gain;
                        if !is_boosted {
                            gains.boost = 1.0;
                        }
                    })
                }
                _ => gain,
            };
            unsafe { send(&ORIG_SEND_GAIN, call, user_id, len, gain) };
        },
        fallback => {
            unsafe { send(&ORIG_SEND_GAIN, call, user_id, len, gain) };
        },
    )
}

fn bindings_if_ready() -> Option<Bindings> {
    let has_hooks = volume_hooks()
        .iter()
        .all(|hook| !hook.orig.load(Ordering::Acquire).is_null());
    let bindings = *BINDINGS.lock();
    bindings.filter(|_| has_hooks && SLIDER_MAX.lock().is_some())
}

pub fn is_voice_volume_ready() -> bool {
    bindings_if_ready().is_some()
}

fn move_slider_max(max: f32) {
    if let Some(set) = &*SLIDER_MAX.lock() {
        set(max);
    }
}

fn boosted_sources(boosts: &VoiceBoosts) -> Vec<VoiceSource> {
    let people = boosts.people.keys().copied().map(VoiceSource::Person);
    let streams = boosts.streams.keys().copied().map(VoiceSource::Stream);
    people.chain(streams).collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RaiseLimitError {
    Unavailable,
    InvalidRange,
    AlreadyOwned(String),
}

pub fn raise_limit(
    plugin_id: &str,
    handler_id: HandlerId,
    limit: VolumeLimit,
    signed_in: Option<Snowflake>,
) -> Result<u32, RaiseLimitError> {
    if !is_voice_volume_ready() {
        return Err(RaiseLimitError::Unavailable);
    }
    let VolumeLimit { max, mut saved } = limit;
    if !(DISCORD_MAX_VOLUME..=HIGHEST_MAX_VOLUME).contains(&max) {
        return Err(RaiseLimitError::InvalidRange);
    }
    for boosts in [&mut saved.people, &mut saved.streams] {
        boosts.retain(|_, percent| is_boost(*percent, HIGHEST_MAX_VOLUME));
        if let Some(&cutoff) = boosts.keys().nth(MAX_SAVED_BOOSTS) {
            let _ = boosts.split_off(&cutoff);
        }
    }
    let (id, changed) = {
        let mut state = STATE.write();
        if let Some(existing) = state.limit.as_ref()
            && existing.plugin_id != plugin_id
        {
            return Err(RaiseLimitError::AlreadyOwned(existing.plugin_id.clone()));
        }
        let id = NEXT_LIMIT.fetch_add(1, Ordering::Relaxed);
        let mut changed = boosted_sources(&saved);
        changed.extend(boosted_sources(&state.boosts));
        *state = State {
            limit: Some(Limit {
                id,
                max,
                plugin_id: plugin_id.to_owned(),
                handler_id,
            }),
            boosts: saved,
        };
        (id, changed)
    };
    HAS_BOOSTED.store(true, Ordering::Release);
    move_slider_max(max);
    refresh(changed, signed_in);
    Ok(id)
}

pub fn restore_limit(id: u32, signed_in: Option<Snowflake>) {
    let boosted = {
        let mut state = STATE.write();
        if state.limit.as_ref().is_none_or(|limit| limit.id != id) {
            return;
        }
        boosted_sources(&std::mem::replace(&mut *state, State::new()).boosts)
    };
    move_slider_max(DISCORD_MAX_VOLUME);
    refresh(boosted, signed_in);
}

struct Account {
    client: usize,
    id: [u64; 2],
}

unsafe fn find_account(
    bindings: Bindings,
    app: *mut c_void,
    signed_in: Option<Snowflake>,
) -> Option<Account> {
    unsafe {
        let accounts = (bindings.accounts)(app);
        if accounts == 0 {
            return None;
        }
        let account = signed_in
            .map(|id| (bindings.account_by_id)(accounts, id))
            .filter(|account| *account != 0)
            .unwrap_or_else(|| (bindings.first_account)(accounts));
        if account == 0 {
            return None;
        }
        let client = account + bindings.client_off;
        Some(Account {
            client: read_at(client, 0),
            id: [
                read_at(account, bindings.id_off),
                (bindings.account_generation)(client),
            ],
        })
    }
}

impl Bindings {
    unsafe fn forget_sliders(&self, account: &Account, app: *mut c_void) {
        let [id, generation] = account.id;
        let mut taken = [0usize; 3];
        unsafe {
            let sliders = (self.sliders)(self.sliders_slot, id, generation, app);
            if !sliders.is_null() {
                (self.take_sliders)(&mut taken, sliders, 0);
                (self.drop_sliders)(&mut taken);
            }
        }
    }
}

fn with_account(
    signed_in: Option<Snowflake>,
    update: impl FnOnce(Bindings, Option<&Account>, *mut c_void) + Send + 'static,
) -> bool {
    let Some((bindings, hwnd)) = bindings_if_ready().zip(subclassed_hwnd()) else {
        return false;
    };
    if is_on_ui_thread() {
        run_or_retry(bindings, signed_in, Box::new(update), MAX_RETRIES);
        return true;
    }
    post_ui_thread_task(hwnd, move |_| {
        run_or_retry(bindings, signed_in, Box::new(update), MAX_RETRIES);
    })
}

type AccountUpdate = Box<dyn FnOnce(Bindings, Option<&Account>, *mut c_void) + Send>;

fn run_or_retry(
    bindings: Bindings,
    signed_in: Option<Snowflake>,
    update: AccountUpdate,
    retries: u32,
) {
    let mut waiting = Some(update);
    with_app_update(bindings.app, |_, app| {
        if let Some(update) = waiting.take() {
            let account = unsafe { find_account(bindings, app, signed_in) };
            update(bindings, account.as_ref(), app);
        }
    });
    if let (Some(update), Some(hwnd)) = (waiting.filter(|_| retries > 0), subclassed_hwnd()) {
        post_ui_thread_task_after(hwnd, RETRY_INTERVAL, move |_| {
            run_or_retry(bindings, signed_in, update, retries - 1);
        });
    }
}

fn refresh(sources: Vec<VoiceSource>, signed_in: Option<Snowflake>) {
    with_account(signed_in, move |bindings, account, app| {
        let Some(account) = account else {
            return;
        };
        unsafe {
            bindings.forget_sliders(account, app);
            for source in sources {
                match source {
                    VoiceSource::Person(id) => (bindings.apply_person)(&account.client, id),
                    VoiceSource::Stream(id) => (bindings.apply_stream)(&account.client, id),
                }
            }
        }
    });
}

pub fn volume(source: VoiceSource, signed_in: Option<Snowflake>) -> Option<f32> {
    let (answer, answered) = mpsc::channel();
    let is_asked = with_account(signed_in, move |_, account, _| {
        let volume = account.and_then(|account| {
            let orig = match source {
                VoiceSource::Person(_) => &ORIG_GET_PERSON,
                VoiceSource::Stream(_) => &ORIG_GET_STREAM,
            };
            unsafe { get_volume(orig, &account.client, source) }
        });
        let _ = answer.send(volume);
    });
    let volume = answered
        .recv_timeout(if is_asked { LONGEST_READ } else { Duration::ZERO })
        .ok()??;
    Some(percent_of(volume).round())
}

pub fn set_voice_volume(source: VoiceSource, percent: f32, signed_in: Option<Snowflake>) -> bool {
    let max = STATE
        .read()
        .limit
        .as_ref()
        .map_or(DISCORD_MAX_VOLUME, |limit| limit.max);
    if !(0.0..=max).contains(&percent) {
        return false;
    }
    with_account(signed_in, move |bindings, account, app| {
        let Some(account) = account else {
            return;
        };
        let [id, generation] = account.id;
        let is_stream = matches!(source, VoiceSource::Stream(_));
        unsafe {
            bindings.forget_sliders(account, app);
            (bindings.queue)(
                id,
                generation,
                user_of(source),
                is_stream.into(),
                volume_of(percent),
                0,
                0,
                app,
            );
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: Snowflake = 100_000_000_000_000_002;
    const PERSON: VoiceSource = VoiceSource::Person(ID);
    const STREAM: VoiceSource = VoiceSource::Stream(ID);
    const SLIDER_200: f32 = 199.526_23;

    fn state(max: f32) -> State {
        State {
            limit: Some(Limit {
                id: 1,
                max,
                plugin_id: "volume-booster".to_owned(),
                handler_id: 1000,
            }),
            boosts: VoiceBoosts::default(),
        }
    }

    fn is_close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn the_curve_is_the_one_of_discords_sliders() {
        for (percent, volume) in [
            (0.0, 0.0),
            (54.203_32, 18.0),
            (100.0, 100.0),
            (200.0, SLIDER_200),
            (300.0, 398.107),
            (400.0, 794.328),
        ] {
            assert!(is_close(volume_of(percent), volume), "{percent}%");
            assert!(is_close(percent_of(volume), percent), "{volume}");
        }
    }

    #[test]
    fn discord_saves_at_most_200_and_the_slider_shows_the_rest() {
        let mut state = state(300.0);
        for (source, saved) in [(PERSON, 199.9), (STREAM, 199.8)] {
            assert_eq!(state.change(source, volume_of(300.0)), (saved, true));
            assert_eq!(state.change(source, volume_of(300.0)), (saved, false), "nothing new");
            assert!(is_close(state.shown(source, saved), volume_of(300.0)));
            assert_eq!(state.shown(source, 50.0), 50.0, "changed on another device");
        }
        assert_eq!(state.boosts.people[&ID], 300.0);
        assert_eq!(state.change(PERSON, SLIDER_200), (SLIDER_200, true));
        assert_eq!(state.shown(PERSON, SLIDER_200), SLIDER_200);
        assert!(state.boosts.people.is_empty());
        assert_eq!(state.boosts.streams.len(), 1, "the stream is separate");
    }

    #[test]
    fn a_volume_that_makes_no_sense_is_not_a_boost() {
        let mut state = state(300.0);
        for volume in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -1.0,
            volume_of(301.0),
        ] {
            let (_, has_changed) = state.change(PERSON, volume);
            assert!(!has_changed && state.boosts.people.is_empty(), "{volume}");
        }
        for percent in [f32::NAN, f32::INFINITY, -1.0, 401.0] {
            state.boosts.people.insert(ID, percent);
            assert_eq!(state.gain(ID, SAVED_FOR_PERSON), 1.0, "{percent}%");
        }
    }

    #[test]
    fn only_the_volume_saved_for_a_boost_is_boosted() {
        let mut state = state(400.0);
        state.change(PERSON, volume_of(400.0));
        assert!(is_close(state.gain(ID, 199.9) * 199.9, volume_of(400.0)));
        for volume in [0.0, 18.0, 100.0, SLIDER_200, HIGHEST_SAVED, SAVED_FOR_STREAM, f32::NAN] {
            assert_eq!(state.gain(ID, volume), 1.0, "{volume}");
        }
        assert_eq!(state.gain(ID + 1, 199.9), 1.0, "somebody else");
        state.limit = None;
        assert_eq!(state.gain(ID, 199.9), 1.0);
        assert_eq!(state.shown(PERSON, 199.9), 199.9);
    }

    #[test]
    fn a_lower_limit_applies_to_boosts_that_are_there() {
        let mut state = state(400.0);
        state.change(PERSON, volume_of(400.0));
        if let Some(limit) = &mut state.limit {
            limit.max = 250.0;
        }
        assert!(is_close(state.shown(PERSON, 199.9), volume_of(250.0)));
        assert_eq!(state.boosts.people[&ID], 400.0, "for when the limit goes up again");
    }

    #[derive(Clone, Copy)]
    struct Engine {
        volume: f32,
        gain: f32,
    }

    impl Engine {
        const NEW: Self = Self {
            volume: 100.0,
            gain: 1.0,
        };

        fn loudness(self) -> f32 {
            self.volume.clamp(0.0, 200.0) / 100.0 * self.gain.clamp(0.0, 10.0)
        }
    }

    static TEST_LOCK: Mutex<()> = Mutex::new(());
    static ENGINE: Mutex<Engine> = Mutex::new(Engine::NEW);
    static LOUDEST: Mutex<f32> = Mutex::new(0.0);
    static SAVED: Mutex<f32> = Mutex::new(100.0);
    static MAX: Mutex<f32> = Mutex::new(200.0);

    fn reset_globals() {
        *BINDINGS.lock() = None;
        *SLIDER_MAX.lock() = None;
        *STATE.write() = State::new();
        CALLS.lock().0.clear();
        HAS_BOOSTED.store(false, Ordering::Release);
        *ENGINE.lock() = Engine::NEW;
        *LOUDEST.lock() = 0.0;
        *SAVED.lock() = 100.0;
        *MAX.lock() = 200.0;
        for hook in volume_hooks() {
            hook.set_orig(std::ptr::null_mut());
        }
    }

    fn hear(change: impl FnOnce(&mut Engine)) {
        let mut engine = ENGINE.lock();
        change(&mut engine);
        let mut loudest = LOUDEST.lock();
        *loudest = loudest.max(engine.loudness());
    }

    unsafe extern "C" fn fake_get(_client: *const usize, _user_id: u64) -> f32 {
        *SAVED.lock()
    }

    unsafe extern "C" fn fake_set(_: *const usize, _: u8, _: u64, volume: f32) {
        *SAVED.lock() = volume.clamp(0.0, 200.0);
    }

    unsafe extern "C" fn fake_send(_: *const c_void, _: *const u8, _: usize, volume: f32) {
        hear(|engine| engine.volume = volume);
    }

    unsafe extern "C" fn fake_send_gain(_: *const c_void, _: *const u8, _: usize, gain: f32) {
        hear(|engine| engine.gain = gain);
    }

    fn install_fakes() {
        use crate::test_support::{
            mock_accounts_null, mock_app_update_bindings, mock_first_account_null,
            mock_generation_zero,
        };
        unsafe extern "C" fn account_by_id(_accounts: usize, _id: u64) -> usize {
            0
        }
        unsafe extern "C" fn apply(_client: *const usize, _user_id: u64) {}
        #[allow(clippy::too_many_arguments)]
        unsafe extern "C" fn queue(
            _: u64,
            _: u64,
            _: u64,
            _: u8,
            _: f32,
            _: u8,
            _: u8,
            _: *mut c_void,
        ) {
        }
        unsafe extern "C" fn sliders(_: usize, _: u64, _: u64, _: *mut c_void) -> *mut c_void {
            std::ptr::null_mut()
        }
        unsafe extern "C" fn take_sliders(_: *mut [usize; 3], _: *mut c_void, _: usize) {}
        unsafe extern "C" fn drop_sliders(_: *mut [usize; 3]) {}
        *BINDINGS.lock() = Some(Bindings {
            app: mock_app_update_bindings(),
            accounts: mock_accounts_null,
            first_account: mock_first_account_null,
            account_by_id,
            account_generation: mock_generation_zero,
            client_off: 0,
            id_off: 0,
            apply_person: apply,
            apply_stream: apply,
            queue,
            sliders,
            sliders_slot: 0,
            take_sliders,
            drop_sliders,
        });
        let origs = [
            fake_get as *mut c_void,
            fake_get as *mut c_void,
            fake_set as *mut c_void,
            fake_set as *mut c_void,
            fake_send as *mut c_void,
            fake_send_gain as *mut c_void,
        ];
        for (hook, orig) in volume_hooks().iter().zip(origs) {
            hook.set_orig(orig);
        }
    }

    fn send_saved(volume: f32) {
        let id = ID.to_string();
        let call = std::ptr::without_provenance(0x5000);
        unsafe { sunrise_send_volume_detour(call, id.as_ptr(), id.len(), volume) };
    }

    fn move_slider(percent: f32) {
        unsafe { sunrise_set_person_detour(std::ptr::null(), 0, ID, volume_of(percent)) };
        send_saved(*SAVED.lock());
    }

    fn without_a_loud_moment(what: &str, change: impl FnOnce()) -> f32 {
        let before = ENGINE.lock().loudness();
        *LOUDEST.lock() = before;
        change();
        let after = ENGINE.lock().loudness();
        assert!(*LOUDEST.lock() <= before.max(after) + 0.001, "{what}");
        after
    }

    fn limit(max: f32) -> VolumeLimit {
        VolumeLimit {
            max,
            saved: STATE.read().boosts.clone(),
        }
    }

    #[test]
    fn a_boost_from_the_slider_to_the_media_process_and_back() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        assert_eq!(
            raise_limit("p", 1, limit(300.0), None),
            Err(RaiseLimitError::Unavailable)
        );
        install_fakes();
        assert_eq!(
            raise_limit("p", 1, limit(300.0), None),
            Err(RaiseLimitError::Unavailable),
            "the sliders are missing"
        );
        set_slider_max(|max| *MAX.lock() = max);
        for max in [f32::NAN, 199.0, 401.0] {
            assert_eq!(
                raise_limit("p", 1, limit(max), None),
                Err(RaiseLimitError::InvalidRange)
            );
        }
        assert_eq!(*MAX.lock(), 200.0);

        move_slider(300.0);
        assert!(is_close(ENGINE.lock().loudness(), 2.0), "without a limit Discord decides");
        move_slider(100.0);

        let raised = raise_limit("p", 1, limit(400.0), None).expect("everything is there");
        assert_eq!(*MAX.lock(), 400.0);
        for percent in [100.0, 400.0, 250.0, 300.0, 50.0, 400.0, 200.0, 390.0, 0.0, 400.0] {
            let loudness = without_a_loud_moment("slider", || move_slider(percent));
            assert!(is_close(loudness, volume_of(percent) / 100.0), "{percent}%");
            let shown = unsafe { sunrise_get_person_detour(std::ptr::null(), ID) };
            assert!(is_close(percent_of(shown), percent.max(0.0)), "{percent}%");
        }
        assert!(*SAVED.lock() <= 200.0);

        let muted = without_a_loud_moment("mute", || send_saved(0.0));
        assert_eq!(muted, 0.0);
        let back = without_a_loud_moment("unmute", || send_saved(*SAVED.lock()));
        assert!(is_close(back, volume_of(400.0) / 100.0));

        *ENGINE.lock() = Engine::NEW;
        let back = without_a_loud_moment("a new call", || send_saved(*SAVED.lock()));
        assert!(is_close(back, volume_of(400.0) / 100.0));

        let id = ID.to_string();
        let call = std::ptr::without_provenance(0x5000);
        let far_away = without_a_loud_moment("far away", || unsafe {
            sunrise_send_gain_detour(call, id.as_ptr(), id.len(), 0.25);
        });
        assert!(is_close(far_away, volume_of(400.0) / 400.0));
        without_a_loud_moment("near", || unsafe {
            sunrise_send_gain_detour(call, id.as_ptr(), id.len(), 1.0);
        });

        let newer = raise_limit("p", 1, limit(400.0), None).expect("a second time");
        restore_limit(raised, None);
        assert_eq!(*MAX.lock(), 400.0, "somebody else has raised it since");
        restore_limit(newer, None);
        assert_eq!(*MAX.lock(), 200.0);
        let off = without_a_loud_moment("turned off", || send_saved(*SAVED.lock()));
        assert!(is_close(off, 1.999), "200%");
        assert!(CALLS.lock().0.is_empty());
    }

    #[test]
    fn another_plugin_cannot_hijack_the_voice_volume_limit() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        install_fakes();
        set_slider_max(|max| *MAX.lock() = max);

        let mut boosts_a = VoiceBoosts::default();
        boosts_a.people.insert(ID, 325.0);
        let limit_a = VolumeLimit {
            max: 350.0,
            saved: boosts_a.clone(),
        };
        let id_a = raise_limit("plugin-a", 10, limit_a, None).expect("plugin-a claims ownership");
        assert_eq!(*MAX.lock(), 350.0);

        let mut boosts_b = VoiceBoosts::default();
        boosts_b.people.insert(ID + 1, 250.0);
        let limit_b = VolumeLimit {
            max: 250.0,
            saved: boosts_b.clone(),
        };
        assert_eq!(
            raise_limit("plugin-b", 20, limit_b.clone(), None),
            Err(RaiseLimitError::AlreadyOwned("plugin-a".to_owned()))
        );
        {
            let state = STATE.read();
            let active = state.limit.as_ref().expect("plugin-a still owns limit");
            assert_eq!(active.id, id_a);
            assert_eq!(active.plugin_id, "plugin-a");
            assert_eq!(active.handler_id, 10);
            assert_eq!(active.max, 350.0);
            assert_eq!(state.boosts, boosts_a);
        }
        assert_eq!(*MAX.lock(), 350.0);

        let mut updated_boosts_a = boosts_a;
        updated_boosts_a.streams.insert(ID, 375.0);
        let id_a2 = raise_limit(
            "plugin-a",
            11,
            VolumeLimit {
                max: 400.0,
                saved: updated_boosts_a.clone(),
            },
            None,
        )
        .expect("owning plugin can re-raise its own limit");
        assert_ne!(id_a2, id_a);
        assert_eq!(*MAX.lock(), 400.0);

        restore_limit(id_a, None);
        {
            let state = STATE.read();
            let active = state.limit.as_ref().expect("old id restore is a no-op");
            assert_eq!(active.id, id_a2);
            assert_eq!(active.plugin_id, "plugin-a");
            assert_eq!(active.handler_id, 11);
            assert_eq!(active.max, 400.0);
            assert_eq!(state.boosts, updated_boosts_a);
        }

        restore_limit(id_a2, None);
        assert!(STATE.read().limit.is_none());
        assert_eq!(*MAX.lock(), DISCORD_MAX_VOLUME);

        let id_b = raise_limit("plugin-b", 20, limit_b, None)
            .expect("plugin-b succeeds after plugin-a restores");
        {
            let state = STATE.read();
            let active = state.limit.as_ref().expect("plugin-b now owns limit");
            assert_eq!(active.id, id_b);
            assert_eq!(active.plugin_id, "plugin-b");
            assert_eq!(active.handler_id, 20);
            assert_eq!(active.max, 250.0);
            assert_eq!(state.boosts, boosts_b);
        }
        assert_eq!(*MAX.lock(), 250.0);

        restore_limit(id_b, None);
        assert!(STATE.read().limit.is_none());
    }

    #[test]
    fn saved_boosts_are_capped_at_max_saved_boosts() {
        let _guard = TEST_LOCK.lock();
        reset_globals();
        install_fakes();
        set_slider_max(|max| *MAX.lock() = max);

        let mut saved = VoiceBoosts::default();
        for i in 0..(MAX_SAVED_BOOSTS as u64 + 50) {
            saved.people.insert(ID + i, 300.0);
            saved.streams.insert(ID + i, 350.0);
        }
        let id = raise_limit("plugin-a", 1, VolumeLimit { max: 400.0, saved }, None)
            .expect("capped boosts succeed");
        let stored = boosts();
        assert_eq!(stored.people.len(), MAX_SAVED_BOOSTS);
        assert_eq!(stored.streams.len(), MAX_SAVED_BOOSTS);
        restore_limit(id, None);
    }

    #[test]
    fn only_a_user_id_is_a_user_id() {
        let read = |text: &str| unsafe { user_id_from(text.as_ptr(), text.len()) };
        assert_eq!(read("100000000000000002"), Some(ID));
        assert_eq!(read(""), None);
        assert_eq!(read("12a"), None);
        assert_eq!(read("999999999999999999999"), None);
        assert_eq!(unsafe { user_id_from(std::ptr::null(), 18) }, None);
    }
}
