//! Plugins' slash commands in Discord's message box.
//!
//! Sending goes through two of Discord's functions. The chat's `submit` reads what was typed and
//! asks `plan` what to do with it: send it, run one of Discord's commands, empty the box, nothing.
//! For a plugin's command the answer is "nothing", and the command runs in the background. When
//! it is done, `submit` is called again for the same chat, and this time the answer is to send
//! what the command returned, or to empty the box. So Discord sends the message itself, with
//! everything that belongs to it, like slowmode, replies and attachments.
//!
//! Discord's list of commands has a fixed table for its own ones. The function that turns it into
//! a list gets a longer table, with the plugins' commands at the end. Discord looks up the command
//! in the message box in the fixed table again, by its name and by its number. Where it finds
//! nothing, it gets the plugin's command, and shows fields for the options like for its own.

use parking_lot::Mutex;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use sunrise_abi::{
    CommandDef, CommandOptionType, LocatorTable, OFF_APP_ENTITIES, OFF_CHAT_BOX, OFF_CHAT_BOX_TEXT,
    OFF_CHAT_ENTER_PICKS, OFF_CHAT_LIST_ROW, RVA_APP_ENTITY, RVA_CHAT_PLAN_DROP,
    RVA_COMMAND_FROM_ROW,
};

use crate::redraw::{AppUpdateBindings, with_window_update};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const RETRY_INTERVAL: Duration = Duration::from_millis(100);
const MAX_RETRIES: u32 = 50;
/// How long pressing Enter again does not run the same command a second time.
const LONGEST_RUN: Duration = Duration::from_secs(15);

const PLAN_NOTHING: i64 = 3;
const PLAN_CLEAR: i64 = 4;
const PLAN_TOO_LONG: i64 = 5;
const PLAN_BLOCKED: i64 = 6;
const PLAN_BOT_COMMAND: i64 = 7;
const PLAN_DISCORD_COMMAND: i64 = 9;

/// What `plan` answers. The rest depends on the tag.
#[repr(C)]
pub struct Plan {
    tag: i64,
    data: [u64; 8],
}

/// GPUI's `Context`: the App and which of its entities is meant.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ViewContext {
    app: usize,
    entity_index: u32,
    entity_generation: u32,
    entity_counts: usize,
    entity_type: [u64; 2],
}

impl ViewContext {
    pub(crate) fn app(&self) -> usize {
        self.app
    }
}

pub type FnChatSubmit = unsafe extern "C" fn(
    chat: *mut c_void,
    flag: u8,
    window: *mut c_void,
    cx: *mut ViewContext,
);
pub type FnChatPlan = unsafe extern "C" fn(
    plan: *mut Plan,
    state: *mut c_void,
    channel_id: u64,
    text: *const u8,
    text_len: usize,
) -> *mut Plan;
pub type FnChatEnter =
    unsafe extern "C" fn(chat: *mut c_void, window: *mut c_void, cx: *mut ViewContext) -> u8;
type FnPlanDrop = unsafe extern "C" fn(plan: *mut Plan);
pub(crate) type FnAppEntity =
    unsafe extern "C" fn(entities: *mut c_void, index: u32, generation: u32) -> *mut c_void;

static ORIG_CHAT_SUBMIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CHAT_PLAN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CHAT_ENTER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COMMAND_LIST: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_TYPED_COMMAND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COMMAND_BY_ID: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

/// Discord answers with these numbers for messages. The rest is something else, like a command.
const MESSAGE_PLANS: std::ops::Range<i64> = i64::MIN..PLAN_NOTHING;

#[derive(Clone, Copy)]
struct Bindings {
    app: AppUpdateBindings,
    entity: FnAppEntity,
    entities_off: usize,
    plan_drop: FnPlanDrop,
    command_from_row: Option<FnCommandFromRow>,
    /// In a chat: which entity its message box is.
    box_off: usize,
    /// In a message box: its text.
    text_off: usize,
    /// In a chat: whether Enter picks something from the list above the message box.
    picks_off: usize,
    /// In a chat: which row of that list is highlighted.
    row_off: usize,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);

/// The chat that a command was typed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Chat {
    window: usize,
    flag: u8,
    cx: ViewContext,
}

/// A command as it stands in the message box, or a message that plugins want to see first.
#[derive(Clone, PartialEq, Eq)]
pub struct TypedCommand {
    pub text: String,
    pub channel_id: u64,
    /// The message that this is an edit of.
    pub edited: Option<u64>,
    chat: Option<Chat>,
    run: u64,
}

/// Without the text, because this ends up in logs.
impl std::fmt::Debug for TypedCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TypedCommand")
            .field("run", &self.run)
            .field("is_edit", &self.edited.is_some())
            .finish_non_exhaustive()
    }
}

impl TypedCommand {
    /// One that nobody typed, so there is no message box to change afterwards.
    pub fn new(text: impl Into<String>, channel_id: u64) -> Self {
        Self {
            text: text.into(),
            channel_id,
            edited: None,
            chat: None,
            run: next_run(),
        }
    }

    pub(crate) fn typed(
        text: &str,
        channel_id: u64,
        window: *mut c_void,
        flag: u8,
        cx: ViewContext,
        edited: Option<u64>,
    ) -> Self {
        let chat = Chat {
            window: window as usize,
            flag,
            cx,
        };
        Self {
            edited,
            chat: Some(chat),
            ..Self::new(text, channel_id)
        }
    }

    /// Different for everything that is typed, even if it is the same text again.
    pub fn run(&self) -> u64 {
        self.run
    }

    fn is_same_text(&self, other: &Self) -> bool {
        let what = |typed: &Self| (typed.channel_id, typed.edited, typed.chat);
        self.text == other.text && what(self) == what(other)
    }
}

fn next_run() -> u64 {
    static NEXT_RUN: AtomicU64 = AtomicU64::new(1);
    NEXT_RUN.fetch_add(1, Ordering::Relaxed)
}

/// What happens to the message box when a command is done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AfterCommand {
    /// The command failed. Its text stays, so that it can be corrected.
    Keep,
    Clear,
    Send(String),
}

/// Whoever runs the commands.
pub trait CommandHost: Send + Sync {
    /// Called on the UI thread for everything that is sent, so it has to be quick.
    fn is_command(&self, text: &str) -> bool;
    /// Called on the UI thread. `finish_command` has to follow, from any thread.
    fn run(&self, command: TypedCommand);
    fn commands(&self) -> Vec<CommandDef>;
    /// Called on the UI thread for every message, so it has to be quick.
    fn wants_messages(&self) -> bool {
        false
    }
    /// Called on the UI thread with a message that is not sent yet, or an edit that is not saved
    /// yet. `finish_command` has to follow, from any thread.
    fn check_message(&self, _message: TypedCommand) {}
}

static HOST: Mutex<Option<Arc<dyn CommandHost>>> = Mutex::new(None);
static RUNNING: Mutex<Vec<(TypedCommand, Instant)>> = Mutex::new(Vec::new());

fn host() -> Option<Arc<dyn CommandHost>> {
    HOST.lock().clone()
}

pub fn register_command_host(host: Arc<dyn CommandHost>) {
    *HOST.lock() = Some(host);
}

/// What `submit` is doing on this thread.
enum Submitting {
    Typed(Chat),
    Finishing {
        command: TypedCommand,
        /// None empties the message box.
        content: Option<String>,
        is_done: bool,
    },
}

thread_local! {
    static SUBMITTING: RefCell<Option<Submitting>> = const { RefCell::new(None) };
    static IS_PLANNING: Cell<bool> = const { Cell::new(false) };
}

pub fn chat_submit_hook_target() -> *const c_void {
    sunrise_chat_submit_detour as *const c_void
}

pub fn chat_plan_hook_target() -> *const c_void {
    sunrise_chat_plan_detour as *const c_void
}

pub fn chat_enter_hook_target() -> *const c_void {
    sunrise_chat_enter_detour as *const c_void
}

pub fn command_list_hook_target() -> *const c_void {
    sunrise_command_list_detour as *const c_void
}

pub fn typed_command_hook_target() -> *const c_void {
    sunrise_typed_command_detour as *const c_void
}

pub fn command_by_id_hook_target() -> *const c_void {
    sunrise_command_by_id_detour as *const c_void
}

pub fn install_chat_submit_orig_ptr(orig: *mut c_void) {
    ORIG_CHAT_SUBMIT.store(orig, Ordering::Release);
}

pub fn install_chat_plan_orig_ptr(orig: *mut c_void) {
    ORIG_CHAT_PLAN.store(orig, Ordering::Release);
}

pub fn install_chat_enter_orig_ptr(orig: *mut c_void) {
    ORIG_CHAT_ENTER.store(orig, Ordering::Release);
}

pub fn install_command_list_orig_ptr(orig: *mut c_void) {
    ORIG_COMMAND_LIST.store(orig, Ordering::Release);
}

pub fn install_typed_command_orig_ptr(orig: *mut c_void) {
    ORIG_TYPED_COMMAND.store(orig, Ordering::Release);
}

pub fn install_command_by_id_orig_ptr(orig: *mut c_void) {
    ORIG_COMMAND_BY_ID.store(orig, Ordering::Release);
}

pub fn is_slash_commands_hook_installed() -> bool {
    BINDINGS.lock().is_some()
        && !ORIG_CHAT_SUBMIT.load(Ordering::Acquire).is_null()
        && !ORIG_CHAT_PLAN.load(Ordering::Acquire).is_null()
        && !ORIG_CHAT_ENTER.load(Ordering::Acquire).is_null()
}

pub fn is_command_list_hook_installed() -> bool {
    !ORIG_COMMAND_LIST.load(Ordering::Acquire).is_null()
}

pub fn are_option_fields_installed() -> bool {
    !ORIG_TYPED_COMMAND.load(Ordering::Acquire).is_null()
        && !ORIG_COMMAND_BY_ID.load(Ordering::Acquire).is_null()
        && command_from_row().is_some()
}

/// Returns false if something is missing. Commands are sent as text then, like without Sunrise.
pub fn install_slash_commands_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> usize,
) -> bool {
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .map(|rva| wrap(module_base.saturating_add(rva as usize)))
    };
    let (Some(app), Some(entity), Some(plan_drop)) = (
        AppUpdateBindings::from_locators(module_base, locators, &wrap),
        function(RVA_APP_ENTITY),
        function(RVA_CHAT_PLAN_DROP),
    ) else {
        return false;
    };
    let (Some(entities_off), Some(box_off), Some(text_off), Some(picks_off), Some(row_off)) = (
        locators.offset(OFF_APP_ENTITIES),
        locators.offset(OFF_CHAT_BOX),
        locators.offset(OFF_CHAT_BOX_TEXT),
        locators.offset(OFF_CHAT_ENTER_PICKS),
        locators.offset(OFF_CHAT_LIST_ROW),
    ) else {
        return false;
    };
    let bindings = unsafe {
        Bindings {
            app,
            entity: std::mem::transmute::<usize, FnAppEntity>(entity),
            entities_off,
            plan_drop: std::mem::transmute::<usize, FnPlanDrop>(plan_drop),
            command_from_row: function(RVA_COMMAND_FROM_ROW)
                .map(|va| std::mem::transmute::<usize, FnCommandFromRow>(va)),
            box_off,
            text_off,
            picks_off,
            row_off,
        }
    };
    *BINDINGS.lock() = Some(bindings);
    true
}

pub unsafe extern "C" fn sunrise_chat_submit_detour(
    chat: *mut c_void,
    flag: u8,
    window: *mut c_void,
    cx: *mut ViewContext,
) {
    let orig = ORIG_CHAT_SUBMIT.load(Ordering::Acquire);
    if orig.is_null() {
        return;
    }
    let orig: FnChatSubmit = unsafe { std::mem::transmute(orig) };
    let typed_in = Chat {
        window: window as usize,
        flag,
        cx: unsafe { cx.read() },
    };
    let outer = SUBMITTING.replace(Some(Submitting::Typed(typed_in)));
    unsafe { orig(chat, flag, window, cx) };
    SUBMITTING.set(outer);
}

/// Enter picks a row while the list of commands is open. Discord opens it again for every colon
/// if it does not know a command's options, and picking would drop what stands behind the name.
/// If someone moved to another row, they want that one, which can be a bot's with the same name.
pub unsafe extern "C" fn sunrise_chat_enter_detour(
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut ViewContext,
) -> u8 {
    let orig = ORIG_CHAT_ENTER.load(Ordering::Acquire);
    if orig.is_null() {
        return 0;
    }
    let orig: FnChatEnter = unsafe { std::mem::transmute(orig) };
    let bindings = *BINDINGS.lock();
    if let Some(bindings) = bindings.filter(|_| !are_option_fields_installed()) {
        unsafe {
            let row = *((chat as usize + bindings.row_off) as *const usize);
            let text = text_in_box(bindings, chat, (*cx).app);
            if row == 0 && text.is_some_and(is_command_with_more) {
                *((chat as usize + bindings.picks_off) as *mut u8) = 0;
            }
        }
    }
    unsafe { orig(chat, window, cx) }
}

unsafe fn entity(bindings: Bindings, app: usize, index: u32, generation: u32) -> *mut c_void {
    let entities = (app + bindings.entities_off) as *mut c_void;
    unsafe { (bindings.entity)(entities, index, generation) }
}

unsafe fn text_in_box<'a>(bindings: Bindings, chat: *mut c_void, app: usize) -> Option<&'a str> {
    unsafe {
        let [index, generation] = *((chat as usize + bindings.box_off) as *const [u32; 2]);
        let message_box = entity(bindings, app, index, generation);
        if message_box.is_null() {
            return None;
        }
        let text = *((message_box as usize + bindings.text_off) as *const StaticStr);
        text.as_str()
    }
}

/// A plugin's command with something behind its name, even if that is only a space.
fn is_command_with_more(text: &str) -> bool {
    text.trim_start().contains(char::is_whitespace)
        && host().is_some_and(|host| host.is_command(text))
}

pub unsafe extern "C" fn sunrise_chat_plan_detour(
    plan: *mut Plan,
    state: *mut c_void,
    channel_id: u64,
    text: *const u8,
    text_len: usize,
) -> *mut Plan {
    let orig = ORIG_CHAT_PLAN.load(Ordering::Acquire);
    if orig.is_null() {
        return plan;
    }
    let orig: FnChatPlan = unsafe { std::mem::transmute(orig) };
    let plan_for = |text: &str| unsafe {
        IS_PLANNING.set(true);
        orig(plan, state, channel_id, text.as_ptr(), text.len());
        IS_PLANNING.set(false);
        (*plan).tag
    };
    let bindings = *BINDINGS.lock();
    let typed = match text.is_null() {
        true => None,
        false => std::str::from_utf8(unsafe { std::slice::from_raw_parts(text, text_len) }).ok(),
    };
    let (Some(bindings), Some(typed), Some(submitting)) = (bindings, typed, SUBMITTING.take())
    else {
        IS_PLANNING.set(true);
        unsafe { orig(plan, state, channel_id, text, text_len) };
        IS_PLANNING.set(false);
        if IS_HOLDING.load(Ordering::Acquire) {
            unsafe { (*plan).tag = PLAN_BLOCKED };
        }
        return plan;
    };
    SUBMIT_COUNT.fetch_add(1, Ordering::Relaxed);
    let answer = |tag: i64| unsafe { (*plan).tag = tag };

    match submitting {
        Submitting::Typed(chat) => {
            let command = TypedCommand {
                chat: Some(chat),
                ..TypedCommand::new(typed, channel_id)
            };
            let tag = plan_for(typed);
            let is_discords = matches!(tag, PLAN_BOT_COMMAND | PLAN_DISCORD_COMMAND);
            if let Some(host) = host().filter(|host| !is_discords && host.is_command(typed)) {
                unsafe { drop_plan(bindings, plan) };
                answer(PLAN_NOTHING);
                if start_running(&command) {
                    host.run(command);
                }
            } else if MESSAGE_PLANS.contains(&tag) && wants_messages() {
                unsafe { drop_plan(bindings, plan) };
                answer(PLAN_NOTHING);
                hand_to_plugins(command);
            }
            unsafe { hold_message(bindings, plan, typed) };
        }
        Submitting::Finishing {
            command, content, ..
        } => {
            // Someone went on typing, or to another channel.
            let is_same = command.text == typed && command.channel_id == channel_id;
            let is_done = match &content {
                _ if !is_same => false,
                None => {
                    answer(PLAN_CLEAR);
                    true
                }
                Some(content) => {
                    let tag = plan_for(content);
                    // Discord says itself why it did not send something.
                    let is_message =
                        !(PLAN_NOTHING..=PLAN_DISCORD_COMMAND).contains(&tag)
                            || matches!(tag, PLAN_TOO_LONG | PLAN_BLOCKED);
                    if !is_message {
                        unsafe { drop_plan(bindings, plan) };
                    }
                    is_message
                }
            };
            if !is_done {
                answer(PLAN_NOTHING);
            }
            unsafe { hold_message(bindings, plan, content.as_deref().unwrap_or_default()) };
            SUBMITTING.set(Some(Submitting::Finishing {
                command,
                content,
                is_done,
            }));
        }
    }
    plan
}

static SUBMIT_COUNT: AtomicU64 = AtomicU64::new(0);
static IS_HOLDING: AtomicBool = AtomicBool::new(false);
static HELD: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Nothing leaves the message box while this is on, neither messages nor Discord's own commands.
/// For trying things out with an account that people know.
pub fn hold_messages(is_on: bool) {
    HELD.lock().clear();
    IS_HOLDING.store(is_on, Ordering::Release);
}

pub fn is_holding_messages() -> bool {
    IS_HOLDING.load(Ordering::Acquire) && is_slash_commands_hook_installed()
}

/// How often something in the message box was sent or tried to. Shows that messages really pass
/// through here before anything is typed that must not be sent.
pub fn submit_count() -> u64 {
    SUBMIT_COUNT.load(Ordering::Relaxed)
}

/// What would have been sent.
pub fn held_messages() -> Vec<String> {
    HELD.lock().clone()
}

unsafe fn hold_message(bindings: Bindings, plan: *mut Plan, text: &str) {
    let is_harmless = matches!(unsafe { (*plan).tag }, PLAN_NOTHING | PLAN_CLEAR);
    if IS_HOLDING.load(Ordering::Acquire) && !is_harmless {
        HELD.lock().push(text.to_owned());
        unsafe {
            drop_plan(bindings, plan);
            (*plan).tag = PLAN_NOTHING;
        }
    }
}

/// Some answers own text. The ones that do not are left alone, as Discord does.
unsafe fn drop_plan(bindings: Bindings, plan: *mut Plan) {
    unsafe {
        if !(PLAN_NOTHING..=PLAN_BLOCKED).contains(&(*plan).tag) {
            (bindings.plan_drop)(plan);
        }
    }
}

pub(crate) fn hold_text(text: &str) {
    HELD.lock().push(text.to_owned());
}

pub(crate) fn wants_messages() -> bool {
    host().is_some_and(|host| host.wants_messages())
}

/// The text stays where it was typed until `finish_command` is called.
pub(crate) fn hand_to_plugins(message: TypedCommand) {
    if let Some(host) = host().filter(|_| start_running(&message)) {
        host.check_message(message);
    }
}

/// False if the same command is running in the same chat already. After `LONGEST_RUN` a new one
/// takes its place, and what comes of the old one no longer counts.
fn start_running(command: &TypedCommand) -> bool {
    let mut running = RUNNING.lock();
    running.retain(|(other, started)| {
        !other.is_same_text(command) || started.elapsed() < LONGEST_RUN
    });
    let is_new = running.iter().all(|(other, _)| !other.is_same_text(command));
    if is_new {
        running.push((command.clone(), Instant::now()));
    }
    is_new
}

fn is_running(command: &TypedCommand) -> bool {
    let running = RUNNING.lock();
    running.iter().any(|(other, _)| other.run == command.run)
}

fn forget_running(command: &TypedCommand) {
    RUNNING.lock().retain(|(other, _)| other.run != command.run);
}

/// Call when a command is done. `on_unsent` is called if there was something to send, and Discord
/// could not be asked to send it.
pub fn finish_command(
    command: &TypedCommand,
    after: AfterCommand,
    on_unsent: impl FnOnce() + Send + 'static,
) {
    let content = match after {
        AfterCommand::Keep => return forget_running(command),
        AfterCommand::Clear => None,
        AfterCommand::Send(content) => Some(content),
    };
    let finish = Finish {
        command: command.clone(),
        on_unsent: content.is_some().then(|| Box::new(on_unsent) as _),
        content,
    };
    match subclassed_hwnd().filter(|_| command.chat.is_some()) {
        Some(hwnd) => {
            post_ui_thread_task(hwnd, move |_| finish.run_or_retry(MAX_RETRIES));
        }
        None => finish.give_up(),
    }
}

struct Finish {
    command: TypedCommand,
    content: Option<String>,
    on_unsent: Option<Box<dyn FnOnce() + Send>>,
}

impl Finish {
    /// Discord's windows cannot be touched while it is updating them.
    fn run_or_retry(self, retries: u32) {
        if !is_running(&self.command) {
            return;
        }
        match self.submit_again() {
            Some(true) => forget_running(&self.command),
            Some(false) => self.give_up(),
            None => match subclassed_hwnd().filter(|_| retries > 0) {
                Some(hwnd) => {
                    post_ui_thread_task_after(hwnd, RETRY_INTERVAL, move |_| {
                        self.run_or_retry(retries - 1)
                    });
                }
                None => self.give_up(),
            },
        }
    }

    fn give_up(self) {
        forget_running(&self.command);
        if let Some(on_unsent) = self.on_unsent {
            on_unsent();
        }
    }

    /// None if Discord is busy, otherwise whether it took the answer.
    fn submit_again(&self) -> Option<bool> {
        let orig = ORIG_CHAT_SUBMIT.load(Ordering::Acquire);
        let bindings = *BINDINGS.lock();
        let (Some(chat), Some(bindings), false) = (self.command.chat, bindings, orig.is_null())
        else {
            return Some(false);
        };
        let submit: FnChatSubmit = unsafe { std::mem::transmute(orig) };
        let mut is_done = false;
        with_window_update(bindings.app, chat.window, |window, app| {
            is_done = unsafe { self.submit_in(bindings, submit, chat, window, app) };
        })
        .then_some(is_done)
    }

    unsafe fn submit_in(
        &self,
        bindings: Bindings,
        submit: FnChatSubmit,
        chat: Chat,
        window: *mut c_void,
        app: *mut c_void,
    ) -> bool {
        let mut cx = chat.cx;
        if app as usize != cx.app {
            return false;
        }
        let view = unsafe { entity(bindings, cx.app, cx.entity_index, cx.entity_generation) };
        // The chat may be closed by now.
        if view.is_null() {
            return false;
        }
        if let Some(message_id) = self.command.edited {
            let (text, content) = (&self.command.text, self.content.as_deref());
            return content.is_some_and(|content| unsafe {
                crate::chat_edits::save(view, window, &mut cx, message_id, text, content)
            });
        }
        let outer = SUBMITTING.replace(Some(Submitting::Finishing {
            command: self.command.clone(),
            content: self.content.clone(),
            is_done: false,
        }));
        unsafe {
            // Otherwise an open list would take this for Enter.
            *((view as usize + bindings.picks_off) as *mut u8) = 0;
            submit(view, chat.flag, window, &mut cx);
        }
        matches!(
            SUBMITTING.replace(outer),
            Some(Submitting::Finishing { is_done: true, .. })
        )
    }
}

/// One of Discord's commands, or one of a command's options, as they are in its tables.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CommandRow {
    /// 0 is always.
    available: [u64; 2],
    name: StaticStr,
    /// Looked up in Discord's translations. If it is not there, `description` is used.
    description_key: StaticStr,
    description: StaticStr,
    options: *const OptionRow,
    options_len: usize,
    is_for_any_box: u8,
    id: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct OptionRow {
    limits: [u64; 4],
    name: StaticStr,
    description_key: StaticStr,
    description: StaticStr,
    is_required: u8,
    flags: [u8; 3],
    kind: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct StaticStr {
    ptr: *const u8,
    len: usize,
}

const _: () = assert!(std::mem::size_of::<CommandRow>() == 0x58);
const _: () = assert!(std::mem::size_of::<OptionRow>() == 0x58);
const _: () = assert!(std::mem::offset_of!(CommandRow, options) == 0x40);
const _: () = assert!(std::mem::offset_of!(CommandRow, id) == 0x51);
const _: () = assert!(std::mem::offset_of!(OptionRow, kind) == 0x54);

const NO_DESCRIPTION_KEY: &str = "SUNRISE_PLUGIN_COMMAND";
const MAX_TEXT_LEN: usize = 1 << 20;
const MAX_NAME_LEN: usize = 32;
const MAX_DESCRIPTION_CHARS: usize = 100;
const MAX_OPTIONS: usize = 25;
const MAX_DISCORD_COMMANDS: usize = 64;
const MAX_PLUGIN_COMMANDS: usize = 150;
/// Each stays in memory, because Discord may keep pointing to it.
const MAX_TABLES: usize = 128;

impl StaticStr {
    fn leak(text: String) -> Self {
        Self::from(&*Box::leak(text.into_boxed_str()))
    }

    pub(crate) unsafe fn as_str<'a>(self) -> Option<&'a str> {
        if self.ptr.is_null() || self.len > MAX_TEXT_LEN {
            return None;
        }
        std::str::from_utf8(unsafe { std::slice::from_raw_parts(self.ptr, self.len) }).ok()
    }
}

impl From<&'static str> for StaticStr {
    fn from(text: &'static str) -> Self {
        Self {
            ptr: text.as_ptr(),
            len: text.len(),
        }
    }
}

/// Discord's table with commands of plugins at the end.
struct CommandTable {
    discords: usize,
    discords_len: usize,
    commands: Vec<CommandDef>,
    rows: &'static [CommandRow],
}

unsafe impl Send for CommandTable {}

static TABLES: Mutex<Vec<CommandTable>> = Mutex::new(Vec::new());

/// The start of the iterator that Discord makes its list from.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandRows {
    next: *const CommandRow,
    end: *const CommandRow,
}

pub type FnCommandList =
    unsafe extern "C" fn(list: *mut c_void, rows: *mut CommandRows) -> *mut c_void;

pub unsafe extern "C" fn sunrise_command_list_detour(
    list: *mut c_void,
    rows: *mut CommandRows,
) -> *mut c_void {
    let orig = ORIG_COMMAND_LIST.load(Ordering::Acquire);
    if orig.is_null() {
        return list;
    }
    let orig: FnCommandList = unsafe { std::mem::transmute(orig) };
    unsafe {
        if let Some(longer) = with_plugin_commands(*rows) {
            *rows = longer;
        }
        orig(list, rows)
    }
}

unsafe fn with_plugin_commands(rows: CommandRows) -> Option<CommandRows> {
    // Listing commands that would be sent as text helps nobody.
    let host = host().filter(|_| is_slash_commands_hook_installed())?;
    let commands = host.commands();
    let bytes = (rows.end as usize).checked_sub(rows.next as usize)?;
    let len = bytes / std::mem::size_of::<CommandRow>();
    let is_table = bytes % std::mem::size_of::<CommandRow>() == 0
        && (1..=MAX_DISCORD_COMMANDS).contains(&len);
    if commands.is_empty() || !is_table {
        return None;
    }
    let mut tables = TABLES.lock();
    let discords = rows.next as usize;
    let known = tables
        .iter()
        .find(|table| table.discords == discords && table.commands == commands);
    let all = match known {
        Some(table) => table.rows,
        None if tables.len() >= MAX_TABLES => return None,
        None => {
            let own = unsafe { std::slice::from_raw_parts(rows.next, len) };
            let rows = build_rows(own, &commands);
            tables.push(CommandTable {
                discords,
                discords_len: len,
                commands,
                rows,
            });
            rows
        }
    };
    let all = all.as_ptr_range();
    Some(CommandRows {
        next: all.start,
        end: all.end,
    })
}

const NO_COMMAND: u64 = u64::MAX;

type Command = [u64; 20];

#[repr(C)]
pub struct FoundCommand {
    command: Command,
    section: EmptyString,
    match_rank: u64,
    options: StaticStr,
}

#[repr(C)]
struct EmptyString {
    capacity: usize,
    text: StaticStr,
}

const _: () = assert!(std::mem::offset_of!(FoundCommand, section) == 0xa0);
const _: () = assert!(std::mem::offset_of!(FoundCommand, options) == 0xc0);
const _: () = assert!(std::mem::size_of::<FoundCommand>() == 0xd0);

pub type FnTypedCommand = unsafe extern "C" fn(
    found: *mut FoundCommand,
    state: *mut c_void,
    channel_id: u64,
    text: *const u8,
    text_len: usize,
    now: u64,
    is_fixed_time: u8,
    language: *mut c_void,
    language_vtable: *const c_void,
) -> *mut FoundCommand;
pub type FnCommandById = unsafe extern "C" fn(
    command: *mut Command,
    state: *mut c_void,
    channel_id: u64,
    id: *const u8,
    id_len: usize,
    language: *mut c_void,
    language_vtable: *const c_void,
) -> *mut Command;
type FnCommandFromRow = unsafe extern "C" fn(
    command: *mut Command,
    state: *mut c_void,
    row: *const CommandRow,
    language: *mut c_void,
    language_vtable: *const c_void,
) -> *mut c_void;

pub unsafe extern "C" fn sunrise_typed_command_detour(
    found: *mut FoundCommand,
    state: *mut c_void,
    channel_id: u64,
    text: *const u8,
    text_len: usize,
    now: u64,
    is_fixed_time: u8,
    language: *mut c_void,
    language_vtable: *const c_void,
) -> *mut FoundCommand {
    let orig = ORIG_TYPED_COMMAND.load(Ordering::Acquire);
    if orig.is_null() {
        return found;
    }
    let orig: FnTypedCommand = unsafe { std::mem::transmute(orig) };
    unsafe {
        orig(
            found,
            state,
            channel_id,
            text,
            text_len,
            now,
            is_fixed_time,
            language,
            language_vtable,
        );
        if (*found).command[0] != NO_COMMAND || IS_PLANNING.get() {
            return found;
        }
        let typed = StaticStr {
            ptr: text,
            len: text_len,
        };
        let typed = typed.as_str().unwrap_or_default().trim_start();
        let name_len = typed.find(char::is_whitespace).unwrap_or(typed.len());
        let (name, options) = typed.split_at(name_len);
        let row = find_plugin_row(|row| {
            row.name.as_str().is_some_and(|other| other.eq_ignore_ascii_case(name))
        });
        if let Some((row, command_from_row)) = row.zip(command_from_row()) {
            command_from_row(&mut (*found).command, state, row, language, language_vtable);
            (*found).section = EmptyString {
                capacity: 0,
                text: "".into(),
            };
            (*found).match_rank = 0;
            (*found).options = options.into();
        }
    }
    found
}

pub unsafe extern "C" fn sunrise_command_by_id_detour(
    command: *mut Command,
    state: *mut c_void,
    channel_id: u64,
    id: *const u8,
    id_len: usize,
    language: *mut c_void,
    language_vtable: *const c_void,
) -> *mut Command {
    let orig = ORIG_COMMAND_BY_ID.load(Ordering::Acquire);
    if orig.is_null() {
        return command;
    }
    let orig: FnCommandById = unsafe { std::mem::transmute(orig) };
    unsafe {
        orig(command, state, channel_id, id, id_len, language, language_vtable);
        if (*command)[0] != NO_COMMAND {
            return command;
        }
        let id = StaticStr {
            ptr: id,
            len: id_len,
        };
        let id = id.as_str().and_then(|id| id.strip_prefix('-')?.parse::<u8>().ok());
        let row = id.and_then(|id| find_plugin_row(|row| row.id == id));
        if let Some((row, command_from_row)) = row.zip(command_from_row()) {
            command_from_row(command, state, row, language, language_vtable);
        }
    }
    command
}

fn command_from_row() -> Option<FnCommandFromRow> {
    BINDINGS.lock().and_then(|bindings| bindings.command_from_row)
}

fn find_plugin_row(is_wanted: impl Fn(&CommandRow) -> bool) -> Option<&'static CommandRow> {
    let host = host().filter(|_| is_slash_commands_hook_installed())?;
    let commands = host.commands();
    let tables = TABLES.lock();
    let table = tables.iter().find(|table| table.commands == commands)?;
    table.rows[table.discords_len..].iter().find(|row| is_wanted(row))
}

fn build_rows(discords: &[CommandRow], commands: &[CommandDef]) -> &'static [CommandRow] {
    let is_taken = |name: &str| {
        discords
            .iter()
            .any(|row| unsafe { row.name.as_str() } == Some(name))
    };
    let ids = (0..=u8::MAX)
        .rev()
        .filter(|id| discords.iter().all(|row| row.id != *id));
    let listed = commands
        .iter()
        .filter(|command| is_listable(&command.name) && !is_taken(&command.name))
        .take(MAX_PLUGIN_COMMANDS);
    let rows: Vec<CommandRow> = discords
        .iter()
        .copied()
        .chain(listed.zip(ids).map(|(command, id)| command_row(command, id)))
        .collect();
    Box::leak(rows.into_boxed_slice())
}

/// Whether what is picked from the list can be typed as well.
fn is_listable(name: &str) -> bool {
    (1..=MAX_NAME_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn command_row(command: &CommandDef, id: u8) -> CommandRow {
    let options: Vec<OptionRow> = command
        .options
        .iter()
        .filter(|option| is_listable(&option.name))
        .take(MAX_OPTIONS)
        .map(|option| OptionRow {
            limits: [0; 4],
            name: StaticStr::leak(option.name.clone()),
            description_key: NO_DESCRIPTION_KEY.into(),
            description: StaticStr::leak(plain_description(&option.description, &option.name)),
            is_required: option.required.into(),
            flags: [option.required.into(), 0, 0],
            kind: discords_option_type(option.option_type),
        })
        .collect();
    let options = Box::leak(options.into_boxed_slice());
    CommandRow {
        available: [0; 2],
        name: StaticStr::leak(command.name.clone()),
        description_key: NO_DESCRIPTION_KEY.into(),
        description: StaticStr::leak(plain_description(&command.description, &command.name)),
        options: options.as_ptr(),
        options_len: options.len(),
        is_for_any_box: 0,
        id,
    }
}

fn discords_option_type(option_type: CommandOptionType) -> u32 {
    match option_type {
        CommandOptionType::String => 3,
        CommandOptionType::Integer => 4,
        CommandOptionType::Boolean => 5,
        CommandOptionType::User => 6,
        CommandOptionType::Channel => 7,
        CommandOptionType::Role => 8,
        CommandOptionType::Number => 10,
    }
}

/// Discord reads descriptions as message templates with Markdown.
fn plain_description(description: &str, name: &str) -> String {
    let plain: String = description
        .chars()
        .filter_map(|c| match c {
            '{' | '[' => Some('('),
            '}' | ']' => Some(')'),
            '*' | '~' | '`' | '\\' | '<' | '>' => None,
            '_' => Some(' '),
            c if c.is_whitespace() => Some(' '),
            c if c.is_control() => None,
            c => Some(c),
        })
        .take(MAX_DESCRIPTION_CHARS)
        .collect();
    match plain.trim() {
        "" => name.to_owned(),
        plain => plain.to_owned(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use sunrise_abi::CommandOption;

    static APP: [u64; 1] = [0];
    pub(crate) static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// What the pretended Discord does.
    #[derive(Default)]
    struct Discord {
        message_box: String,
        channel_id: u64,
        is_chat_closed: bool,
        sent: Vec<String>,
        used_own_command: usize,
        dropped: usize,
        picked: usize,
    }

    #[repr(C)]
    struct Chat {
        message_box: [u32; 2],
        row: usize,
        picks: u8,
        is_list_open: bool,
    }

    #[repr(C)]
    struct MessageBox {
        unused: u64,
        text: StaticStr,
    }

    thread_local! {
        static DISCORD: RefCell<Discord> = RefCell::new(Discord::default());
        static CHAT: *mut Chat = Box::leak(Box::new(Chat {
            message_box: [8, 5],
            row: 0,
            picks: 0,
            is_list_open: false,
        }));
        static PLANNED: RefCell<String> = const { RefCell::new(String::new()) };
        static LISTED: RefCell<Vec<(String, u8, usize)>> = const { RefCell::new(Vec::new()) };
    }

    unsafe extern "C" fn discord_submit(
        chat: *mut c_void,
        _flag: u8,
        window: *mut c_void,
        cx: *mut ViewContext,
    ) {
        assert_eq!(chat, chat_ptr());
        if with_chat(|chat| chat.is_list_open && chat.picks != 0) {
            unsafe { sunrise_chat_enter_detour(chat, window, cx) };
            return;
        }
        let (text, channel_id) =
            DISCORD.with_borrow(|discord| (discord.message_box.clone(), discord.channel_id));
        let mut plan = Plan {
            tag: 0,
            data: [0; 8],
        };
        unsafe {
            sunrise_chat_plan_detour(
                &mut plan,
                std::ptr::null_mut(),
                channel_id,
                text.as_ptr(),
                text.len(),
            )
        };
        DISCORD.with_borrow_mut(|discord| match plan.tag {
            -1 => {
                discord.sent.push(PLANNED.take());
                discord.message_box.clear();
            }
            PLAN_CLEAR => discord.message_box.clear(),
            PLAN_BOT_COMMAND | PLAN_DISCORD_COMMAND => {
                discord.used_own_command += 1;
                discord.message_box.clear();
            }
            _ => {}
        });
    }

    unsafe extern "C" fn discord_enter(
        chat: *mut c_void,
        window: *mut c_void,
        cx: *mut ViewContext,
    ) -> u8 {
        let picks = with_chat(|chat| chat.picks != 0);
        with_chat(|chat| chat.is_list_open = false);
        if picks {
            DISCORD.with_borrow_mut(|discord| {
                discord.picked += 1;
                discord.message_box = "/picked ".to_owned();
            });
        } else {
            unsafe { sunrise_chat_submit_detour(chat, 1, window, cx) };
        }
        1
    }

    unsafe extern "C" fn discord_plan(
        plan: *mut Plan,
        _state: *mut c_void,
        _channel_id: u64,
        text: *const u8,
        text_len: usize,
    ) -> *mut Plan {
        let text = std::str::from_utf8(unsafe { std::slice::from_raw_parts(text, text_len) });
        let text = text.unwrap();
        PLANNED.set(text.to_owned());
        let tag = match text {
            "" => PLAN_NOTHING,
            _ if text.starts_with("/shrug") => PLAN_DISCORD_COMMAND,
            _ if text.starts_with("/bot") => PLAN_BOT_COMMAND,
            _ if text.len() > 2000 => PLAN_TOO_LONG,
            _ => -1,
        };
        unsafe { (*plan).tag = tag };
        plan
    }

    unsafe extern "C" fn discord_plan_drop(_plan: *mut Plan) {
        DISCORD.with_borrow_mut(|discord| discord.dropped += 1);
    }

    unsafe extern "C" fn discord_entity(
        _entities: *mut c_void,
        index: u32,
        generation: u32,
    ) -> *mut c_void {
        DISCORD.with_borrow(|discord| match (index, generation) {
            (7, 3) if discord.is_chat_closed => std::ptr::null_mut(),
            (7, 3) => chat_ptr(),
            (8, 5) => {
                let message_box = MessageBox {
                    unused: 0,
                    text: StaticStr::leak(discord.message_box.clone()),
                };
                Box::leak(Box::new(message_box)) as *mut MessageBox as *mut c_void
            }
            _ => panic!("unknown entity"),
        })
    }

    fn chat_ptr() -> *mut c_void {
        CHAT.with(|chat| *chat as *mut c_void)
    }

    fn with_chat<T>(f: impl FnOnce(&mut Chat) -> T) -> T {
        CHAT.with(|chat| f(unsafe { &mut **chat }))
    }

    fn open_list(row: usize) {
        with_chat(|chat| (chat.row, chat.picks, chat.is_list_open) = (row, 1, true));
    }

    unsafe extern "C" fn never_updates(_app: *mut c_void) {}
    unsafe extern "C" fn never_borrows(_guard: *const crate::redraw::AppRefMut) {}

    #[derive(Default)]
    struct Plugins {
        ran: Mutex<Vec<TypedCommand>>,
        commands: Mutex<Vec<CommandDef>>,
        wants_messages: AtomicBool,
    }

    impl CommandHost for Plugins {
        fn is_command(&self, text: &str) -> bool {
            self.commands
                .lock()
                .iter()
                .any(|command| text.split(' ').next() == Some(&format!("/{}", command.name)))
        }

        fn run(&self, command: TypedCommand) {
            self.ran.lock().push(command);
        }

        fn commands(&self) -> Vec<CommandDef> {
            self.commands.lock().clone()
        }

        fn wants_messages(&self) -> bool {
            self.wants_messages.load(Ordering::Relaxed)
        }

        fn check_message(&self, message: TypedCommand) {
            self.ran.lock().push(message);
        }
    }

    fn command(name: &str, description: &str) -> CommandDef {
        CommandDef {
            plugin_id: "test".to_owned(),
            name: name.to_owned(),
            description: description.to_owned(),
            options: vec![CommandOption {
                name: "time".to_owned(),
                description: "When".to_owned(),
                option_type: CommandOptionType::Integer,
                required: true,
            }],
        }
    }

    fn bindings() -> Bindings {
        Bindings {
            app: AppUpdateBindings {
                pending_updates_off: 0,
                finish_update: never_updates,
                drop_borrow: never_borrows,
            },
            entity: discord_entity,
            entities_off: 0x28,
            plan_drop: discord_plan_drop,
            command_from_row: None,
            box_off: std::mem::offset_of!(Chat, message_box),
            text_off: std::mem::offset_of!(MessageBox, text),
            picks_off: std::mem::offset_of!(Chat, picks),
            row_off: std::mem::offset_of!(Chat, row),
        }
    }

    fn app() -> *mut c_void {
        APP.as_ptr() as *mut c_void
    }

    pub(crate) fn install_orig_ptrs() {
        install_chat_submit_orig_ptr(discord_submit as *mut c_void);
        install_chat_plan_orig_ptr(discord_plan as *mut c_void);
        install_chat_enter_orig_ptr(discord_enter as *mut c_void);
        install_command_list_orig_ptr(discord_list as *mut c_void);
        *BINDINGS.lock() = Some(bindings());
        RUNNING.lock().clear();
    }

    pub(crate) fn view_context() -> ViewContext {
        ViewContext {
            app: app() as usize,
            entity_index: 7,
            entity_generation: 3,
            entity_counts: 0,
            entity_type: [0; 2],
        }
    }

    fn start_discord(names: &[&str]) -> Arc<Plugins> {
        install_orig_ptrs();
        with_chat(|chat| chat.is_list_open = false);
        DISCORD.set(Discord {
            channel_id: 200,
            ..Discord::default()
        });
        let plugins = Arc::new(Plugins::default());
        *plugins.commands.lock() = names.iter().map(|name| command(name, "Test")).collect();
        register_command_host(plugins.clone());
        plugins
    }

    fn type_in_box(text: &str) {
        DISCORD.with_borrow_mut(|discord| discord.message_box = text.to_owned());
    }

    fn press_enter() {
        let mut cx = view_context();
        unsafe {
            sunrise_chat_submit_detour(
                chat_ptr(),
                1,
                0x8000 as *mut c_void,
                &mut cx,
            )
        };
    }

    /// Without the window that `finish_command` needs.
    fn finish(command: &TypedCommand, content: Option<&str>) -> bool {
        let finish = Finish {
            command: command.clone(),
            content: content.map(str::to_owned),
            on_unsent: None,
        };
        let chat = command.chat.unwrap();
        assert_eq!((chat.window, chat.flag), (0x8000, 1));
        let is_done = unsafe {
            finish.submit_in(
                bindings(),
                discord_submit,
                chat,
                chat.window as *mut c_void,
                app(),
            )
        };
        forget_running(command);
        is_done
    }

    fn sent() -> Vec<String> {
        DISCORD.with_borrow(|discord| discord.sent.clone())
    }

    fn message_box() -> String {
        DISCORD.with_borrow(|discord| discord.message_box.clone())
    }

    #[test]
    fn a_command_runs_instead_of_being_sent() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp"]);
        type_in_box("/timestamp now");
        press_enter();
        // Enter again does not run it twice.
        press_enter();
        assert_eq!(sent(), Vec::<String>::new());
        assert_eq!(message_box(), "/timestamp now");
        let ran = plugins.ran.lock().clone();
        assert_eq!(ran.len(), 1);
        assert_eq!((ran[0].text.as_str(), ran[0].channel_id), ("/timestamp now", 200));
        assert_eq!(DISCORD.with_borrow(|discord| discord.dropped), 2);

        assert!(finish(&ran[0], Some("<t:1700000000:R>")));
        assert_eq!(sent(), ["<t:1700000000:R>"]);
        assert_eq!(message_box(), "");
        assert_eq!(plugins.ran.lock().len(), 1);
    }

    #[test]
    fn a_command_with_nothing_to_send_only_empties_the_box() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["ml-stats"]);
        type_in_box("/ml-stats");
        press_enter();
        let ran = plugins.ran.lock().clone();
        assert!(finish(&ran[0], None));
        assert_eq!(sent(), Vec::<String>::new());
        assert_eq!(message_box(), "");

        // It can run again now.
        type_in_box("/ml-stats");
        press_enter();
        assert_eq!(plugins.ran.lock().len(), 2);
    }

    #[test]
    fn everything_else_goes_out_unchanged() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp", "shrug", "bot"]);
        for text in ["hello", " /unknown thing", "/usr/bin", "say /timestamp now"] {
            type_in_box(text);
            press_enter();
            assert_eq!(sent().last().unwrap(), text);
        }
        for text in ["/shrug oh well", "/bot do something"] {
            type_in_box(text);
            press_enter();
        }
        assert_eq!(sent().len(), 4);
        assert_eq!(DISCORD.with_borrow(|discord| discord.used_own_command), 2);
        assert_eq!(DISCORD.with_borrow(|discord| discord.dropped), 0);
        assert!(plugins.ran.lock().is_empty());
    }

    #[test]
    fn nothing_is_sent_if_the_message_box_changed_meanwhile() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp"]);
        type_in_box("/timestamp now");
        press_enter();
        let ran = plugins.ran.lock().clone();

        type_in_box("/timestamp now and more");
        assert!(!finish(&ran[0], Some("<t:1:R>")));
        assert!(!finish(&ran[0], None));
        assert_eq!(message_box(), "/timestamp now and more");

        type_in_box("/timestamp now");
        DISCORD.with_borrow_mut(|discord| discord.channel_id = 201);
        assert!(!finish(&ran[0], Some("<t:1:R>")));

        DISCORD.with_borrow_mut(|discord| discord.channel_id = 200);
        DISCORD.with_borrow_mut(|discord| discord.is_chat_closed = true);
        assert!(!finish(&ran[0], Some("<t:1:R>")));
        assert_eq!(sent(), Vec::<String>::new());
        assert_eq!(message_box(), "/timestamp now");
    }

    #[test]
    fn what_a_command_sends_is_a_message_and_never_another_command() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp"]);
        type_in_box("/timestamp now");
        press_enter();
        let ran = plugins.ran.lock().clone();
        assert!(!finish(&ran[0], Some("/bot do something")));
        assert_eq!(DISCORD.with_borrow(|discord| discord.used_own_command), 0);
        // Discord says itself that this is too long.
        assert!(finish(&ran[0], Some(&"a".repeat(3000))));
        assert_eq!(sent(), Vec::<String>::new());
        assert_eq!(message_box(), "/timestamp now");
        // Text that looks like a plugin's command is text here.
        assert!(finish(&ran[0], Some("/timestamp later")));
        assert_eq!(sent(), ["/timestamp later"]);
        assert_eq!(plugins.ran.lock().len(), 1);
    }

    #[test]
    fn enter_picks_a_command_but_does_not_pick_it_again() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp"]);
        let picked = || DISCORD.with_borrow(|discord| discord.picked);
        let others = ["/time", "/timestamp", "/bot do something", "@someone "];
        let moved_to_another_row = [("/timestamp 18:30", 1)];
        for (text, row) in others.map(|text| (text, 0)).into_iter().chain(moved_to_another_row) {
            type_in_box(text);
            open_list(row);
            press_enter();
            assert_eq!(message_box(), "/picked ", "{text}");
        }
        assert_eq!(picked(), 5);
        assert!(plugins.ran.lock().is_empty());

        type_in_box("/timestamp 18:30");
        open_list(0);
        press_enter();
        let ran = plugins.ran.lock().clone();
        assert_eq!(ran[0].text, "/timestamp 18:30");
        // The list may be open again when the command is done.
        open_list(0);
        assert!(finish(&ran[0], Some("<t:1:t>")));
        assert_eq!(sent(), ["<t:1:t>"]);
        assert_eq!(picked(), 5);
    }

    #[test]
    fn nothing_leaves_the_message_box_while_messages_are_held() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp"]);
        hold_messages(true);
        for text in ["hello", "/shrug", "/bot do something"] {
            type_in_box(text);
            press_enter();
            assert_eq!(message_box(), text);
        }
        type_in_box("/timestamp now");
        press_enter();
        let ran = plugins.ran.lock().clone();
        assert!(finish(&ran[0], Some("<t:1:R>")));
        assert!(is_holding_messages());
        assert_eq!(held_messages(), ["hello", "/shrug", "/bot do something", "<t:1:R>"]);
        hold_messages(false);
        assert_eq!(sent(), Vec::<String>::new());
        assert_eq!(DISCORD.with_borrow(|discord| discord.used_own_command), 0);
    }

    fn start_with_messages() -> Arc<Plugins> {
        let plugins = start_discord(&["timestamp"]);
        plugins.wants_messages.store(true, Ordering::Relaxed);
        plugins
    }

    #[test]
    fn a_message_waits_for_the_plugins_and_is_sent_once() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_with_messages();
        type_in_box("grüner Hund");
        press_enter();
        press_enter();
        assert_eq!(sent(), Vec::<String>::new());
        assert_eq!(message_box(), "grüner Hund");
        let ran = plugins.ran.lock().clone();
        assert_eq!(ran.len(), 1);
        assert_eq!((ran[0].text.as_str(), ran[0].edited), ("grüner Hund", None));

        assert!(finish(&ran[0], Some("green dog")));
        assert_eq!(sent(), ["green dog"]);
        assert_eq!(message_box(), "");
        assert_eq!(plugins.ran.lock().len(), 1, "what plugins sent went to them again");
        // The same text again, before anyone pressed Enter.
        type_in_box("grüner Hund");
        assert!(!is_running(&ran[0]));
    }

    #[test]
    fn plugins_do_not_see_what_is_not_a_message() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_with_messages();
        let too_long = "a".repeat(3000);
        for text in ["", "/shrug oh well", "/bot do something", &too_long] {
            type_in_box(text);
            press_enter();
        }
        assert!(plugins.ran.lock().is_empty());
        assert_eq!(DISCORD.with_borrow(|discord| discord.used_own_command), 2);
        assert_eq!(message_box(), too_long);

        type_in_box("/timestamp now");
        press_enter();
        assert_eq!(plugins.ran.lock().len(), 1, "a command is not a message as well");
    }

    #[test]
    fn an_answer_that_took_too_long_no_longer_counts() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_with_messages();
        type_in_box("hi");
        press_enter();
        let Some(long_ago) = Instant::now().checked_sub(LONGEST_RUN) else {
            return;
        };
        RUNNING.lock()[0].1 = long_ago;
        // Something else does not end it, the same text does.
        type_in_box("other");
        press_enter();
        let ran = plugins.ran.lock().clone();
        assert!(is_running(&ran[0]) && is_running(&ran[1]));
        type_in_box("hi");
        press_enter();
        let ran = plugins.ran.lock().clone();
        assert_eq!(ran.len(), 3);
        assert!(!is_running(&ran[0]) && is_running(&ran[2]));

        let late = Finish {
            command: ran[0].clone(),
            content: Some("late".to_owned()),
            on_unsent: Some(Box::new(|| panic!("the new one is still running"))),
        };
        late.run_or_retry(0);
        assert_eq!(sent(), Vec::<String>::new());
    }

    #[test]
    fn typed_text_does_not_end_up_in_logs() {
        let message = TypedCommand::new("something private", 200);
        assert!(!format!("{message:?}").contains("private"));
    }

    #[test]
    fn a_failed_command_keeps_its_text_and_can_be_repeated() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp"]);
        type_in_box("/timestamp");
        press_enter();
        let ran = plugins.ran.lock().clone();
        finish_command(&ran[0], AfterCommand::Keep, || unreachable!());
        assert_eq!(message_box(), "/timestamp");
        press_enter();
        assert_eq!(plugins.ran.lock().len(), 2);
    }

    #[test]
    fn someone_is_told_when_a_message_could_not_be_sent() {
        let _lock = ONE_AT_A_TIME.lock();
        let was_told = Arc::new(Mutex::new(false));
        let tell = |was_told: &Arc<Mutex<bool>>| {
            let was_told = was_told.clone();
            move || *was_told.lock() = true
        };
        let typed = TypedCommand::new("/timestamp", 200);
        finish_command(&typed, AfterCommand::Clear, tell(&was_told));
        assert!(!*was_told.lock());
        finish_command(&typed, AfterCommand::Send("hi".to_owned()), tell(&was_told));
        assert!(*was_told.lock());
    }

    unsafe extern "C" fn discord_list(list: *mut c_void, rows: *mut CommandRows) -> *mut c_void {
        let CommandRows { next, end } = unsafe { *rows };
        let len = (end as usize - next as usize) / std::mem::size_of::<CommandRow>();
        let rows = unsafe { std::slice::from_raw_parts(next, len) };
        LISTED.set(
            rows.iter()
                .map(|row| {
                    let name = unsafe { row.name.as_str() }.unwrap().to_owned();
                    (name, row.id, row.options_len)
                })
                .collect(),
        );
        list
    }

    fn list(rows: &[CommandRow]) -> (CommandRows, Vec<(String, u8, usize)>) {
        let range = rows.as_ptr_range();
        let mut rows = CommandRows {
            next: range.start,
            end: range.end,
        };
        unsafe { sunrise_command_list_detour(std::ptr::null_mut(), &mut rows) };
        (rows, LISTED.take())
    }

    #[test]
    fn plugin_commands_are_listed_after_discords_own() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp", "shrug", "not listable", "ml-stats"]);
        let discords = [
            command_row(&command("shrug", "Discord's"), 1),
            command_row(&command("me", "Discord's"), 254),
        ];
        let own = |name: &str, id| (name.to_owned(), id, 1);
        let (first, listed) = list(&discords);
        assert_eq!(
            listed,
            [
                own("shrug", 1),
                own("me", 254),
                own("timestamp", 255),
                own("ml-stats", 253),
            ]
        );
        assert_eq!(list(&discords).0, first, "the same commands use the same table");
        let timestamp = unsafe { &*first.next.add(2) };
        assert_eq!(unsafe { (*timestamp.options).kind }, 4, "an integer");

        let assert_only_discords = || {
            let (rows, listed) = list(&discords);
            assert_eq!(rows.next, discords.as_ptr());
            assert_eq!(listed, [own("shrug", 1), own("me", 254)]);
        };
        *BINDINGS.lock() = None;
        assert_only_discords();
        *BINDINGS.lock() = Some(bindings());
        plugins.commands.lock().clear();
        assert_only_discords();
    }

    unsafe extern "C" fn discord_typed(
        found: *mut FoundCommand,
        _state: *mut c_void,
        _channel_id: u64,
        text: *const u8,
        text_len: usize,
        _now: u64,
        _is_fixed_time: u8,
        _language: *mut c_void,
        _language_vtable: *const c_void,
    ) -> *mut FoundCommand {
        let text = std::str::from_utf8(unsafe { std::slice::from_raw_parts(text, text_len) });
        let is_own = text.unwrap().starts_with("shrug");
        unsafe { (*found).command[0] = if is_own { 1 } else { NO_COMMAND } };
        found
    }

    unsafe extern "C" fn discord_by_id(
        command: *mut Command,
        _state: *mut c_void,
        _channel_id: u64,
        id: *const u8,
        id_len: usize,
        _language: *mut c_void,
        _language_vtable: *const c_void,
    ) -> *mut Command {
        let id = unsafe { std::slice::from_raw_parts(id, id_len) };
        unsafe { (*command)[0] = if id == b"-1" { 1 } else { NO_COMMAND } };
        command
    }

    unsafe extern "C" fn discord_from_row(
        command: *mut Command,
        _state: *mut c_void,
        row: *const CommandRow,
        _language: *mut c_void,
        _language_vtable: *const c_void,
    ) -> *mut c_void {
        unsafe { (*command)[0] = (*row).id.into() };
        command as *mut c_void
    }

    fn look_up(text: &str) -> Option<(u64, String)> {
        let mut found = std::mem::MaybeUninit::<FoundCommand>::zeroed();
        let nobody = std::ptr::null_mut();
        unsafe {
            let (text, len) = (text.as_ptr(), text.len());
            sunrise_typed_command_detour(
                found.as_mut_ptr(),
                nobody,
                200,
                text,
                len,
                0,
                0,
                nobody,
                nobody,
            );
            let found = found.assume_init();
            let options = found.options.as_str().unwrap_or_default().to_owned();
            (found.command[0] != NO_COMMAND).then_some((found.command[0], options))
        }
    }

    fn look_up_id(id: &str) -> Option<u64> {
        let mut command = [0; 20];
        let nobody = std::ptr::null_mut();
        let (id, len) = (id.as_ptr(), id.len());
        unsafe { sunrise_command_by_id_detour(&mut command, nobody, 200, id, len, nobody, nobody) };
        Some(command[0]).filter(|id| *id != NO_COMMAND)
    }

    #[test]
    fn discord_finds_plugin_commands_where_it_has_none_of_its_own() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp", "shrug", "nick", "ml-stats"]);
        install_typed_command_orig_ptr(discord_typed as *mut c_void);
        install_command_by_id_orig_ptr(discord_by_id as *mut c_void);
        assert!(!are_option_fields_installed());
        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(discord_from_row),
            ..bindings()
        });
        assert!(are_option_fields_installed());
        type_in_box("/timestamp ti");
        open_list(0);
        press_enter();
        assert_eq!(message_box(), "/picked ", "Discord knows the options and lets people pick them");

        let discords = [
            command_row(&command("shrug", "Discord's"), 1),
            command_row(&command("nick", "Discord's, but not everywhere"), 7),
        ];
        TABLES.lock().clear();
        assert_eq!(look_up("timestamp"), None, "Discord has not listed anything yet");
        list(&discords);

        let found = |id, options: &str| Some((id, options.to_owned()));
        assert_eq!(look_up("timestamp"), found(255, ""));
        assert_eq!(look_up(" Timestamp time:now  style:"), found(255, " time:now  style:"));
        assert_eq!(look_up("ml-stats\n"), found(254, "\n"));
        assert_eq!(look_up("shrug oh well"), found(1, ""));
        for text in ["", " ", "time", "timestamps", "timestamp:now", "nick", "say timestamp"] {
            assert_eq!(look_up(text), None, "{text}");
        }
        for id in ["-255", "-254", "-1"] {
            assert_eq!(look_up_id(id), id[1..].parse().ok());
        }
        for id in ["", "-", "-7", "-253", "255", "-511", "1234567890"] {
            assert_eq!(look_up_id(id), None, "{id}");
        }

        IS_PLANNING.set(true);
        assert_eq!(look_up("timestamp"), None);
        IS_PLANNING.set(false);
        plugins.commands.lock().remove(0);
        assert_eq!(look_up("timestamp"), None);
        assert_eq!(look_up_id("-255"), None);
        ORIG_TYPED_COMMAND.store(std::ptr::null_mut(), Ordering::Release);
    }

    #[test]
    fn descriptions_are_plain_text() {
        assert_eq!(
            plain_description(" A {b} `c`\n*d* e_f\n", "name"),
            "A (b) c d e f"
        );
        assert_eq!(plain_description("**", "name"), "name");
        assert_eq!(plain_description(&"é".repeat(300), "name").chars().count(), 100);
    }

    #[test]
    fn commands_are_sent_as_text_if_something_was_not_found() {
        let locators = LocatorTable::default();
        assert!(!install_slash_commands_from_locators(0x1_4000_0000, &locators, |va| va));
    }
}
