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
//! If one is missing or wrong when a command is sent, Discord shows which, and nothing runs.
//! Discord also reports to its servers which command was selected, except for the plugins' ones.

use parking_lot::Mutex;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use sunrise_abi::{
    CommandChoiceValue, CommandDef, CommandOption, CommandOptionType, LocatorTable,
    OFF_APP_ENTITIES, OFF_CHAT_BOX, OFF_CHAT_BOX_TEXT, OFF_CHAT_ENTER_PICKS, OFF_CHAT_LIST_ROW,
    RVA_APP_ENTITY, RVA_CHAT_OPTIONS, RVA_CHAT_OPTIONS_DROP, RVA_CHAT_PLAN_DROP,
    RVA_CHAT_SHOW_WRONG_OPTION, RVA_COMMAND_FROM_ROW,
};
use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::ffi_guard::{
    bounded_raw_slice, bounded_typed_slice, bounded_typed_slice_mut, checked_aligned_user_ptr,
    checked_user_add, checked_write_at, is_valid_user_ptr,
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
const PLAN_REACTION: i64 = 10;
const PLAN_CORRECTION: i64 = 11;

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
type FnChatOptions = unsafe extern "C" fn(
    options: *mut ChatOptions,
    state: *mut c_void,
    channel_id: u64,
    text: *const u8,
    text_len: usize,
) -> *mut c_void;
type FnShowWrongOption = unsafe extern "C" fn(
    chat: *mut c_void,
    channel_id: u64,
    options: *const ChatOptions,
    cx: *mut ViewContext,
) -> u8;
type FnChatOptionsDrop = unsafe extern "C" fn(options: *mut ChatOptions) -> *mut c_void;
pub(crate) type FnAppEntity =
    unsafe extern "C" fn(entities: *mut c_void, index: u32, generation: u32) -> *mut c_void;

static ORIG_CHAT_SUBMIT: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CHAT_PLAN: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CHAT_ENTER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COMMAND_LIST: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_TYPED_COMMAND: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COMMAND_BY_ID: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_COMMAND_SELECTED: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

fn is_message(tag: i64) -> bool {
    let is_command = matches!(tag, PLAN_BOT_COMMAND | PLAN_DISCORD_COMMAND);
    let is_shortcut = matches!(tag, PLAN_REACTION | PLAN_CORRECTION);
    !(PLAN_NOTHING..=PLAN_BLOCKED).contains(&tag) && !is_command && !is_shortcut
}

#[derive(Clone, Copy)]
struct Bindings {
    app: AppUpdateBindings,
    entity: FnAppEntity,
    entities_off: usize,
    plan_drop: FnPlanDrop,
    command_from_row: Option<FnCommandFromRow>,
    wrong_option: Option<WrongOptionBindings>,
    /// In a chat: which entity its message box is.
    box_off: usize,
    /// In a message box: its text.
    text_off: usize,
    /// In a chat: whether Enter picks something from the list above the message box.
    picks_off: usize,
    /// In a chat: which row of that list is highlighted.
    row_off: usize,
}

#[derive(Clone, Copy)]
struct WrongOptionBindings {
    read: FnChatOptions,
    show: FnShowWrongOption,
    drop: FnChatOptionsDrop,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);

/// The chat that a command was typed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Chat {
    window: usize,
    flag: u8,
    cx: ViewContext,
}

#[derive(Clone, PartialEq, Eq)]
pub struct TypedCommand {
    pub text: String,
    pub channel_id: u64,
    pub edited: Option<u64>,
    pub is_correction: bool,
    chat: Option<Chat>,
    run: u64,
}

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
            is_correction: false,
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
    /// Whether nothing is missing or wrong. Called on the UI thread, like `is_command`.
    fn is_complete(&self, text: &str) -> bool;
    /// Called on the UI thread. `finish_command` has to follow, from any thread.
    fn run(&self, command: TypedCommand);
    fn commands(&self) -> Vec<CommandDef>;
    fn wants_messages(&self) -> bool {
        false
    }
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
    Typed {
        chat: Chat,
        view: *mut c_void,
        cx: *mut ViewContext,
    },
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

/// RAII `Drop` guard that replaces thread-local `SUBMITTING` and restores the previous
/// state on drop, including during panic unwinding.
struct SubmittingGuard {
    outer: Option<Option<Submitting>>,
}

impl SubmittingGuard {
    fn new(state: Submitting) -> Self {
        let outer = SUBMITTING.replace(Some(state));
        Self { outer: Some(outer) }
    }

    fn finish(mut self) -> Option<Submitting> {
        let outer = self.outer.take().flatten();
        SUBMITTING.replace(outer)
    }
}

impl Drop for SubmittingGuard {
    fn drop(&mut self) {
        if let Some(outer) = self.outer.take() {
            let _ = SUBMITTING.try_with(|cell| {
                if let Ok(mut slot) = cell.try_borrow_mut() {
                    *slot = outer;
                }
            });
        }
    }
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

pub fn command_selected_hook_target() -> *const c_void {
    sunrise_command_selected_detour as *const c_void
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

pub fn install_command_selected_orig_ptr(orig: *mut c_void) {
    ORIG_COMMAND_SELECTED.store(orig, Ordering::Release);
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
    wrap: impl Fn(usize) -> Option<usize>,
) -> bool {
    let function = |key: &str| {
        locators
            .rva(key)
            .filter(|rva| *rva > 0)
            .and_then(|rva| wrap(module_base.saturating_add(rva as usize)))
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
            wrong_option: function(RVA_CHAT_OPTIONS)
                .zip(function(RVA_CHAT_SHOW_WRONG_OPTION))
                .zip(function(RVA_CHAT_OPTIONS_DROP))
                .map(|((read, show), drop)| WrongOptionBindings {
                    read: std::mem::transmute::<usize, FnChatOptions>(read),
                    show: std::mem::transmute::<usize, FnShowWrongOption>(show),
                    drop: std::mem::transmute::<usize, FnChatOptionsDrop>(drop),
                }),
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
    sunrise_abi::ffi_guard!(
        "sunrise_chat_submit_detour",
        {
        let orig = ORIG_CHAT_SUBMIT.load(Ordering::Acquire);
        if orig.is_null() {
            return;
        }
        let orig: FnChatSubmit = unsafe { std::mem::transmute(orig) };
        let Some(cx_ptr) = checked_aligned_user_ptr::<ViewContext>(cx as usize) else {
            unsafe { orig(chat, flag, window, cx) };
            return;
        };
        let typed_in = Chat {
            window: window as usize,
            flag,
            cx: unsafe { cx_ptr.read() },
        };
        let _guard = SubmittingGuard::new(Submitting::Typed {
            chat: typed_in,
            view: chat,
            cx,
        });
        unsafe { orig(chat, flag, window, cx) };
    },
        fallback => (),
    )
}

/// Enter picks a row while the list of commands is open. Discord opens it again for every colon
/// if it does not know a command's options, and picking would drop what stands behind the name.
/// If someone moved to another row, they want that one, which can be a bot's with the same name.
pub unsafe extern "C" fn sunrise_chat_enter_detour(
    chat: *mut c_void,
    window: *mut c_void,
    cx: *mut ViewContext,
) -> u8 {
    sunrise_abi::ffi_guard!(
        "sunrise_chat_enter_detour",
        {
            let orig = ORIG_CHAT_ENTER.load(Ordering::Acquire);
            if orig.is_null() {
                return 0;
            }
            let orig: FnChatEnter = unsafe { std::mem::transmute(orig) };
            let bindings = *BINDINGS.lock();
            if let Some(bindings) = bindings.filter(|_| !are_option_fields_installed())
                && let Some(row_ptr) = checked_user_add(chat as usize, bindings.row_off)
                    .and_then(checked_aligned_user_ptr::<usize>)
                && let Some(cx_ptr) = checked_aligned_user_ptr::<ViewContext>(cx as usize)
            {
                unsafe {
                    let row = *row_ptr;
                    let text = text_in_box(bindings, chat, (*cx_ptr).app);
                    if row == 0 && text.is_some_and(is_command_with_more) {
                        let _ = checked_write_at::<u8>(chat as usize, bindings.picks_off, 0);
                    }
                }
            }
            unsafe { orig(chat, window, cx) }
        },
        fallback => {
            let orig = ORIG_CHAT_ENTER.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnChatEnter = unsafe { std::mem::transmute(orig) };
                unsafe { orig(chat, window, cx) }
            } else {
                0
            }
        },
    )
}

unsafe fn entity(bindings: Bindings, app: usize, index: u32, generation: u32) -> *mut c_void {
    let Some(entities) =
        checked_user_add(app, bindings.entities_off).and_then(checked_aligned_user_ptr::<usize>)
    else {
        return std::ptr::null_mut();
    };
    unsafe { (bindings.entity)(entities as *mut c_void, index, generation) }
}

unsafe fn text_in_box<'a>(bindings: Bindings, chat: *mut c_void, app: usize) -> Option<&'a str> {
    let box_ptr = checked_user_add(chat as usize, bindings.box_off)
        .and_then(checked_aligned_user_ptr::<[u32; 2]>)?;
    let [index, generation] = unsafe { *box_ptr };
    let message_box = unsafe { entity(bindings, app, index, generation) };
    let text_ptr = checked_user_add(message_box as usize, bindings.text_off)
        .and_then(checked_aligned_user_ptr::<StaticStr>)?;
    let text = unsafe { *text_ptr };
    unsafe { text.as_str() }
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
    sunrise_abi::ffi_guard!(
        "sunrise_chat_plan_detour",
        {
        let orig = ORIG_CHAT_PLAN.load(Ordering::Acquire);
        if orig.is_null() || checked_aligned_user_ptr::<Plan>(plan as usize).is_none() {
            return plan;
        }
        let orig: FnChatPlan = unsafe { std::mem::transmute(orig) };
        let plan_for = |text: &str| unsafe {
            let _planning = sunrise_abi::ThreadLocalFlagGuard::set(&IS_PLANNING, true);
            orig(plan, state, channel_id, text.as_ptr(), text.len());
            (*plan).tag
        };
        let bindings = *BINDINGS.lock();
        let typed = unsafe {
            StaticStr {
                ptr: text,
                len: text_len,
            }
            .as_str()
        };
        let (Some(bindings), Some(typed), Some(submitting)) = (bindings, typed, SUBMITTING.take())
        else {
            {
                let _planning = sunrise_abi::ThreadLocalFlagGuard::set(&IS_PLANNING, true);
                unsafe { orig(plan, state, channel_id, text, text_len) };
            }
            if IS_HOLDING.load(Ordering::Acquire) {
                unsafe { (*plan).tag = PLAN_BLOCKED };
            }
            return plan;
        };
        SUBMIT_COUNT.fetch_add(1, Ordering::Relaxed);
        let answer = |tag: i64| unsafe { (*plan).tag = tag };

        match submitting {
            Submitting::Typed { chat, view, cx } => {
                let tag = plan_for(typed);
                LAST_PLAN.store(tag, Ordering::Relaxed);
                let command = TypedCommand {
                    chat: Some(chat),
                    is_correction: tag == PLAN_CORRECTION,
                    ..TypedCommand::new(typed, channel_id)
                };
                let has_text = !typed.trim().is_empty();
                let is_discords = matches!(tag, PLAN_BOT_COMMAND | PLAN_DISCORD_COMMAND);
                if let Some(host) = host().filter(|host| !is_discords && host.is_command(typed)) {
                    unsafe { drop_plan(bindings, plan) };
                    answer(PLAN_NOTHING);
                    let shows_wrong_option = !host.is_complete(typed)
                        && unsafe {
                            show_wrong_option(bindings, state, view, cx, channel_id, typed)
                        };
                    if !shows_wrong_option && start_running(&command) {
                        host.run(command);
                    }
                } else if has_text && (is_message(tag) || command.is_correction) && wants_messages()
                {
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
                        let is_taken =
                            is_message(tag) || matches!(tag, PLAN_TOO_LONG | PLAN_BLOCKED);
                        if !is_taken {
                            unsafe { drop_plan(bindings, plan) };
                        }
                        is_taken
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
    },
        fallback => {
            if checked_aligned_user_ptr::<Plan>(plan as usize).is_some() {
                unsafe { (*plan).tag = PLAN_BLOCKED };
            }
            plan
        },
    )
}

type ChatOptions = [u64; 21];
const NO_CHAT_OPTIONS: u32 = 2;

unsafe fn show_wrong_option(
    bindings: Bindings,
    state: *mut c_void,
    view: *mut c_void,
    cx: *mut ViewContext,
    channel_id: u64,
    text: &str,
) -> bool {
    let Some(wrong_option) = bindings.wrong_option.filter(|_| are_option_fields_installed()) else {
        return false;
    };
    let mut options: ChatOptions = [0; 21];
    unsafe {
        (wrong_option.read)(&mut options, state, channel_id, text.as_ptr(), text.len());
        if options[0] as u32 == NO_CHAT_OPTIONS {
            return false;
        }
        let is_shown = (wrong_option.show)(view, channel_id, &options, cx) != 0;
        (wrong_option.drop)(&mut options);
        is_shown
    }
}

static SUBMIT_COUNT: AtomicU64 = AtomicU64::new(0);
static LAST_PLAN: AtomicI64 = AtomicI64::new(PLAN_NOTHING);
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

pub fn last_plan() -> i64 {
    LAST_PLAN.load(Ordering::Relaxed)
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

pub(crate) fn hand_to_plugins(message: TypedCommand) {
    if let Some(host) = host().filter(|_| start_running(&message)) {
        host.check_message(message);
    }
}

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
        if !is_valid_user_ptr(view) {
            return false;
        }
        if let Some(message_id) = self.command.edited {
            let (text, content) = (&self.command.text, self.content.as_deref());
            return content.is_some_and(|content| unsafe {
                crate::chat_edits::save(view, window, &mut cx, message_id, text, content)
            });
        }
        // Otherwise an open list would take this for Enter.
        if !unsafe { checked_write_at::<u8>(view as usize, bindings.picks_off, 0) } {
            return false;
        }
        let guard = SubmittingGuard::new(Submitting::Finishing {
            command: self.command.clone(),
            content: self.content.clone(),
            is_done: false,
        });
        unsafe { submit(view, chat.flag, window, &mut cx) };
        matches!(
            guard.finish(),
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
        if self.ptr.is_null() {
            return None;
        }
        if self.len == 0 {
            return Some("");
        }
        let bytes = unsafe { bounded_raw_slice(self.ptr, self.len, MAX_TEXT_LEN) }?;
        std::str::from_utf8(bytes).ok()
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

impl DiscordsString {
    fn leak(text: &str) -> Self {
        Self {
            capacity: 0,
            text: StaticStr::leak(text.to_owned()),
        }
    }
}

impl From<&'static str> for DiscordsString {
    fn from(text: &'static str) -> Self {
        Self {
            capacity: 0,
            text: text.into(),
        }
    }
}

/// Discord's table with commands of plugins at the end.
struct CommandTable {
    discords: usize,
    discords_len: usize,
    commands: Vec<CommandDef>,
    rows: &'static [CommandRow],
    /// For every option of the plugins' commands.
    choices: Vec<&'static [&'static [Choice]]>,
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
    sunrise_abi::ffi_guard!(
        "sunrise_command_list_detour",
        {
            let orig = ORIG_COMMAND_LIST.load(Ordering::Acquire);
            if orig.is_null() {
                return list;
            }
            let orig: FnCommandList = unsafe { std::mem::transmute(orig) };
            unsafe {
                if checked_aligned_user_ptr::<CommandRows>(rows as usize).is_some()
                    && let Some(longer) = with_plugin_commands(*rows)
                {
                    *rows = longer;
                }
                orig(list, rows)
            }
        },
        fallback => {
            let orig = ORIG_COMMAND_LIST.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnCommandList = unsafe { std::mem::transmute(orig) };
                unsafe { orig(list, rows) }
            } else {
                list
            }
        },
    )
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
            let own =
                unsafe { bounded_typed_slice::<CommandRow>(rows.next, len, MAX_DISCORD_COMMANDS) }?;
            let (rows, choices) = build_rows(own, &commands);
            tables.push(CommandTable {
                discords,
                discords_len: len,
                commands,
                rows,
                choices,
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
/// Which part of a command points to its options.
const COMMAND_OPTIONS: usize = 19;

#[repr(C)]
pub struct FoundCommand {
    command: Command,
    section: DiscordsString,
    match_rank: u64,
    options: StaticStr,
}

/// With a capacity of 0, Discord never frees the text.
#[repr(C)]
#[derive(Clone, Copy)]
struct DiscordsString {
    capacity: usize,
    text: StaticStr,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CommandOptions {
    counts: [usize; 2],
    capacity: usize,
    first: *mut BuiltOption,
    len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct BuiltOption {
    limits: [u64; 4],
    name: DiscordsString,
    description: DiscordsString,
    choices: Choices,
    others: [u8; 0xBA],
    kind: u8,
    more: [u8; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Choices {
    capacity: usize,
    first: *const Choice,
    len: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Choice {
    name: DiscordsString,
    translations: [[u64; 3]; 2],
    value: [u64; 3],
}

unsafe impl Send for Choice {}
unsafe impl Sync for Choice {}

const NO_TRANSLATION: u64 = u64::MAX;
const INTEGER_VALUE: u64 = 1 << 63;
const NUMBER_VALUE: u64 = INTEGER_VALUE + 1;

const _: () = assert!(std::mem::offset_of!(BuiltOption, choices) == 0x50);
const _: () = assert!(std::mem::offset_of!(BuiltOption, kind) == 0x122);
const _: () = assert!(std::mem::size_of::<BuiltOption>() == 0x128);
const _: () = assert!(std::mem::size_of::<Choice>() == 0x60);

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
pub type FnCommandSelected = unsafe extern "C" fn(
    state: *mut c_void,
    command: *const Command,
    source: *const u8,
    source_len: usize,
    section: u8,
    list_len: u64,
    query_len: u64,
);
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
    sunrise_abi::ffi_guard!(
        "sunrise_typed_command_detour",
        {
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
            if checked_aligned_user_ptr::<FoundCommand>(found as usize).is_none()
                || (*found).command[0] != NO_COMMAND
                || IS_PLANNING.get()
            {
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
                row.name
                    .as_str()
                    .is_some_and(|other| other.eq_ignore_ascii_case(name))
            });
            if make_command(&mut (*found).command, state, row, language, language_vtable) {
                (*found).section = "".into();
                (*found).match_rank = 0;
                (*found).options = options.into();
            }
        }
        found
    },
        fallback => found,
    )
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
    sunrise_abi::ffi_guard!(
        "sunrise_command_by_id_detour",
        {
        let orig = ORIG_COMMAND_BY_ID.load(Ordering::Acquire);
        if orig.is_null() {
            return command;
        }
        let orig: FnCommandById = unsafe { std::mem::transmute(orig) };
        unsafe {
            orig(command, state, channel_id, id, id_len, language, language_vtable);
            if checked_aligned_user_ptr::<Command>(command as usize).is_none()
                || (*command)[0] != NO_COMMAND
            {
                return command;
            }
            let id = StaticStr {
                ptr: id,
                len: id_len,
            };
            let row = own_command_id(id).and_then(|id| find_plugin_row(|row| row.id == id));
            make_command(command, state, row, language, language_vtable);
        }
        command
    },
        fallback => command,
    )
}

pub unsafe extern "C" fn sunrise_command_selected_detour(
    state: *mut c_void,
    command: *const Command,
    source: *const u8,
    source_len: usize,
    section: u8,
    list_len: u64,
    query_len: u64,
) {
    sunrise_abi::ffi_guard!(
        "sunrise_command_selected_detour",
        {
            let orig = ORIG_COMMAND_SELECTED.load(Ordering::Acquire);
            if orig.is_null() {
                return;
            }
            let orig: FnCommandSelected = unsafe { std::mem::transmute(orig) };
            let Some(command_ptr) = checked_aligned_user_ptr::<Command>(command as usize) else {
                unsafe { orig(state, command, source, source_len, section, list_len, query_len) };
                return;
            };
            let [_, id, id_len, ..] = unsafe { *command_ptr };
            let id = StaticStr {
                ptr: id as *const u8,
                len: id_len as usize,
            };
            if !own_command_id(id).is_some_and(is_plugins_id) {
                unsafe { orig(state, command, source, source_len, section, list_len, query_len) };
            }
        },
        fallback => {
            let orig = ORIG_COMMAND_SELECTED.load(Ordering::Acquire);
            if !orig.is_null() {
                let orig: FnCommandSelected = unsafe { std::mem::transmute(orig) };
                unsafe { orig(state, command, source, source_len, section, list_len, query_len) };
            }
        },
    )
}

/// Commands that do not belong to a bot have negative numbers.
fn own_command_id(id: StaticStr) -> Option<u8> {
    unsafe { id.as_str() }?.strip_prefix('-')?.parse().ok()
}

fn is_plugins_id(id: u8) -> bool {
    TABLES
        .lock()
        .iter()
        .any(|table| table.rows[table.discords_len..].iter().any(|row| row.id == id))
}

fn command_from_row() -> Option<FnCommandFromRow> {
    BINDINGS.lock().and_then(|bindings| bindings.command_from_row)
}

struct PluginRow {
    row: &'static CommandRow,
    choices: &'static [&'static [Choice]],
    discords: &'static [CommandRow],
}

fn find_plugin_row(is_wanted: impl Fn(&CommandRow) -> bool) -> Option<PluginRow> {
    let host = host().filter(|_| is_slash_commands_hook_installed())?;
    let commands = host.commands();
    let tables = TABLES.lock();
    let table = tables.iter().find(|table| table.commands == commands)?;
    let (discords, rows) = table.rows.split_at(table.discords_len);
    let at = rows.iter().position(is_wanted)?;
    Some(PluginRow {
        row: &rows[at],
        choices: table.choices[at],
        discords,
    })
}

unsafe fn make_command(
    command: *mut Command,
    state: *mut c_void,
    row: Option<PluginRow>,
    language: *mut c_void,
    language_vtable: *const c_void,
) -> bool {
    if checked_aligned_user_ptr::<Command>(command as usize).is_none() {
        return false;
    }
    let (Some(plugin), Some(command_from_row)) = (row, command_from_row()) else {
        return false;
    };
    let from_row = |row: &CommandRow, command: *mut Command| unsafe {
        command_from_row(command, state, row, language, language_vtable);
    };
    from_row(plugin.row, command);
    let has_choices = plugin.choices.iter().any(|choices| !choices.is_empty());
    let can_set_choices = if has_choices {
        let cached = *KNOWS_CHOICES.lock();
        match cached {
            Some(known) => known,
            None => {
                let known = knows_choices(plugin.discords, from_row);
                *KNOWS_CHOICES.lock() = Some(known);
                known
            }
        }
    } else {
        false
    };
    if can_set_choices {
        unsafe {
            let Some(options_ptr) =
                checked_aligned_user_ptr::<CommandOptions>((*command)[COMMAND_OPTIONS] as usize)
            else {
                tracing::warn!("command options pointer is invalid, skipping plugin choices");
                return true;
            };
            let options = *options_ptr;
            let Some(built_options) =
                bounded_typed_slice_mut::<BuiltOption>(options.first, options.len, MAX_OPTIONS)
                    .filter(|built| built.len() >= plugin.choices.len())
            else {
                tracing::warn!(
                    options_len = options.len,
                    choices_len = plugin.choices.len(),
                    first_is_null = options.first.is_null(),
                    "command options buffer is invalid or shorter than plugin choices, skipping choices"
                );
                return true;
            };
            for (built_option, choices) in built_options.iter_mut().zip(plugin.choices.iter()) {
                built_option.choices = Choices {
                    capacity: 0,
                    first: choices.as_ptr(),
                    len: choices.len(),
                };
            }
        }
    }
    true
}

static KNOWS_CHOICES: Mutex<Option<bool>> = Mutex::new(None);

/// Looks for the choices of Discord's own commands where the plugins' ones will be put. A command
/// that was made for this stays in memory.
fn knows_choices(
    discords: &[CommandRow],
    from_row: impl Fn(&CommandRow, *mut Command),
) -> bool {
    let options_of = |row: &CommandRow| match row.options_len {
        0 => &[][..],
        len => unsafe { bounded_typed_slice::<OptionRow>(row.options, len, MAX_OPTIONS) }
            .unwrap_or(&[]),
    };
    let has_choices = |option: &OptionRow| option.flags[2] != 0;
    let Some(row) = discords.iter().find(|row| options_of(row).iter().any(has_choices)) else {
        return false;
    };
    let mut command = [0; 20];
    from_row(row, &mut command);
    let is_known = read_memory::<CommandOptions>(command[COMMAND_OPTIONS] as usize).is_some_and(|options| {
        options.len >= row.options_len
            && options_of(row).iter().enumerate().all(|(at, option)| {
                let address = options.first as usize + at * std::mem::size_of::<BuiltOption>();
                read_memory(address).is_some_and(|built| is_same_option(option, &built))
            })
    });
    if !is_known {
        tracing::warn!("options of commands look different, so they have no choices");
    }
    is_known
}

fn is_same_option(row: &OptionRow, built: &BuiltOption) -> bool {
    let is_choice = |at: usize| {
        let address = built.choices.first as usize + at * std::mem::size_of::<Choice>();
        read_memory::<Choice>(address).is_some_and(|choice| {
            choice.name.text.len > 0
                && has_text(choice.name)
                && choice.translations.iter().all(|text| text[0] == NO_TRANSLATION)
                && choice.value[0] == INTEGER_VALUE
        })
    };
    let has_right_choices = match row.flags[2] {
        0 => built.choices.len == 0,
        _ => (1..=MAX_OPTIONS).contains(&built.choices.len) && (0..built.choices.len).all(is_choice),
    };
    built.kind as u32 == row.kind
        && has_text(built.name)
        && unsafe { built.name.text.as_str() == row.name.as_str() }
        && has_right_choices
}

fn has_text(string: DiscordsString) -> bool {
    let StaticStr { ptr, len } = string.text;
    len <= MAX_DESCRIPTION_CHARS && (0..len).all(|at| read_memory::<u8>(ptr as usize + at).is_some())
}

fn read_memory<T: Copy>(address: usize) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    unsafe {
        ReadProcessMemory(
            GetCurrentProcess(),
            address as *const c_void,
            value.as_mut_ptr() as *mut c_void,
            std::mem::size_of::<T>(),
            None,
        )
        .ok()?;
        Some(value.assume_init())
    }
}

type Rows = (&'static [CommandRow], Vec<&'static [&'static [Choice]]>);

fn build_rows(discords: &[CommandRow], commands: &[CommandDef]) -> Rows {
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
    let (own, choices): (Vec<_>, Vec<_>) = listed
        .zip(ids)
        .map(|(command, id)| (command_row(command, id), command_choices(command)))
        .unzip();
    let rows: Vec<CommandRow> = discords.iter().copied().chain(own).collect();
    (Box::leak(rows.into_boxed_slice()), choices)
}

fn listed_options(command: &CommandDef) -> impl Iterator<Item = &CommandOption> {
    command
        .options
        .iter()
        .filter(|option| is_listable(&option.name))
        .take(MAX_OPTIONS)
}

fn command_choices(command: &CommandDef) -> &'static [&'static [Choice]] {
    let choices: Vec<&'static [Choice]> = listed_options(command)
        .map(|option| {
            let choices: Vec<Choice> = option
                .choices
                .iter()
                .map(|choice| Choice {
                    name: DiscordsString::leak(&choice.name),
                    translations: [[NO_TRANSLATION, 0, 0]; 2],
                    value: match &choice.value {
                        CommandChoiceValue::Integer(value) => [INTEGER_VALUE, *value as u64, 0],
                        CommandChoiceValue::Number(value) => [NUMBER_VALUE, value.to_bits(), 0],
                        CommandChoiceValue::String(value) => {
                            let value = StaticStr::leak(value.clone());
                            [0, value.ptr as u64, value.len as u64]
                        }
                    },
                })
                .collect();
            &*Box::leak(choices.into_boxed_slice())
        })
        .collect();
    Box::leak(choices.into_boxed_slice())
}

/// Whether what is picked from the list can be typed as well.
fn is_listable(name: &str) -> bool {
    (1..=MAX_NAME_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

fn command_row(command: &CommandDef, id: u8) -> CommandRow {
    let options: Vec<OptionRow> = listed_options(command)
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
    use sunrise_abi::CommandChoice;

    const PLAN_TEXT: i64 = 12;
    const PLAN_WITH_FILES: i64 = -1;

    static APP: [u64; 1] = [0];
    pub(crate) static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// What the pretended Discord does.
    #[derive(Default)]
    struct Discord {
        message_box: String,
        channel_id: u64,
        is_chat_closed: bool,
        has_files: bool,
        sent: Vec<String>,
        used_shortcut: usize,
        used_own_command: usize,
        dropped: usize,
        reported: Vec<String>,
        shown_options: Vec<String>,
        dropped_options: usize,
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
            PLAN_TEXT | PLAN_WITH_FILES => {
                discord.sent.push(PLANNED.take());
                discord.message_box.clear();
            }
            PLAN_REACTION | PLAN_CORRECTION => {
                discord.used_shortcut += 1;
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
        let has_files = DISCORD.with_borrow(|discord| discord.has_files);
        let tag = match text {
            _ if has_files => PLAN_WITH_FILES,
            "" => PLAN_NOTHING,
            _ if text.starts_with("/shrug") => PLAN_DISCORD_COMMAND,
            _ if text.starts_with("/bot") => PLAN_BOT_COMMAND,
            _ if text.starts_with("+:") => PLAN_REACTION,
            _ if text.starts_with("s/") => PLAN_CORRECTION,
            _ if text.len() > 2000 => PLAN_TOO_LONG,
            _ => PLAN_TEXT,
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
        incomplete: Mutex<Vec<String>>,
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

        fn is_complete(&self, text: &str) -> bool {
            !self.incomplete.lock().iter().any(|other| other == text)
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
                choices: Vec::new(),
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
            wrong_option: None,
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

    struct Crashing;
    impl CommandHost for Crashing {
        fn is_command(&self, _text: &str) -> bool {
            panic!("the plugins crashed")
        }
        fn is_complete(&self, _text: &str) -> bool {
            true
        }
        fn run(&self, _command: TypedCommand) {}
        fn commands(&self) -> Vec<CommandDef> {
            Vec::new()
        }
        fn wants_messages(&self) -> bool {
            false
        }
        fn check_message(&self, _message: TypedCommand) {}
    }

    #[test]
    fn a_command_is_not_sent_as_text_if_the_plugins_crash() {
        let _lock = ONE_AT_A_TIME.lock();
        let _plugins = start_discord(&["timestamp"]);
        register_command_host(Arc::new(Crashing));
        type_in_box("/timestamp now");
        press_enter();
        assert_eq!(sent(), Vec::<String>::new());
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

    #[test]
    fn everything_that_can_be_a_message_goes_to_the_plugins() {
        let others = [3, 4, 5, 6, 7, 9, 10, 11];
        for tag in [i64::MIN, PLAN_WITH_FILES, 0, 1, 2, 8, PLAN_TEXT, 13, i64::MAX] {
            assert!(is_message(tag), "{tag}");
        }
        assert!(others.iter().all(|tag| !is_message(*tag)));
    }

    #[test]
    fn the_text_of_a_message_with_files_goes_to_the_plugins_too() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_with_messages();
        DISCORD.with_borrow_mut(|discord| discord.has_files = true);
        type_in_box("grüner Hund");
        press_enter();
        assert_eq!(sent(), Vec::<String>::new());
        let ran = plugins.ran.lock().clone();
        assert!(finish(&ran[0], Some("green dog")));
        assert_eq!(sent(), ["green dog"]);
        type_in_box("");
        press_enter();
        assert_eq!(sent(), ["green dog", ""]);
        assert_eq!(plugins.ran.lock().len(), 1);
    }

    #[test]
    fn a_correction_waits_for_plugins_and_a_reaction_does_not() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_with_messages();
        let used = || DISCORD.with_borrow(|discord| discord.used_shortcut);
        type_in_box("+:wave:");
        press_enter();
        assert_eq!((used(), plugins.ran.lock().len()), (1, 0));
        type_in_box("s/Hund/Katze");
        press_enter();
        assert_eq!((used(), message_box().as_str()), (1, "s/Hund/Katze"));
        assert!(plugins.ran.lock()[0].is_correction);

        plugins.wants_messages.store(false, Ordering::Relaxed);
        press_enter();
        assert_eq!((used(), message_box().as_str()), (2, ""));
    }

    #[test]
    fn what_plugins_make_of_a_message_stays_a_message() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_with_messages();
        type_in_box("hallo");
        press_enter();
        let ran = plugins.ran.lock().clone();
        for other in ["/bot do something", "+:wave:", "s/a/b"] {
            assert!(!finish(&ran[0], Some(other)), "{other}");
        }
        assert_eq!(DISCORD.with_borrow(|discord| discord.used_shortcut), 0);
        assert_eq!((sent().len(), message_box().as_str()), (0, "hallo"));
    }

    #[test]
    fn messages_are_held_as_the_plugins_left_them() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_with_messages();
        hold_messages(true);
        type_in_box("grüner Hund");
        press_enter();
        assert_eq!(held_messages(), Vec::<String>::new());
        let ran = plugins.ran.lock().clone();
        assert!(finish(&ran[0], Some("green dog")));
        assert_eq!(held_messages(), ["green dog"]);
        hold_messages(false);
        assert_eq!((sent().len(), message_box().as_str()), (0, "grüner Hund"));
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

    unsafe extern "C" fn discord_reports(
        _state: *mut c_void,
        _command: *const Command,
        source: *const u8,
        source_len: usize,
        section: u8,
        _list_len: u64,
        query_len: u64,
    ) {
        assert_eq!((section, query_len), (255, 3));
        let source = unsafe { std::str::from_utf8(std::slice::from_raw_parts(source, source_len)) };
        DISCORD.with_borrow_mut(|discord| discord.reported.push(source.unwrap().to_owned()));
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

        install_command_selected_orig_ptr(discord_reports as *mut c_void);
        for (id, is_reported) in [("-255", false), ("-254", false), ("-1", true), ("1234567890", true)] {
            let mut command = [0; 20];
            (command[1], command[2]) = (id.as_ptr() as u64, id.len() as u64);
            let nobody = std::ptr::null_mut();
            unsafe { sunrise_command_selected_detour(nobody, &command, id.as_ptr(), id.len(), 255, 0, 3) };
            let reported = DISCORD.with_borrow_mut(|discord| std::mem::take(&mut discord.reported));
            assert_eq!(reported, is_reported.then_some(id).into_iter().collect::<Vec<_>>());
        }

        IS_PLANNING.set(true);
        assert_eq!(look_up("timestamp"), None);
        IS_PLANNING.set(false);
        plugins.commands.lock().remove(0);
        assert_eq!(look_up("timestamp"), None);
        assert_eq!(look_up_id("-255"), None);
        ORIG_TYPED_COMMAND.store(std::ptr::null_mut(), Ordering::Release);
    }

    unsafe extern "C" fn discord_options(
        options: *mut ChatOptions,
        _state: *mut c_void,
        channel_id: u64,
        text: *const u8,
        text_len: usize,
    ) -> *mut c_void {
        assert_eq!(channel_id, 200);
        assert!(!IS_PLANNING.get());
        let text = unsafe { std::str::from_utf8(std::slice::from_raw_parts(text, text_len)) };
        let result = match text.unwrap() {
            "/timestamp gone" => NO_CHAT_OPTIONS.into(),
            text if text.ends_with(':') => 1,
            _ => 0,
        };
        unsafe { (*options)[0] = result };
        std::ptr::null_mut()
    }

    unsafe extern "C" fn discord_show_option(
        chat: *mut c_void,
        channel_id: u64,
        options: *const ChatOptions,
        cx: *mut ViewContext,
    ) -> u8 {
        assert_eq!((chat, channel_id), (chat_ptr(), 200));
        assert_eq!(unsafe { (*cx).entity_index }, 7);
        let is_wrong = unsafe { (*options)[0] == 1 };
        if is_wrong {
            DISCORD.with_borrow_mut(|discord| {
                let text = discord.message_box.clone();
                discord.shown_options.push(text);
            });
        }
        is_wrong.into()
    }

    unsafe extern "C" fn discord_options_drop(_options: *mut ChatOptions) -> *mut c_void {
        DISCORD.with_borrow_mut(|discord| discord.dropped_options += 1);
        std::ptr::null_mut()
    }

    #[test]
    fn a_missing_option_is_shown_instead_of_running() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp"]);
        let incomplete = ["/timestamp time:", "/timestamp", "/timestamp gone"];
        *plugins.incomplete.lock() = incomplete.map(str::to_owned).to_vec();
        let press_enter_with = |text: &str| {
            type_in_box(text);
            press_enter();
            assert_eq!(message_box(), text);
        };
        press_enter_with("/timestamp time:");
        assert_eq!(plugins.ran.lock().len(), 1, "the function was not found");

        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(discord_from_row),
            wrong_option: Some(WrongOptionBindings {
                read: discord_options,
                show: discord_show_option,
                drop: discord_options_drop,
            }),
            ..bindings()
        });
        install_typed_command_orig_ptr(discord_typed as *mut c_void);
        install_command_by_id_orig_ptr(discord_by_id as *mut c_void);
        RUNNING.lock().clear();
        plugins.ran.lock().clear();
        press_enter_with("/timestamp time:");
        press_enter_with("/timestamp time:");
        assert!(plugins.ran.lock().is_empty());
        let shown = DISCORD.with_borrow(|discord| discord.shown_options.clone());
        assert_eq!(shown, ["/timestamp time:"; 2]);

        // Nothing is wrong for Discord, so the plugin says what is.
        press_enter_with("/timestamp");
        press_enter_with("/timestamp gone");
        press_enter_with("/timestamp now");
        assert_eq!(plugins.ran.lock().len(), 3);
        assert_eq!(DISCORD.with_borrow(|discord| discord.dropped_options), 3);
        ORIG_TYPED_COMMAND.store(std::ptr::null_mut(), Ordering::Release);
    }

    /// Discord's own choices have numbers.
    static DISCORDS_CHOICES: [Choice; 2] = [
        Choice {
            name: DiscordsString {
                capacity: 0,
                text: StaticStr {
                    ptr: b"d4".as_ptr(),
                    len: 2,
                },
            },
            translations: [[NO_TRANSLATION, 0, 0]; 2],
            value: [INTEGER_VALUE, 4, 0],
        },
        Choice {
            name: DiscordsString {
                capacity: 0,
                text: StaticStr {
                    ptr: b"d6".as_ptr(),
                    len: 2,
                },
            },
            translations: [[NO_TRANSLATION, 0, 0]; 2],
            value: [INTEGER_VALUE, 6, 0],
        },
    ];

    unsafe extern "C" fn discord_builds_options(
        command: *mut Command,
        _state: *mut c_void,
        row: *const CommandRow,
        _language: *mut c_void,
        _language_vtable: *const c_void,
    ) -> *mut c_void {
        let row = unsafe { &*row };
        let options: Vec<BuiltOption> = unsafe { std::slice::from_raw_parts(row.options, row.options_len) }
            .iter()
            .map(|option| BuiltOption {
                limits: option.limits,
                name: DiscordsString {
                    capacity: 0,
                    text: option.name,
                },
                description: "".into(),
                choices: match option.flags[2] {
                    0 => Choices {
                        capacity: 0,
                        first: std::ptr::dangling(),
                        len: 0,
                    },
                    _ => Choices {
                        capacity: 2,
                        first: DISCORDS_CHOICES.as_ptr(),
                        len: 2,
                    },
                },
                others: [0; 0xBA],
                kind: option.kind as u8,
                more: [0; 5],
            })
            .collect();
        let options = Box::leak(options.into_boxed_slice());
        let options = Box::leak(Box::new(CommandOptions {
            counts: [1, 1],
            capacity: options.len(),
            first: options.as_mut_ptr(),
            len: options.len(),
        }));
        unsafe {
            (*command)[0] = 1;
            (*command)[COMMAND_OPTIONS] = options as *mut CommandOptions as u64;
        }
        command as *mut c_void
    }

    #[test]
    fn options_get_the_choices_of_the_plugin() {
        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&[]);
        let choice = |name: &str, value| CommandChoice {
            name: name.to_owned(),
            value,
        };
        let mut rules = command("rules", "Has choices");
        rules.options.push(CommandOption {
            name: "what".to_owned(),
            option_type: CommandOptionType::String,
            choices: vec![
                choice("Add a rule", CommandChoiceValue::String("add".to_owned())),
                choice("five", CommandChoiceValue::Integer(-5)),
                choice("half", CommandChoiceValue::Number(0.5)),
            ],
            ..rules.options[0].clone()
        });
        plugins.commands.lock().push(rules);
        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(discord_builds_options),
            ..bindings()
        });
        let mut dice = command_row(&command("dice", "Discord's"), 1);
        let options = unsafe { std::slice::from_raw_parts(dice.options, 1) };
        let mut has_choices = options[0];
        has_choices.flags[2] = 3;
        let options = Box::leak(Box::new([options[0], has_choices]));
        (dice.options, dice.options_len) = (options.as_ptr(), 2);

        let choices_with = |discords: &[CommandRow]| {
            TABLES.lock().clear();
            *KNOWS_CHOICES.lock() = None;
            list(discords);
            let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
            assert!(row.is_some());
            let mut command = [0; 20];
            let nobody = std::ptr::null_mut();
            unsafe {
                assert!(make_command(&mut command, nobody, row, nobody, nobody));
                let options = &*(command[COMMAND_OPTIONS] as *const CommandOptions);
                let options = std::slice::from_raw_parts(options.first, options.len);
                assert_eq!(options[0].choices.len, 0);
                let choices = options[1].choices;
                assert_eq!(choices.capacity, 0);
                std::slice::from_raw_parts(choices.first, choices.len)
            }
        };
        let choices = choices_with(&[dice]);
        let texts = |[_, ptr, len]: [u64; 3]| {
            let text = StaticStr {
                ptr: ptr as *const u8,
                len: len as usize,
            };
            unsafe { text.as_str() }.unwrap()
        };
        let names: Vec<_> = choices.iter().map(|choice| unsafe { choice.name.text.as_str() }.unwrap()).collect();
        assert_eq!(names, ["Add a rule", "five", "half"]);
        assert_eq!((choices[0].value[0], texts(choices[0].value)), (0, "add"));
        assert_eq!(choices[1].value[..2], [INTEGER_VALUE, -5i64 as u64]);
        assert_eq!(choices[2].value[..2], [NUMBER_VALUE, 0.5f64.to_bits()]);

        // Without choices of Discord's own to compare with, nobody knows whether they fit.
        let plain = command_row(&command("me", "Discord's"), 1);
        assert!(choices_with(&[plain]).is_empty());
        let mut moved = dice;
        let mut wrong_type = *options;
        wrong_type[1].kind = 3 << 8;
        moved.options = Box::leak(Box::new(wrong_type)).as_ptr();
        assert!(choices_with(&[moved]).is_empty());
        *KNOWS_CHOICES.lock() = None;
        TABLES.lock().clear();
    }

    #[test]
    fn memory_that_is_not_there_is_not_read() {
        assert_eq!(read_memory::<u64>(&42u64 as *const u64 as usize), Some(42));
        for address in [0, 8, 1 << 46, usize::MAX - 3] {
            assert_eq!(read_memory::<u64>(address), None);
        }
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
        assert!(!install_slash_commands_from_locators(0x1_4000_0000, &locators, Some));
    }

    #[test]
    fn null_host_pointers_in_command_detours_are_ignored() {
        use std::sync::atomic::AtomicUsize;

        static LIST_CALLS: AtomicUsize = AtomicUsize::new(0);
        static TYPED_CALLS: AtomicUsize = AtomicUsize::new(0);
        static BY_ID_CALLS: AtomicUsize = AtomicUsize::new(0);
        static SELECTED_CALLS: AtomicUsize = AtomicUsize::new(0);

        unsafe extern "C" fn orig_list(
            list: *mut c_void,
            rows: *mut CommandRows,
        ) -> *mut c_void {
            assert!(rows.is_null());
            LIST_CALLS.fetch_add(1, Ordering::AcqRel);
            list
        }

        unsafe extern "C" fn orig_typed(
            found: *mut FoundCommand,
            _state: *mut c_void,
            _channel_id: u64,
            _text: *const u8,
            _text_len: usize,
            _now: u64,
            _is_fixed_time: u8,
            _language: *mut c_void,
            _language_vtable: *const c_void,
        ) -> *mut FoundCommand {
            assert!(found.is_null());
            TYPED_CALLS.fetch_add(1, Ordering::AcqRel);
            found
        }

        unsafe extern "C" fn orig_by_id(
            command: *mut Command,
            _state: *mut c_void,
            _channel_id: u64,
            _id: *const u8,
            _id_len: usize,
            _language: *mut c_void,
            _language_vtable: *const c_void,
        ) -> *mut Command {
            assert!(command.is_null());
            BY_ID_CALLS.fetch_add(1, Ordering::AcqRel);
            command
        }

        unsafe extern "C" fn orig_selected(
            _state: *mut c_void,
            command: *const Command,
            _source: *const u8,
            _source_len: usize,
            _section: u8,
            _list_len: u64,
            _query_len: u64,
        ) {
            assert!(command.is_null());
            SELECTED_CALLS.fetch_add(1, Ordering::AcqRel);
        }

        let _lock = ONE_AT_A_TIME.lock();
        let _plugins = start_discord(&["timestamp"]);
        LIST_CALLS.store(0, Ordering::Release);
        TYPED_CALLS.store(0, Ordering::Release);
        BY_ID_CALLS.store(0, Ordering::Release);
        SELECTED_CALLS.store(0, Ordering::Release);

        install_command_list_orig_ptr(orig_list as *mut c_void);
        install_typed_command_orig_ptr(orig_typed as *mut c_void);
        install_command_by_id_orig_ptr(orig_by_id as *mut c_void);
        install_command_selected_orig_ptr(orig_selected as *mut c_void);

        let sentinel = 0x1234 as *mut c_void;
        let nobody = std::ptr::null_mut();
        unsafe {
            assert_eq!(
                sunrise_command_list_detour(sentinel, std::ptr::null_mut()),
                sentinel
            );
            assert!(
                sunrise_typed_command_detour(
                    std::ptr::null_mut(),
                    nobody,
                    200,
                    b"timestamp".as_ptr(),
                    9,
                    0,
                    0,
                    nobody,
                    nobody,
                )
                .is_null()
            );
            assert!(
                sunrise_command_by_id_detour(
                    std::ptr::null_mut(),
                    nobody,
                    200,
                    b"-255".as_ptr(),
                    4,
                    nobody,
                    nobody,
                )
                .is_null()
            );
            sunrise_command_selected_detour(
                nobody,
                std::ptr::null(),
                b"-255".as_ptr(),
                4,
                255,
                0,
                3,
            );
        }

        assert_eq!(LIST_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(TYPED_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(BY_ID_CALLS.load(Ordering::Acquire), 1);
        assert_eq!(SELECTED_CALLS.load(Ordering::Acquire), 1);

        ORIG_TYPED_COMMAND.store(std::ptr::null_mut(), Ordering::Release);
        ORIG_COMMAND_BY_ID.store(std::ptr::null_mut(), Ordering::Release);
        ORIG_COMMAND_SELECTED.store(std::ptr::null_mut(), Ordering::Release);
        install_command_list_orig_ptr(discord_list as *mut c_void);
    }

    #[test]
    fn make_command_skips_choices_on_null_or_short_options() {
        unsafe extern "C" fn builds_null_options(
            command: *mut Command,
            _state: *mut c_void,
            _row: *const CommandRow,
            _language: *mut c_void,
            _language_vtable: *const c_void,
        ) -> *mut c_void {
            unsafe {
                (*command)[0] = 1;
                (*command)[COMMAND_OPTIONS] = 0;
            }
            command as *mut c_void
        }

        unsafe extern "C" fn builds_null_first_options(
            command: *mut Command,
            _state: *mut c_void,
            _row: *const CommandRow,
            _language: *mut c_void,
            _language_vtable: *const c_void,
        ) -> *mut c_void {
            let options = Box::leak(Box::new(CommandOptions {
                counts: [1, 1],
                capacity: 2,
                first: std::ptr::null_mut(),
                len: 2,
            }));
            unsafe {
                (*command)[0] = 1;
                (*command)[COMMAND_OPTIONS] = options as *mut CommandOptions as u64;
            }
            command as *mut c_void
        }

        unsafe extern "C" fn builds_short_options(
            command: *mut Command,
            _state: *mut c_void,
            row: *const CommandRow,
            _language: *mut c_void,
            _language_vtable: *const c_void,
        ) -> *mut c_void {
            let row = unsafe { &*row };
            let first_opt = unsafe { &*row.options };
            let built = Box::leak(Box::new([BuiltOption {
                limits: first_opt.limits,
                name: DiscordsString {
                    capacity: 0,
                    text: first_opt.name,
                },
                description: "".into(),
                choices: Choices {
                    capacity: 0,
                    first: std::ptr::dangling(),
                    len: 0,
                },
                others: [0; 0xBA],
                kind: first_opt.kind as u8,
                more: [0; 5],
            }]));
            let options = Box::leak(Box::new(CommandOptions {
                counts: [1, 1],
                capacity: 1,
                first: built.as_mut_ptr(),
                len: 1,
            }));
            unsafe {
                (*command)[0] = 1;
                (*command)[COMMAND_OPTIONS] = options as *mut CommandOptions as u64;
            }
            command as *mut c_void
        }

        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&[]);
        let mut rules = command("rules", "Has choices");
        rules.options.push(CommandOption {
            name: "what".to_owned(),
            option_type: CommandOptionType::String,
            choices: vec![CommandChoice {
                name: "Add".to_owned(),
                value: CommandChoiceValue::String("add".to_owned()),
            }],
            ..rules.options[0].clone()
        });
        plugins.commands.lock().push(rules);

        let plain = command_row(&command("me", "Discord's"), 1);
        TABLES.lock().clear();
        list(&[plain]);

        let nobody = std::ptr::null_mut();

        // Null command pointer returns false.
        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(builds_null_options),
            ..bindings()
        });
        *KNOWS_CHOICES.lock() = Some(true);
        let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
        assert!(row.is_some());
        assert!(unsafe { !make_command(std::ptr::null_mut(), nobody, row, nobody, nobody) });

        // Null options pointer skips choice writes without crashing.
        let mut cmd = [0; 20];
        let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
        assert!(unsafe { make_command(&mut cmd, nobody, row, nobody, nobody) });
        assert_eq!(cmd[COMMAND_OPTIONS], 0);

        // Null options.first skips choice writes without crashing.
        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(builds_null_first_options),
            ..bindings()
        });
        let mut cmd = [0; 20];
        let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
        assert!(unsafe { make_command(&mut cmd, nobody, row, nobody, nobody) });

        // options.len < plugin.choices.len() skips choice writes without OOB access.
        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(builds_short_options),
            ..bindings()
        });
        let mut cmd = [0; 20];
        let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
        assert!(unsafe { make_command(&mut cmd, nobody, row, nobody, nobody) });
        unsafe {
            let options = &*(cmd[COMMAND_OPTIONS] as *const CommandOptions);
            assert_eq!(options.len, 1);
            assert_eq!((*options.first).choices.len, 0);
        }

        *KNOWS_CHOICES.lock() = None;
        TABLES.lock().clear();
    }

    #[test]
    fn make_command_drops_knows_choices_lock_before_ffi() {
        static REENTERED: AtomicBool = AtomicBool::new(false);

        unsafe extern "C" fn reentrant_from_row(
            command: *mut Command,
            state: *mut c_void,
            row: *const CommandRow,
            language: *mut c_void,
            language_vtable: *const c_void,
        ) -> *mut c_void {
            let is_discord_probe =
                unsafe { (*row).name.as_str() } == Some("dice");
            if is_discord_probe && !REENTERED.swap(true, Ordering::AcqRel) {
                // KNOWS_CHOICES must not be held across command_from_row FFI.
                assert!(
                    KNOWS_CHOICES.try_lock().is_some(),
                    "KNOWS_CHOICES mutex was held across command_from_row FFI"
                );
                let nested_row =
                    find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
                let mut nested_cmd = [0; 20];
                assert!(unsafe {
                    make_command(&mut nested_cmd, state, nested_row, language, language_vtable)
                });
            }
            unsafe { discord_builds_options(command, state, row, language, language_vtable) }
        }

        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&[]);
        let mut rules = command("rules", "Has choices");
        rules.options.push(CommandOption {
            name: "what".to_owned(),
            option_type: CommandOptionType::String,
            choices: vec![CommandChoice {
                name: "Add".to_owned(),
                value: CommandChoiceValue::String("add".to_owned()),
            }],
            ..rules.options[0].clone()
        });
        plugins.commands.lock().push(rules);
        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(reentrant_from_row),
            ..bindings()
        });

        let mut dice = command_row(&command("dice", "Discord's"), 1);
        let options = unsafe { std::slice::from_raw_parts(dice.options, 1) };
        let mut has_choices = options[0];
        has_choices.flags[2] = 3;
        let options = Box::leak(Box::new([options[0], has_choices]));
        (dice.options, dice.options_len) = (options.as_ptr(), 2);

        TABLES.lock().clear();
        *KNOWS_CHOICES.lock() = None;
        REENTERED.store(false, Ordering::Release);
        list(&[dice]);

        let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
        assert!(row.is_some());
        let mut cmd = [0; 20];
        let nobody = std::ptr::null_mut();
        assert!(unsafe { make_command(&mut cmd, nobody, row, nobody, nobody) });
        assert!(REENTERED.load(Ordering::Acquire));
        assert_eq!(*KNOWS_CHOICES.lock(), Some(true));
        unsafe {
            let options = &*(cmd[COMMAND_OPTIONS] as *const CommandOptions);
            let built = std::slice::from_raw_parts(options.first, options.len);
            assert_eq!(built[1].choices.len, 1);
        }

        *KNOWS_CHOICES.lock() = None;
        TABLES.lock().clear();
    }

    #[test]
    fn static_str_as_str_handles_empty_and_rejects_invalid_bounds() {
        assert_eq!(unsafe { StaticStr::from("").as_str() }, Some(""));
        assert_eq!(
            unsafe {
                StaticStr {
                    ptr: b"hello".as_ptr(),
                    len: 0,
                }
                .as_str()
            },
            Some("")
        );
        assert_eq!(unsafe { StaticStr::from("hello").as_str() }, Some("hello"));

        assert_eq!(
            unsafe {
                StaticStr {
                    ptr: std::ptr::null(),
                    len: 0,
                }
                .as_str()
            },
            None
        );
        assert_eq!(
            unsafe {
                StaticStr {
                    ptr: std::ptr::null(),
                    len: 4,
                }
                .as_str()
            },
            None
        );
        assert_eq!(
            unsafe {
                StaticStr {
                    ptr: (crate::ffi_guard::MIN_VALID_USER_PTR - 1) as *const u8,
                    len: 4,
                }
                .as_str()
            },
            None
        );
        assert_eq!(
            unsafe {
                StaticStr {
                    ptr: (crate::ffi_guard::MAX_VALID_USER_PTR - 2) as *const u8,
                    len: 8,
                }
                .as_str()
            },
            None
        );
        assert_eq!(
            unsafe {
                StaticStr {
                    ptr: usize::MAX as *const u8,
                    len: 2,
                }
                .as_str()
            },
            None
        );
        assert_eq!(
            unsafe {
                StaticStr {
                    ptr: b"hello".as_ptr(),
                    len: MAX_TEXT_LEN + 1,
                }
                .as_str()
            },
            None
        );
    }

    #[test]
    fn chat_plan_detour_rejects_invalid_plan_and_text_pointers() {
        static PLAN_CALLS: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn counting_plan(
            plan: *mut Plan,
            _state: *mut c_void,
            _channel_id: u64,
            _text: *const u8,
            _text_len: usize,
        ) -> *mut Plan {
            PLAN_CALLS.fetch_add(1, Ordering::AcqRel);
            if checked_aligned_user_ptr::<Plan>(plan as usize).is_some() {
                unsafe { (*plan).tag = PLAN_TEXT };
            }
            plan
        }

        let _lock = ONE_AT_A_TIME.lock();
        let _plugins = start_discord(&["timestamp"]);
        PLAN_CALLS.store(0, Ordering::Release);
        install_chat_plan_orig_ptr(counting_plan as *mut c_void);

        let nobody = std::ptr::null_mut();
        let valid_text = b"/timestamp now";

        // Null, low-address, near-max-overflow, and misaligned plan pointers must not dereference or call orig.
        let mut misaligned_buf = [0u64; std::mem::size_of::<Plan>() / 8 + 1];
        let misaligned_plan =
            unsafe { misaligned_buf.as_mut_ptr().cast::<u8>().add(1) as *mut Plan };
        let near_max_plan = (crate::ffi_guard::MAX_VALID_USER_PTR & !7) as *mut Plan;

        for bad_plan in [
            std::ptr::null_mut(),
            0x100 as *mut Plan,
            near_max_plan,
            misaligned_plan,
        ] {
            let returned = unsafe {
                sunrise_chat_plan_detour(
                    bad_plan,
                    nobody,
                    200,
                    valid_text.as_ptr(),
                    valid_text.len(),
                )
            };
            assert_eq!(returned, bad_plan);
        }
        assert_eq!(PLAN_CALLS.load(Ordering::Acquire), 0);

        // Valid plan with invalid text pointers must not read text, and still delegates safely to orig.
        let mut plan = Plan {
            tag: PLAN_NOTHING,
            data: [0; 8],
        };
        let returned = unsafe {
            sunrise_chat_plan_detour(&mut plan, nobody, 200, 0x100 as *const u8, 10)
        };
        assert_eq!(returned, &mut plan as *mut Plan);
        assert_eq!(plan.tag, PLAN_TEXT);
        assert_eq!(PLAN_CALLS.load(Ordering::Acquire), 1);

        plan.tag = PLAN_NOTHING;
        let returned = unsafe {
            sunrise_chat_plan_detour(
                &mut plan,
                nobody,
                200,
                (crate::ffi_guard::MAX_VALID_USER_PTR - 2) as *const u8,
                8,
            )
        };
        assert_eq!(returned, &mut plan as *mut Plan);
        assert_eq!(plan.tag, PLAN_TEXT);
        assert_eq!(PLAN_CALLS.load(Ordering::Acquire), 2);

        install_chat_plan_orig_ptr(discord_plan as *mut c_void);
    }

    #[test]
    fn command_list_detour_validates_rows_and_calls_orig_after_a_panic() {
        static ORIG_CALLS: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn counting_list(
            list: *mut c_void,
            _rows: *mut CommandRows,
        ) -> *mut c_void {
            ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
            list
        }

        struct PanickingCommands;
        impl CommandHost for PanickingCommands {
            fn is_command(&self, _text: &str) -> bool {
                false
            }
            fn is_complete(&self, _text: &str) -> bool {
                true
            }
            fn run(&self, _command: TypedCommand) {}
            fn commands(&self) -> Vec<CommandDef> {
                panic!("commands() panicked before orig");
            }
        }

        let _lock = ONE_AT_A_TIME.lock();
        let _plugins = start_discord(&["timestamp"]);
        TABLES.lock().clear();

        // Invalid CommandRows pointers (null, low address, misaligned) must not be dereferenced.
        ORIG_CALLS.store(0, Ordering::Release);
        install_command_list_orig_ptr(counting_list as *mut c_void);
        let sentinel = 0x1234 as *mut c_void;
        let mut misaligned_rows_buf = [0u64; std::mem::size_of::<CommandRows>() / 8 + 1];
        let misaligned_rows =
            unsafe { misaligned_rows_buf.as_mut_ptr().cast::<u8>().add(1) as *mut CommandRows };

        for bad_rows in [
            std::ptr::null_mut(),
            0x100 as *mut CommandRows,
            misaligned_rows,
        ] {
            let returned = unsafe { sunrise_command_list_detour(sentinel, bad_rows) };
            assert_eq!(returned, sentinel);
        }
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 3);

        // Invalid CommandRow slice ranges in with_plugin_commands must return None without dereferencing.
        let misaligned_row_buf = [0u64; std::mem::size_of::<CommandRow>() / 8 + 1];
        let misaligned_row_ptr =
            unsafe { misaligned_row_buf.as_ptr().cast::<u8>().add(1) as *const CommandRow };
        let misaligned_row_end = unsafe {
            (misaligned_row_ptr as *const u8).add(std::mem::size_of::<CommandRow>())
                as *const CommandRow
        };
        assert!(unsafe {
            with_plugin_commands(CommandRows {
                next: std::ptr::null(),
                end: std::mem::size_of::<CommandRow>() as *const CommandRow,
            })
        }
        .is_none());
        assert!(unsafe {
            with_plugin_commands(CommandRows {
                next: 0x100 as *const CommandRow,
                end: (0x100 + std::mem::size_of::<CommandRow>()) as *const CommandRow,
            })
        }
        .is_none());
        assert!(unsafe {
            with_plugin_commands(CommandRows {
                next: misaligned_row_ptr,
                end: misaligned_row_end,
            })
        }
        .is_none());

        // Panic inside with_plugin_commands before orig runs -> fallback calls orig exactly once.
        let plain = [command_row(&command("me", "Discord's"), 1)];
        let range = plain.as_ptr_range();
        let mut rows = CommandRows {
            next: range.start,
            end: range.end,
        };
        register_command_host(Arc::new(PanickingCommands));
        ORIG_CALLS.store(0, Ordering::Release);
        let returned = unsafe { sunrise_command_list_detour(sentinel, &mut rows) };
        assert_eq!(returned, sentinel);
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 1);

        install_command_list_orig_ptr(discord_list as *mut c_void);
        TABLES.lock().clear();
    }

    #[test]
    fn knows_choices_and_option_helpers_reject_malformed_slices() {
        let base_row = command_row(&command("dice", "Discord's"), 1);

        // Null, low-address, misaligned, and oversized (> MAX_OPTIONS) OptionRow slices must return false
        // without dereferencing row.options or invoking from_row.
        let misaligned_opt_buf = [0u64; std::mem::size_of::<OptionRow>() / 8 + 1];
        let misaligned_opt_ptr =
            unsafe { misaligned_opt_buf.as_ptr().cast::<u8>().add(1) as *const OptionRow };

        let malformed_cases = [
            (std::ptr::null(), 1usize),
            (0x100 as *const OptionRow, 1usize),
            (misaligned_opt_ptr, 1usize),
            (base_row.options, MAX_OPTIONS + 1),
        ];
        for (options, options_len) in malformed_cases {
            let mut row = base_row;
            row.options = options;
            row.options_len = options_len;
            let called = Cell::new(false);
            assert!(!knows_choices(&[row], |_, _| {
                called.set(true);
            }));
            assert!(!called.get());
        }
    }

    #[test]
    fn chat_submit_detour_restores_submitting_on_panic_and_rejects_invalid_cx() {
        static ORIG_CALLS: AtomicU64 = AtomicU64::new(0);
        static SAW_SUBMITTING: AtomicBool = AtomicBool::new(false);
        static SHOW_WRONG_CALLS: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn recording_submit(
            _chat: *mut c_void,
            _flag: u8,
            _window: *mut c_void,
            _cx: *mut ViewContext,
        ) {
            ORIG_CALLS.fetch_add(1, Ordering::AcqRel);
            SAW_SUBMITTING.store(
                SUBMITTING.with_borrow(|slot| slot.is_some()),
                Ordering::Release,
            );
        }

        unsafe extern "C" fn counting_show_wrong(
            _chat: *mut c_void,
            _channel_id: u64,
            _options: *const ChatOptions,
            _cx: *mut ViewContext,
        ) -> u8 {
            SHOW_WRONG_CALLS.fetch_add(1, Ordering::AcqRel);
            1
        }

        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&["timestamp"]);
        *plugins.incomplete.lock() = vec!["/timestamp time:".to_owned()];
        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(discord_from_row),
            wrong_option: Some(WrongOptionBindings {
                read: discord_options,
                show: counting_show_wrong,
                drop: discord_options_drop,
            }),
            ..bindings()
        });
        install_typed_command_orig_ptr(discord_typed as *mut c_void);
        install_command_by_id_orig_ptr(discord_by_id as *mut c_void);
        install_chat_submit_orig_ptr(recording_submit as *mut c_void);
        ORIG_CALLS.store(0, Ordering::Release);
        SHOW_WRONG_CALLS.store(0, Ordering::Release);
        SUBMITTING.set(None);

        // Unwinding while SubmittingGuard is active must restore SUBMITTING to None so a
        // subsequent plan call cannot observe stale view/cx pointers or invoke show_wrong_option.
        let mut cx = view_context();
        let typed_in = super::Chat {
            window: 0x8000,
            flag: 1,
            cx,
        };
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = SubmittingGuard::new(Submitting::Typed {
                chat: typed_in,
                view: chat_ptr(),
                cx: &raw mut cx,
            });
            assert!(SUBMITTING.with_borrow(|slot| slot.is_some()));
            panic!("simulated submit unwind");
        }));
        assert!(panicked.is_err());
        assert!(SUBMITTING.with_borrow(|slot| slot.is_none()));

        let mut plan = Plan {
            tag: PLAN_NOTHING,
            data: [0; 8],
        };
        let text = b"/timestamp time:";
        unsafe {
            sunrise_chat_plan_detour(&mut plan, std::ptr::null_mut(), 200, text.as_ptr(), text.len())
        };
        assert_eq!(SHOW_WRONG_CALLS.load(Ordering::Acquire), 0);

        // Nested outer SUBMITTING state must also be restored when an inner guard unwinds.
        let outer_cmd = TypedCommand::new("/outer", 200);
        SUBMITTING.set(Some(Submitting::Finishing {
            command: outer_cmd.clone(),
            content: Some("ok".to_owned()),
            is_done: false,
        }));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = SubmittingGuard::new(Submitting::Typed {
                chat: typed_in,
                view: chat_ptr(),
                cx: &raw mut cx,
            });
            panic!("simulated nested submit unwind");
        }));
        assert!(panicked.is_err());
        assert!(matches!(
            SUBMITTING.take(),
            Some(Submitting::Finishing { command, .. }) if command.text == outer_cmd.text
        ));

        // Normal sunrise_chat_submit_detour with valid cx sets SUBMITTING during orig and restores it.
        SAW_SUBMITTING.store(false, Ordering::Release);
        unsafe { sunrise_chat_submit_detour(chat_ptr(), 1, 0x8000 as *mut c_void, &mut cx) };
        assert!(SAW_SUBMITTING.load(Ordering::Acquire));
        assert!(SUBMITTING.with_borrow(|slot| slot.is_none()));

        // Invalid cx pointers (null, low-address, near-max overflow, misaligned) must forward
        // directly to orig without dereferencing cx or setting SUBMITTING.
        ORIG_CALLS.store(0, Ordering::Release);
        let mut misaligned_cx_buf = [0u64; std::mem::size_of::<ViewContext>() / 8 + 1];
        let misaligned_cx = unsafe {
            misaligned_cx_buf.as_mut_ptr().cast::<u8>().add(1) as *mut ViewContext
        };
        let near_max_cx = (crate::ffi_guard::MAX_VALID_USER_PTR & !7) as *mut ViewContext;
        for bad_cx in [
            std::ptr::null_mut(),
            0x100 as *mut ViewContext,
            near_max_cx,
            misaligned_cx,
        ] {
            SAW_SUBMITTING.store(true, Ordering::Release);
            unsafe {
                sunrise_chat_submit_detour(chat_ptr(), 1, 0x8000 as *mut c_void, bad_cx);
            }
            assert!(!SAW_SUBMITTING.load(Ordering::Acquire));
            assert!(SUBMITTING.with_borrow(|slot| slot.is_none()));
        }
        assert_eq!(ORIG_CALLS.load(Ordering::Acquire), 4);

        ORIG_TYPED_COMMAND.store(std::ptr::null_mut(), Ordering::Release);
        ORIG_COMMAND_BY_ID.store(std::ptr::null_mut(), Ordering::Release);
        install_chat_submit_orig_ptr(discord_submit as *mut c_void);
    }

    #[test]
    fn submit_in_restores_submitting_on_panic_and_rejects_invalid_picks_ptr() {
        static SUBMIT_CALLS: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn counting_submit(
            _chat: *mut c_void,
            _flag: u8,
            _window: *mut c_void,
            _cx: *mut ViewContext,
        ) {
            SUBMIT_CALLS.fetch_add(1, Ordering::AcqRel);
        }

        unsafe extern "C" fn low_addr_entity(
            _entities: *mut c_void,
            _index: u32,
            _generation: u32,
        ) -> *mut c_void {
            0x100 as *mut c_void
        }

        unsafe extern "C" fn high_addr_entity(
            _entities: *mut c_void,
            _index: u32,
            _generation: u32,
        ) -> *mut c_void {
            (crate::ffi_guard::MAX_VALID_USER_PTR + 1) as *mut c_void
        }

        let _lock = ONE_AT_A_TIME.lock();
        let _plugins = start_discord(&["timestamp"]);
        SUBMIT_CALLS.store(0, Ordering::Release);
        SUBMITTING.set(None);

        let cx = view_context();
        let chat = super::Chat {
            window: 0x8000,
            flag: 1,
            cx,
        };
        let finish = Finish {
            command: TypedCommand::typed(
                "/timestamp now",
                200,
                0x8000 as *mut c_void,
                1,
                cx,
                None,
            ),
            content: Some("<t:1:R>".to_owned()),
            on_unsent: None,
        };

        // Unwind while SubmittingGuard holds Submitting::Finishing restores SUBMITTING to None.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = SubmittingGuard::new(Submitting::Finishing {
                command: finish.command.clone(),
                content: finish.content.clone(),
                is_done: false,
            });
            panic!("simulated finish submit unwind");
        }));
        assert!(panicked.is_err());
        assert!(SUBMITTING.with_borrow(|slot| slot.is_none()));

        // Nested outer SUBMITTING is restored on unwind during Submitting::Finishing.
        let outer_cmd = TypedCommand::new("/outer", 200);
        SUBMITTING.set(Some(Submitting::Finishing {
            command: outer_cmd.clone(),
            content: None,
            is_done: true,
        }));
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = SubmittingGuard::new(Submitting::Finishing {
                command: finish.command.clone(),
                content: finish.content.clone(),
                is_done: false,
            });
            panic!("simulated nested finish submit unwind");
        }));
        assert!(panicked.is_err());
        assert!(matches!(
            SUBMITTING.take(),
            Some(Submitting::Finishing {
                command,
                is_done: true,
                ..
            }) if command.text == outer_cmd.text
        ));

        // SubmittingGuard::finish restores outer state and returns the active Finishing state.
        SUBMITTING.set(Some(Submitting::Finishing {
            command: outer_cmd.clone(),
            content: None,
            is_done: false,
        }));
        let guard = SubmittingGuard::new(Submitting::Finishing {
            command: finish.command.clone(),
            content: finish.content.clone(),
            is_done: true,
        });
        assert!(matches!(
            guard.finish(),
            Some(Submitting::Finishing {
                command,
                is_done: true,
                ..
            }) if command.text == finish.command.text
        ));
        assert!(matches!(
            SUBMITTING.take(),
            Some(Submitting::Finishing {
                command,
                is_done: false,
                ..
            }) if command.text == outer_cmd.text
        ));

        // Low-address view, out-of-range view, and overflowing picks_off must return false
        // without dereferencing or invoking submit.
        SUBMIT_CALLS.store(0, Ordering::Release);
        let low_bindings = Bindings {
            entity: low_addr_entity,
            ..bindings()
        };
        assert!(!unsafe {
            finish.submit_in(low_bindings, counting_submit, chat, 0x8000 as *mut c_void, app())
        });
        let high_bindings = Bindings {
            entity: high_addr_entity,
            ..bindings()
        };
        assert!(!unsafe {
            finish.submit_in(high_bindings, counting_submit, chat, 0x8000 as *mut c_void, app())
        });
        let overflow_picks_bindings = Bindings {
            picks_off: usize::MAX,
            ..bindings()
        };
        assert!(!unsafe {
            finish.submit_in(
                overflow_picks_bindings,
                counting_submit,
                chat,
                0x8000 as *mut c_void,
                app(),
            )
        });
        assert_eq!(SUBMIT_CALLS.load(Ordering::Acquire), 0);
        assert!(SUBMITTING.with_borrow(|slot| slot.is_none()));
    }

    #[test]
    fn chat_enter_detour_and_helpers_reject_invalid_pointers() {
        static ENTER_CALLS: AtomicU64 = AtomicU64::new(0);
        static ENTITY_CALLS: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn counting_enter(
            _chat: *mut c_void,
            _window: *mut c_void,
            _cx: *mut ViewContext,
        ) -> u8 {
            ENTER_CALLS.fetch_add(1, Ordering::AcqRel);
            1
        }

        unsafe extern "C" fn counting_entity(
            _entities: *mut c_void,
            _index: u32,
            _generation: u32,
        ) -> *mut c_void {
            ENTITY_CALLS.fetch_add(1, Ordering::AcqRel);
            0x100 as *mut c_void
        }

        let _lock = ONE_AT_A_TIME.lock();
        let _plugins = start_discord(&["timestamp"]);
        ENTER_CALLS.store(0, Ordering::Release);
        ENTITY_CALLS.store(0, Ordering::Release);
        install_chat_enter_orig_ptr(counting_enter as *mut c_void);

        let b = Bindings {
            entity: counting_entity,
            ..bindings()
        };

        // entity() rejects null, low-address, out-of-range, misaligned, and overflowing app + entities_off.
        for bad_app in [
            0usize,
            0x100,
            crate::ffi_guard::MAX_VALID_USER_PTR,
            (app() as usize) + 1,
        ] {
            assert!(unsafe { entity(b, bad_app, 7, 3) }.is_null());
        }
        let overflow_entities = Bindings {
            entities_off: usize::MAX,
            ..b
        };
        assert!(unsafe { entity(overflow_entities, app() as usize, 7, 3) }.is_null());
        assert_eq!(ENTITY_CALLS.load(Ordering::Acquire), 0);

        // text_in_box() rejects invalid/misaligned chat pointers and invalid message_box pointers.
        let mut misaligned_chat_buf = [0u64; std::mem::size_of::<Chat>() / 8 + 1];
        let misaligned_chat = unsafe {
            misaligned_chat_buf.as_mut_ptr().cast::<u8>().add(1) as *mut c_void
        };
        for bad_chat in [
            std::ptr::null_mut(),
            0x100 as *mut c_void,
            (crate::ffi_guard::MAX_VALID_USER_PTR & !3) as *mut c_void,
            (crate::ffi_guard::MAX_VALID_USER_PTR + 1) as *mut c_void,
            misaligned_chat,
        ] {
            assert_eq!(unsafe { text_in_box(b, bad_chat, app() as usize) }, None);
        }
        // Valid chat + app, but entity returns low-address 0x100 -> rejected before reading StaticStr.
        assert_eq!(unsafe { text_in_box(b, chat_ptr(), app() as usize) }, None);
        assert_eq!(ENTITY_CALLS.load(Ordering::Acquire), 1);

        // sunrise_chat_enter_detour rejects invalid chat and cx pointers without dereferencing
        // and still delegates safely to orig.
        let mut cx = view_context();
        let mut misaligned_cx_buf = [0u64; std::mem::size_of::<ViewContext>() / 8 + 1];
        let misaligned_cx = unsafe {
            misaligned_cx_buf.as_mut_ptr().cast::<u8>().add(1) as *mut ViewContext
        };
        for (bad_chat, bad_cx) in [
            (std::ptr::null_mut(), &mut cx as *mut ViewContext),
            (0x100 as *mut c_void, &mut cx as *mut ViewContext),
            (misaligned_chat, &mut cx as *mut ViewContext),
            (chat_ptr(), std::ptr::null_mut()),
            (chat_ptr(), 0x100 as *mut ViewContext),
            (chat_ptr(), misaligned_cx),
        ] {
            assert_eq!(
                unsafe { sunrise_chat_enter_detour(bad_chat, 0x8000 as *mut c_void, bad_cx) },
                1
            );
        }
        assert_eq!(ENTER_CALLS.load(Ordering::Acquire), 6);

        install_chat_enter_orig_ptr(discord_enter as *mut c_void);
    }

    #[test]
    fn command_detours_and_make_command_reject_invalid_and_misaligned_pointers() {
        static TYPED_CALLS: AtomicU64 = AtomicU64::new(0);
        static BY_ID_CALLS: AtomicU64 = AtomicU64::new(0);
        static SELECTED_CALLS: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn passthrough_typed(
            found: *mut FoundCommand,
            _state: *mut c_void,
            _channel_id: u64,
            _text: *const u8,
            _text_len: usize,
            _now: u64,
            _is_fixed_time: u8,
            _language: *mut c_void,
            _language_vtable: *const c_void,
        ) -> *mut FoundCommand {
            TYPED_CALLS.fetch_add(1, Ordering::AcqRel);
            found
        }

        unsafe extern "C" fn passthrough_by_id(
            command: *mut Command,
            _state: *mut c_void,
            _channel_id: u64,
            _id: *const u8,
            _id_len: usize,
            _language: *mut c_void,
            _language_vtable: *const c_void,
        ) -> *mut Command {
            BY_ID_CALLS.fetch_add(1, Ordering::AcqRel);
            command
        }

        unsafe extern "C" fn counting_selected(
            _state: *mut c_void,
            _command: *const Command,
            _source: *const u8,
            _source_len: usize,
            _section: u8,
            _list_len: u64,
            _query_len: u64,
        ) {
            SELECTED_CALLS.fetch_add(1, Ordering::AcqRel);
        }

        static BAD_OPTIONS_ADDR: AtomicU64 = AtomicU64::new(0);

        unsafe extern "C" fn builds_custom_options(
            command: *mut Command,
            _state: *mut c_void,
            _row: *const CommandRow,
            _language: *mut c_void,
            _language_vtable: *const c_void,
        ) -> *mut c_void {
            unsafe {
                (*command)[0] = 1;
                (*command)[COMMAND_OPTIONS] = BAD_OPTIONS_ADDR.load(Ordering::Acquire);
            }
            command as *mut c_void
        }

        let _lock = ONE_AT_A_TIME.lock();
        let plugins = start_discord(&[]);
        let mut rules = command("rules", "Has choices");
        rules.options.push(CommandOption {
            name: "what".to_owned(),
            option_type: CommandOptionType::String,
            choices: vec![CommandChoice {
                name: "Add".to_owned(),
                value: CommandChoiceValue::String("add".to_owned()),
            }],
            ..rules.options[0].clone()
        });
        plugins.commands.lock().push(rules);

        let plain = command_row(&command("me", "Discord's"), 1);
        TABLES.lock().clear();
        list(&[plain]);

        TYPED_CALLS.store(0, Ordering::Release);
        BY_ID_CALLS.store(0, Ordering::Release);
        SELECTED_CALLS.store(0, Ordering::Release);
        install_typed_command_orig_ptr(passthrough_typed as *mut c_void);
        install_command_by_id_orig_ptr(passthrough_by_id as *mut c_void);
        install_command_selected_orig_ptr(counting_selected as *mut c_void);

        let nobody = std::ptr::null_mut();
        let mut misaligned_found_buf = [0u64; std::mem::size_of::<FoundCommand>() / 8 + 1];
        let misaligned_found = unsafe {
            misaligned_found_buf.as_mut_ptr().cast::<u8>().add(1) as *mut FoundCommand
        };
        let near_max_found = (crate::ffi_guard::MAX_VALID_USER_PTR & !7) as *mut FoundCommand;

        for bad_found in [
            std::ptr::null_mut(),
            0x100 as *mut FoundCommand,
            near_max_found,
            misaligned_found,
        ] {
            let returned = unsafe {
                sunrise_typed_command_detour(
                    bad_found,
                    nobody,
                    200,
                    b"rules".as_ptr(),
                    5,
                    0,
                    0,
                    nobody,
                    nobody,
                )
            };
            assert_eq!(returned, bad_found);
        }
        assert_eq!(TYPED_CALLS.load(Ordering::Acquire), 4);

        let mut misaligned_cmd_buf = [0u64; std::mem::size_of::<Command>() / 8 + 1];
        let misaligned_cmd =
            unsafe { misaligned_cmd_buf.as_mut_ptr().cast::<u8>().add(1) as *mut Command };
        let near_max_cmd = (crate::ffi_guard::MAX_VALID_USER_PTR & !7) as *mut Command;

        for bad_cmd in [
            std::ptr::null_mut(),
            0x100 as *mut Command,
            near_max_cmd,
            misaligned_cmd,
        ] {
            let returned = unsafe {
                sunrise_command_by_id_detour(bad_cmd, nobody, 200, b"-255".as_ptr(), 4, nobody, nobody)
            };
            assert_eq!(returned, bad_cmd);
            unsafe {
                sunrise_command_selected_detour(
                    nobody,
                    bad_cmd as *const Command,
                    b"-255".as_ptr(),
                    4,
                    255,
                    0,
                    3,
                );
            }
        }
        assert_eq!(BY_ID_CALLS.load(Ordering::Acquire), 4);
        assert_eq!(SELECTED_CALLS.load(Ordering::Acquire), 4);

        // make_command rejects invalid/misaligned command pointers, invalid/misaligned CommandOptions,
        // and invalid/misaligned/oversized/overflowing BuiltOption buffers.
        *BINDINGS.lock() = Some(Bindings {
            command_from_row: Some(builds_custom_options),
            ..bindings()
        });
        *KNOWS_CHOICES.lock() = Some(true);

        for bad_cmd in [
            std::ptr::null_mut(),
            0x100 as *mut Command,
            near_max_cmd,
            misaligned_cmd,
        ] {
            let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
            assert!(!unsafe { make_command(bad_cmd, nobody, row, nobody, nobody) });
        }

        let mut misaligned_opts_buf = [0u64; std::mem::size_of::<CommandOptions>() / 8 + 1];
        let misaligned_opts = unsafe {
            misaligned_opts_buf.as_mut_ptr().cast::<u8>().add(1) as usize
        };
        let near_max_opts = crate::ffi_guard::MAX_VALID_USER_PTR & !7;
        for bad_opts in [0usize, 0x100, near_max_opts, misaligned_opts] {
            BAD_OPTIONS_ADDR.store(bad_opts as u64, Ordering::Release);
            let mut cmd = [0; 20];
            let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
            assert!(unsafe { make_command(&mut cmd, nobody, row, nobody, nobody) });
        }

        // Valid CommandOptions header with invalid/misaligned/oversized/overflowing BuiltOption slice.
        let mut misaligned_built_buf = [0u64; std::mem::size_of::<BuiltOption>() / 8 + 2];
        let misaligned_built = unsafe {
            misaligned_built_buf.as_mut_ptr().cast::<u8>().add(1) as *mut BuiltOption
        };
        let mut valid_built_buf = [0u64; (std::mem::size_of::<BuiltOption>() / 8) * 2];
        let valid_built_ptr = valid_built_buf.as_mut_ptr() as *mut BuiltOption;
        for (bad_first, bad_len) in [
            (0x100 as *mut BuiltOption, 2usize),
            ((crate::ffi_guard::MAX_VALID_USER_PTR & !7) as *mut BuiltOption, 2usize),
            (misaligned_built, 2usize),
            (valid_built_ptr, MAX_OPTIONS + 1),
            (valid_built_ptr, usize::MAX),
        ] {
            let mut options = CommandOptions {
                counts: [1, 1],
                capacity: bad_len,
                first: bad_first,
                len: bad_len,
            };
            BAD_OPTIONS_ADDR.store((&raw mut options) as usize as u64, Ordering::Release);
            let mut cmd = [0; 20];
            let row = find_plugin_row(|row| unsafe { row.name.as_str() } == Some("rules"));
            assert!(unsafe { make_command(&mut cmd, nobody, row, nobody, nobody) });
        }

        *KNOWS_CHOICES.lock() = None;
        TABLES.lock().clear();
        ORIG_TYPED_COMMAND.store(std::ptr::null_mut(), Ordering::Release);
        ORIG_COMMAND_BY_ID.store(std::ptr::null_mut(), Ordering::Release);
        ORIG_COMMAND_SELECTED.store(std::ptr::null_mut(), Ordering::Release);
    }
}
