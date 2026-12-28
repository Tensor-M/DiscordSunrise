use parking_lot::Mutex;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::task::{Context, Wake, Waker};
use std::time::Duration;
use sunrise_abi::{
    LocatorTable, OFF_HTTP_CLIENT, RVA_CREATE_EMOJI, RVA_CREATE_STICKER, RVA_RUNTIME_ENTER,
    RVA_RUNTIME_LEAVE,
};

use crate::account_actions::{Account, AccountBindings, account_bindings, with_account};
use crate::ffi_guard::{
    bounded_raw_slice, checked_aligned_user_ptr, checked_atomic_usize, checked_read_at,
    checked_user_add, is_valid_user_addr, is_valid_user_ptr,
};
use crate::splicer::{PhoenixHostOps, global_materializer};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const RETRY_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RETRIES: u32 = 10;
const TIMEOUT: Duration = Duration::from_secs(60);
const RESULT_WORDS: usize = 128;
const MAX_FUTURE_SIZE: usize = 0x4000;
const MAX_FUTURE_ALIGN: usize = 4096;
const MAX_MESSAGE_LEN: usize = 1000;
const MAX_ERROR_ALLOC_CAPACITY: usize = 64 * 1024;

const EMOJI_RESULT: ResultTags = ResultTags { pending: -2i64 as u64, failed: -1i64 as u64 };
const STICKER_RESULT: ResultTags = ResultTags { pending: -1i64 as u64, failed: 2 };
const ERROR_AT: usize = 1;
const ERROR_MESSAGE_AT: usize = 2;
const MAX_CODE_TAG: u64 = 1;

const MAX_RUNTIME_KIND: usize = 1;
const MAX_RUNTIME_USERS: usize = 1 << 24;
const NOT_ENTERED: u64 = u64::MAX;

type FnCreateEmoji = unsafe fn(http: usize, server: u64, emoji: *const EmojiBody) -> BoxedFuture;
type FnCreateSticker = unsafe fn(http: usize, server: u64, form: *mut StickerForm) -> BoxedFuture;
type FnPoll = unsafe fn(out: *mut u64, future: *mut c_void, cx: *mut Context<'_>) -> *mut u64;
type FnDrop = unsafe fn(future: *mut c_void);
type FnRuntimeEnter = unsafe fn(guard: *mut RuntimeGuard, runtime: *const Runtime);
type FnRuntimeLeave = unsafe fn(guard: *mut RuntimeGuard);
type RuntimeGuard = [u64; 3];

type BoxedFuture = (usize, usize);

/// The start of what Discord keeps for an account. Its requests only work inside of it.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct Runtime {
    kind: usize,
    counters: usize,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct FutureVtable {
    drop: Option<FnDrop>,
    size: usize,
    align: usize,
    poll: FnPoll,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct DiscordString {
    capacity: usize,
    text: *const u8,
    len: usize,
}

#[repr(C)]
struct EmojiBody {
    name: DiscordString,
    image: DiscordString,
    roles: DiscordString,
    hash: DiscordString,
}

#[repr(C)]
struct StickerForm {
    name: DiscordString,
    tags: DiscordString,
    description: DiscordString,
    file_name: DiscordString,
    mime: DiscordString,
    file: DiscordString,
    hash: DiscordString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NewExpression {
    Emoji {
        name: String,
        image: String,
        hash: String,
    },
    Sticker {
        name: String,
        tags: String,
        description: String,
        file_name: String,
        mime: String,
        file: Vec<u8>,
        hash: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadError {
    Unavailable,
    TimedOut,
    Discord { code: Option<u64>, message: String },
    Failed,
}

type Done = Box<dyn FnOnce(Result<(), UploadError>) + Send>;

#[derive(Clone, Copy)]
struct Bindings {
    create_emoji: FnCreateEmoji,
    create_sticker: FnCreateSticker,
    enter: FnRuntimeEnter,
    leave: FnRuntimeLeave,
    http_off: usize,
}

#[derive(Clone, Copy)]
struct ResultTags {
    pending: u64,
    failed: u64,
}

struct Job {
    server: u64,
    expression: NewExpression,
    done: Done,
}

struct Upload {
    bindings: Bindings,
    runtime: Runtime,
    future: BoxedFuture,
    tags: ResultTags,
    client: usize,
    waker: Arc<UploadWaker>,
    done: Done,
    _body: Option<Box<(EmojiBody, NewExpression)>>,
}

struct UploadWaker {
    id: u64,
    is_queued: AtomicBool,
}

static BINDINGS: Mutex<Option<Bindings>> = Mutex::new(None);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    static UPLOADS: RefCell<HashMap<u64, Upload>> = RefCell::new(HashMap::new());
}

impl Wake for UploadWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if self.is_queued.swap(true, Ordering::AcqRel) {
            return;
        }
        let id = self.id;
        let is_posted =
            subclassed_hwnd().is_some_and(|hwnd| post_ui_thread_task(hwnd, move |_| go_on(id)));
        if !is_posted {
            self.is_queued.store(false, Ordering::Release);
        }
    }
}

impl DiscordString {
    const EMPTY: Self = Self {
        capacity: 0,
        text: std::ptr::dangling(),
        len: 0,
    };

    fn borrowed(bytes: &[u8]) -> Self {
        Self {
            capacity: bytes.len(),
            text: bytes.as_ptr(),
            len: bytes.len(),
        }
    }

    fn owned(host: &dyn PhoenixHostOps, bytes: &[u8]) -> Option<Self> {
        if bytes.is_empty() {
            return Some(Self::EMPTY);
        }
        let text = host.tracking_alloc(bytes.len(), 1);
        if text.is_null() {
            return None;
        }
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), text, bytes.len()) };
        Some(Self {
            capacity: bytes.len(),
            text,
            len: bytes.len(),
        })
    }

    /// Releases a host-allocated `DiscordString` buffer if its pointer and
    /// capacity describe a valid non-empty user-mode span.
    ///
    /// # Safety
    /// Caller must own the allocation at `self.text` with capacity `self.capacity`
    /// and alignment `1` allocated from `host`.
    unsafe fn dealloc_owned(self, host: &dyn PhoenixHostOps) {
        if self.capacity > 0
            && is_valid_user_ptr(self.text)
            && checked_user_add(self.text as usize, self.capacity - 1).is_some()
        {
            host.tracking_dealloc(self.text as *mut u8, self.capacity, 1);
        }
    }
}

/// Stack-allocated RAII guard that always calls `bindings.leave` when exiting
/// `inside()`, including during a panic unwind.
struct EnteredRuntimeGuard {
    leave: FnRuntimeLeave,
    guard: RuntimeGuard,
}

impl Drop for EnteredRuntimeGuard {
    fn drop(&mut self) {
        unsafe { (self.leave)(&mut self.guard) };
    }
}

/// Rollback guard for `StickerForm`'s up to seven `DiscordString::owned`
/// host allocations. Releases all earlier buffers on drop if a subsequent
/// allocation fails, and is disarmed once ownership transfers to Discord.
struct StickerFormRollback<'a> {
    host: &'a dyn PhoenixHostOps,
    allocated: [Option<DiscordString>; 7],
    count: usize,
    disarmed: bool,
}

impl<'a> StickerFormRollback<'a> {
    fn new(host: &'a dyn PhoenixHostOps) -> Self {
        Self {
            host,
            allocated: [None; 7],
            count: 0,
            disarmed: false,
        }
    }

    fn alloc(&mut self, bytes: &[u8]) -> Option<DiscordString> {
        let string = DiscordString::owned(self.host, bytes)?;
        if string.capacity > 0 {
            self.allocated[self.count] = Some(string);
            self.count += 1;
        }
        Some(string)
    }

    fn disarm(&mut self) {
        self.disarmed = true;
    }
}

impl Drop for StickerFormRollback<'_> {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        for slot in &mut self.allocated[..self.count] {
            if let Some(string) = slot.take() {
                unsafe { string.dealloc_owned(self.host) };
            }
        }
    }
}

pub fn install_expression_upload_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) -> bool {
    let function = |key: &str| {
        let rva = locators.rva(key).filter(|rva| *rva > 0)?;
        wrap(module_base.saturating_add(rva as usize))
    };
    let find = || {
        let create_emoji = function(RVA_CREATE_EMOJI)?;
        let create_sticker = function(RVA_CREATE_STICKER)?;
        let enter = function(RVA_RUNTIME_ENTER)?;
        let leave = function(RVA_RUNTIME_LEAVE)?;
        Some(unsafe {
            Bindings {
                create_emoji: std::mem::transmute::<usize, FnCreateEmoji>(create_emoji),
                create_sticker: std::mem::transmute::<usize, FnCreateSticker>(create_sticker),
                enter: std::mem::transmute::<usize, FnRuntimeEnter>(enter),
                leave: std::mem::transmute::<usize, FnRuntimeLeave>(leave),
                http_off: locators.offset(OFF_HTTP_CLIENT)?,
            }
        })
    };
    let bindings = find();
    let is_found = bindings.is_some();
    *BINDINGS.lock() = bindings;
    is_found
}

pub fn can_upload_expressions() -> bool {
    BINDINGS.lock().is_some() && account_bindings().is_some()
}

pub fn upload_expression(
    server: u64,
    expression: NewExpression,
    done: impl FnOnce(Result<(), UploadError>) + Send + 'static,
) -> bool {
    let (Some(bindings), Some(account), Some(hwnd)) =
        (*BINDINGS.lock(), account_bindings(), subclassed_hwnd())
    else {
        return false;
    };
    let job = Job {
        server,
        expression,
        done: Box::new(done),
    };
    post_ui_thread_task(hwnd, move |_| start_or_retry(bindings, account, job, MAX_RETRIES))
}

enum AccountLookup {
    Retry,
    Unavailable,
    Ready(usize, Runtime),
}

unsafe fn acquire_account_handles(account: Account) -> Option<(usize, Runtime)> {
    let runtime = unsafe { read_runtime(account.record) }?;
    let client_counter = unsafe { checked_atomic_usize(account.client) }?;
    let runtime_counter = unsafe { checked_atomic_usize(runtime.counters) }?;
    client_counter.fetch_add(1, Ordering::Relaxed);
    runtime_counter.fetch_add(1, Ordering::Relaxed);
    Some((account.client, runtime))
}

fn start_or_retry(bindings: Bindings, account: AccountBindings, job: Job, retries: u32) {
    let mut lookup = AccountLookup::Retry;
    let was_free = with_account(account, |account, _window, _app| {
        if let Some(account) = account {
            lookup = match unsafe { acquire_account_handles(account) } {
                Some((client, runtime)) => AccountLookup::Ready(client, runtime),
                None => AccountLookup::Unavailable,
            };
        }
    });
    match lookup {
        AccountLookup::Ready(client, runtime) => return start(bindings, client, runtime, job),
        AccountLookup::Unavailable => {
            tracing::warn!("Discord keeps its accounts in another way than expected");
            return (job.done)(Err(UploadError::Unavailable));
        }
        AccountLookup::Retry => {}
    }
    match subclassed_hwnd().filter(|_| !was_free && retries > 0) {
        Some(hwnd) => {
            post_ui_thread_task_after(hwnd, RETRY_INTERVAL, move |_| {
                start_or_retry(bindings, account, job, retries - 1);
            });
        }
        None => (job.done)(Err(UploadError::Unavailable)),
    }
}

unsafe fn read_runtime(account: usize) -> Option<Runtime> {
    unsafe {
        let runtime = checked_read_at::<Runtime>(account, 0)?;
        checked_aligned_user_ptr::<AtomicUsize>(runtime.counters)?;
        let users = checked_read_at::<[usize; 2]>(runtime.counters, 0)?;
        let is_counted = users.iter().all(|count| (1..MAX_RUNTIME_USERS).contains(count));
        (runtime.kind <= MAX_RUNTIME_KIND && is_counted).then_some(runtime)
    }
}

fn inside<T>(bindings: Bindings, runtime: &Runtime, run: impl FnOnce() -> T) -> Option<T> {
    let mut guard = [NOT_ENTERED; 3];
    unsafe { (bindings.enter)(&mut guard, runtime) };
    if guard[0] == NOT_ENTERED {
        return None;
    }
    let _entered = EnteredRuntimeGuard {
        leave: bindings.leave,
        guard,
    };
    Some(run())
}

fn resolve_http_addr(client: usize, http_off: usize) -> Option<usize> {
    checked_aligned_user_ptr::<AtomicUsize>(client)?;
    checked_user_add(client, http_off)
}

fn start(bindings: Bindings, client: usize, runtime: Runtime, job: Job) {
    let Some(http) = checked_aligned_user_ptr::<AtomicUsize>(runtime.counters)
        .and_then(|_| resolve_http_addr(client, bindings.http_off))
    else {
        release(client);
        release(runtime.counters);
        return (job.done)(Err(UploadError::Unavailable));
    };
    let created = global_materializer().and_then(|materializer| {
        let host = materializer.host().as_ref();
        inside(bindings, &runtime, || unsafe {
            create(host, bindings, http, job.server, job.expression)
        })?
    });
    let Some((future, tags, body)) = created else {
        release(client);
        release(runtime.counters);
        return (job.done)(Err(UploadError::Unavailable));
    };
    let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let upload = Upload {
        bindings,
        runtime,
        future,
        tags,
        client,
        waker: Arc::new(UploadWaker {
            id,
            is_queued: AtomicBool::new(false),
        }),
        done: job.done,
        _body: body,
    };
    UPLOADS.with_borrow_mut(|uploads| uploads.insert(id, upload));
    if let Some(hwnd) = subclassed_hwnd() {
        post_ui_thread_task_after(hwnd, TIMEOUT, move |_| {
            if let Some(upload) = take(id) {
                finish(upload, Err(UploadError::TimedOut));
            }
        });
    }
    go_on(id);
}

type Created = (BoxedFuture, ResultTags, Option<Box<(EmojiBody, NewExpression)>>);

/// Validates a host-returned `(future, vtable)` fat pointer before any
/// dereference, poll, drop, or deallocation.
///
/// Reads the four raw `usize` words of `FutureVtable` first so a corrupted null
/// `poll` slot never produces an invalid Rust `fn` pointer.
unsafe fn validate_boxed_future((future, vtable): BoxedFuture) -> Option<FutureVtable> {
    checked_aligned_user_ptr::<FutureVtable>(vtable)?;
    let [drop_addr, size, align, poll_addr] = unsafe { checked_read_at::<[usize; 4]>(vtable, 0) }?;
    if align == 0 || !align.is_power_of_two() || align > MAX_FUTURE_ALIGN {
        return None;
    }
    if size > MAX_FUTURE_SIZE || size % align != 0 {
        return None;
    }
    if !is_valid_user_addr(poll_addr) {
        return None;
    }
    if drop_addr != 0 && !is_valid_user_addr(drop_addr) {
        return None;
    }
    if future == 0 || future % align != 0 {
        return None;
    }
    if size > 0 {
        checked_user_add(future, size - 1)?;
    }
    let drop = if drop_addr == 0 {
        None
    } else {
        Some(unsafe { std::mem::transmute::<usize, FnDrop>(drop_addr) })
    };
    let poll = unsafe { std::mem::transmute::<usize, FnPoll>(poll_addr) };
    Some(FutureVtable {
        drop,
        size,
        align,
        poll,
    })
}

unsafe fn create(
    host: &dyn PhoenixHostOps,
    bindings: Bindings,
    http: usize,
    server: u64,
    expression: NewExpression,
) -> Option<Created> {
    match &expression {
        NewExpression::Emoji { name, image, hash } => {
            let body = EmojiBody {
                name: DiscordString::borrowed(name.as_bytes()),
                image: DiscordString::borrowed(image.as_bytes()),
                roles: DiscordString::EMPTY,
                hash: DiscordString::borrowed(hash.as_bytes()),
            };
            // Discord reads the body later, so its texts stay with it.
            let body = Box::new((body, expression));
            let future = unsafe { (bindings.create_emoji)(http, server, &body.0) };
            unsafe { validate_boxed_future(future) }?;
            Some((future, EMOJI_RESULT, Some(body)))
        }
        NewExpression::Sticker { name, tags, description, file_name, mime, file, hash } => {
            let mut rollback = StickerFormRollback::new(host);
            let mut form = StickerForm {
                name: rollback.alloc(name.as_bytes())?,
                tags: rollback.alloc(tags.as_bytes())?,
                description: rollback.alloc(description.as_bytes())?,
                file_name: rollback.alloc(file_name.as_bytes())?,
                mime: rollback.alloc(mime.as_bytes())?,
                file: rollback.alloc(file)?,
                hash: rollback.alloc(hash.as_bytes())?,
            };
            // Ownership of all allocated buffers transfers to Discord when
            // `bindings.create_sticker` is invoked.
            rollback.disarm();
            let future = unsafe { (bindings.create_sticker)(http, server, &mut form) };
            unsafe { validate_boxed_future(future) }?;
            Some((future, STICKER_RESULT, None))
        }
    }
}

fn take(id: u64) -> Option<Upload> {
    UPLOADS.with_borrow_mut(|uploads| uploads.remove(&id))
}

fn go_on(id: u64) {
    let Some(upload) = take(id) else {
        return;
    };
    upload.waker.is_queued.store(false, Ordering::Release);
    let polled = inside(upload.bindings, &upload.runtime, || unsafe { poll(&upload) });
    match polled.unwrap_or(Some(Err(UploadError::Failed))) {
        Some(result) => finish(upload, result),
        None => {
            UPLOADS.with_borrow_mut(|uploads| uploads.insert(id, upload));
        }
    }
}

/// Isolated Rust-ABI boundary for polling a Discord `Pin<Box<dyn Future>>`.
///
/// # ABI Assumption
/// `std::task::Context<'_>` is not `#[repr(C)]`. Passing `&mut Context<'_>` to
/// Discord's `FnPoll` relies on Sunrise and the host Discord binary agreeing on
/// the Rust stdlib layout of `Context<'_>` (and `Waker`). Compile-time layout
/// assertions below guard the pointer-width alignment and minimum size
/// invariants; replacing this Rust-ABI poll contract with a host-side task
/// spawner is intentionally out of scope here.
///
/// # Safety
/// `vtable` and `future` must have been validated by [`validate_boxed_future`],
/// `out` must be writable for `RESULT_WORDS` `u64` words, and the caller must
/// be inside Discord's Tokio runtime context.
#[inline]
unsafe fn poll_raw_future(
    vtable: FutureVtable,
    future: usize,
    out: &mut [u64; RESULT_WORDS],
    cx: &mut Context<'_>,
) {
    unsafe { (vtable.poll)(out.as_mut_ptr(), future as *mut c_void, cx) };
}

unsafe fn poll(upload: &Upload) -> Option<Result<(), UploadError>> {
    let materializer = global_materializer();
    let host = materializer.as_deref().map(|m| m.host().as_ref());
    unsafe { poll_with_host(upload, host) }
}

unsafe fn poll_with_host(
    upload: &Upload,
    host: Option<&dyn PhoenixHostOps>,
) -> Option<Result<(), UploadError>> {
    let Some(vtable) = (unsafe { validate_boxed_future(upload.future) }) else {
        tracing::warn!("expression upload future or vtable failed validation during poll");
        return Some(Err(UploadError::Failed));
    };
    let waker = Waker::from(upload.waker.clone());
    let mut cx = Context::from_waker(&waker);
    let mut out = [0u64; RESULT_WORDS];
    let (future, _) = upload.future;
    unsafe {
        poll_raw_future(vtable, future, &mut out, &mut cx);
        match out[0] {
            tag if tag == upload.tags.pending => None,
            tag if tag == upload.tags.failed => Some(Err(read_error(&out[ERROR_AT..], host))),
            _ => Some(Ok(())),
        }
    }
}

unsafe fn read_error(error: &[u64], host: Option<&dyn PhoenixHostOps>) -> UploadError {
    if error.is_empty() || error[0] > MAX_CODE_TAG {
        tracing::warn!(kind = error.first().copied(), "Discord could not send an upload");
        return UploadError::Failed;
    }
    let discord_string = error
        .get(ERROR_MESSAGE_AT..)
        .and_then(|slice| unsafe { checked_read_at::<DiscordString>(slice.as_ptr() as usize, 0) });
    let message = discord_string
        .and_then(|message| unsafe { bounded_raw_slice(message.text, message.len, MAX_MESSAGE_LEN) })
        .and_then(|message| std::str::from_utf8(message).ok())
        .unwrap_or_default()
        .to_owned();
    if let (Some(host), Some(message_buf)) = (host, discord_string)
        && message_buf.capacity > 0
        && message_buf.len <= message_buf.capacity
        && message_buf.capacity <= MAX_ERROR_ALLOC_CAPACITY
    {
        unsafe { message_buf.dealloc_owned(host) };
    }
    UploadError::Discord {
        code: (error[0] == MAX_CODE_TAG).then_some(error[1]),
        message,
    }
}

fn finish(upload: Upload, result: Result<(), UploadError>) {
    let drop = || unsafe { drop_future(upload.future) };
    let _ = inside(upload.bindings, &upload.runtime, drop);
    release(upload.client);
    release(upload.runtime.counters);
    (upload.done)(result);
}

unsafe fn drop_future(boxed: BoxedFuture) {
    let Some(materializer) = global_materializer() else {
        return;
    };
    unsafe { drop_future_with_host(materializer.host().as_ref(), boxed) };
}

unsafe fn drop_future_with_host(host: &dyn PhoenixHostOps, boxed: BoxedFuture) {
    let Some(vtable) = (unsafe { validate_boxed_future(boxed) }) else {
        tracing::warn!("expression upload future or vtable failed validation during drop");
        return;
    };
    let (future, _) = boxed;
    if let Some(drop_fn) = vtable.drop {
        unsafe { drop_fn(future as *mut c_void) };
    }
    if (1..=MAX_FUTURE_SIZE).contains(&vtable.size)
        && vtable.align.is_power_of_two()
        && vtable.align <= MAX_FUTURE_ALIGN
    {
        host.tracking_dealloc(future as *mut u8, vtable.size, vtable.align);
    }
}

fn release(counters: usize) {
    let Some(strong) = (unsafe { checked_atomic_usize(counters) }) else {
        return;
    };
    // The last one would have to free it, so that one is kept.
    let _ = strong.try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
        (count > 1).then(|| count - 1)
    });
}

const _: () = assert!(std::mem::size_of::<Runtime>() == 2 * std::mem::size_of::<usize>());
const _: () = assert!(std::mem::size_of::<FutureVtable>() == 4 * std::mem::size_of::<usize>());
const _: () = assert!(std::mem::align_of::<FutureVtable>() == std::mem::align_of::<usize>());
const _: () = assert!(std::mem::size_of::<DiscordString>() == 3 * std::mem::size_of::<usize>());
const _: () = assert!(std::mem::size_of::<EmojiBody>() == 0x60);
const _: () = assert!(std::mem::size_of::<StickerForm>() == 0xA8);
// Explicit layout assertions for the Rust-ABI `FnPoll` `Context<'_>` boundary.
const _: () = assert!(std::mem::align_of::<Context<'_>>() == std::mem::align_of::<*const ()>());
const _: () = assert!(std::mem::size_of::<Context<'_>>() >= std::mem::size_of::<*const Waker>());
const _: () = assert!(std::mem::size_of::<*mut Context<'_>>() == std::mem::size_of::<usize>());

#[cfg(test)]
mod tests {
    use super::*;
    use crate::splicer::SimulatedPhoenixHostOps;
    use std::cell::Cell;

    const HTTP_OFF: usize = 8;
    const SERVER: u64 = 1_300_000_000_000_000_001;

    thread_local! {
        static SENT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
        static ANSWER: Cell<[u64; 6]> = const { Cell::new([0; 6]) };
        static DROPS: Cell<u32> = const { Cell::new(0) };
        static IS_INSIDE: Cell<bool> = const { Cell::new(false) };
    }

    fn text(string: &DiscordString) -> &str {
        let bytes = unsafe { std::slice::from_raw_parts(string.text, string.len) };
        std::str::from_utf8(bytes).unwrap()
    }

    unsafe fn enter(guard: *mut RuntimeGuard, runtime: *const Runtime) {
        assert!(!IS_INSIDE.replace(true));
        unsafe { guard.write([2, (*runtime).kind as u64, 1]) };
    }

    unsafe fn leave(guard: *mut RuntimeGuard) {
        assert!(IS_INSIDE.replace(false));
        assert_eq!(unsafe { guard.read() }, [2, 1, 1]);
    }

    unsafe fn poll_answer(out: *mut u64, _: *mut c_void, _: *mut Context<'_>) -> *mut u64 {
        assert!(IS_INSIDE.get());
        unsafe { out.cast::<[u64; 6]>().write(ANSWER.get()) };
        out
    }

    unsafe fn count_drop(_: *mut c_void) {
        DROPS.set(DROPS.get() + 1);
    }

    static VTABLE: FutureVtable = FutureVtable {
        drop: Some(count_drop),
        size: 0,
        align: 8,
        poll: poll_answer,
    };

    fn future() -> BoxedFuture {
        (8, &raw const VTABLE as usize)
    }

    unsafe fn create_emoji(http: usize, server: u64, emoji: *const EmojiBody) -> BoxedFuture {
        let emoji = unsafe { &*emoji };
        let sent = [&emoji.name, &emoji.image, &emoji.roles, &emoji.hash].map(text).join("|");
        SENT.with_borrow_mut(|all| all.push(format!("{http} {server} {sent}")));
        future()
    }

    unsafe fn create_sticker(http: usize, server: u64, form: *mut StickerForm) -> BoxedFuture {
        let form = unsafe { &*form };
        let fields = [
            &form.name, &form.tags, &form.description, &form.file_name, &form.mime, &form.file,
            &form.hash,
        ];
        let sent = fields.map(text).join("|");
        SENT.with_borrow_mut(|all| all.push(format!("{http} {server} {sent}")));
        future()
    }

    fn emoji() -> NewExpression {
        NewExpression::Emoji {
            name: "wave".to_owned(),
            image: "data:image/png;base64,AA==".to_owned(),
            hash: "93b885adfe0da089cdf634904fd59f71".to_owned(),
        }
    }

    fn run(expression: NewExpression, answer: [u64; 6]) -> Option<Result<(), UploadError>> {
        let host = SimulatedPhoenixHostOps::new(64);
        let bindings =
            Bindings { create_emoji, create_sticker, enter, leave, http_off: HTTP_OFF };
        let runtime = Runtime { kind: 1, counters: 0 };
        ANSWER.set(answer);
        let created = unsafe { create(&host, bindings, 4096 + HTTP_OFF, SERVER, expression) };
        let (future, tags, body) = created.unwrap();
        let waker = UploadWaker { id: 0, is_queued: AtomicBool::new(false) };
        let upload = Upload {
            bindings,
            runtime,
            future,
            tags,
            client: 0,
            waker: Arc::new(waker),
            done: Box::new(|_| ()),
            _body: body,
        };
        let polled = inside(bindings, &runtime, || unsafe { poll(&upload) });
        assert!(!IS_INSIDE.get());
        polled.unwrap()
    }

    #[test]
    fn an_emoji_is_sent_the_way_discord_does_it() {
        assert_eq!(run(emoji(), [4, 0, 0, 0, 0, 0]), Some(Ok(())));
        assert_eq!(run(emoji(), [EMOJI_RESULT.pending, 0, 0, 0, 0, 0]), None);
        let sent = "4104 1300000000000000001 \
            wave|data:image/png;base64,AA==||93b885adfe0da089cdf634904fd59f71";
        assert_eq!(SENT.take(), [sent, sent]);
    }

    #[test]
    fn a_sticker_is_sent_with_its_file() {
        let sticker = NewExpression::Sticker {
            name: "Wave".to_owned(),
            tags: "wave".to_owned(),
            description: String::new(),
            file_name: "wave.png".to_owned(),
            mime: "image/png".to_owned(),
            file: b"file".to_vec(),
            hash: "8c7dd922ad47494fc02c388e12c00eac".to_owned(),
        };
        assert_eq!(run(sticker.clone(), [0, 0, 0, 0, 0, 0]), Some(Ok(())));
        assert_eq!(run(sticker, [STICKER_RESULT.pending, 0, 0, 0, 0, 0]), None);
        let sent = "4104 1300000000000000001 \
            Wave|wave||wave.png|image/png|file|8c7dd922ad47494fc02c388e12c00eac";
        assert_eq!(SENT.take(), [sent, sent]);
    }

    #[test]
    fn discords_own_words_are_kept_when_it_says_no() {
        let message = "Maximum number of emojis reached (50)";
        let (at, len) = (message.as_ptr() as u64, message.len() as u64);
        let failed = EMOJI_RESULT.failed;
        let error = |code: Option<u64>| {
            Some(Err(UploadError::Discord { code, message: message.to_owned() }))
        };
        assert_eq!(run(emoji(), [failed, 1, 30008, len, at, len]), error(Some(30008)));
        assert_eq!(run(emoji(), [failed, 0, 0, len, at, len]), error(None));
        assert_eq!(run(emoji(), [failed, 9, 0, 0, 0, 0]), Some(Err(UploadError::Failed)));
    }

    #[test]
    fn the_client_is_given_back_but_never_freed() {
        let count = AtomicUsize::new(3);
        let client = &raw const count as usize;
        for left in [2, 1, 1] {
            release(client);
            assert_eq!(count.load(Ordering::Acquire), left);
        }
    }

    #[test]
    fn an_account_without_a_runtime_is_not_used() {
        let counters = [3usize, 1];
        let account = |kind: usize, counters: usize| {
            let record = [kind, counters];
            unsafe { read_runtime(record.as_ptr() as usize) }.is_some()
        };
        let known = counters.as_ptr() as usize;
        assert!(account(0, known) && account(1, known));
        assert!(!account(2, known));
        assert!(!account(1, 0));
        assert!(!account(1, [0usize, 1].as_ptr() as usize));
    }

    #[test]
    fn it_is_off_in_a_discord_that_was_not_recognized() {
        let locators = LocatorTable::default();
        assert!(!install_expression_upload_from_locators(0x1000, &locators, Some));
        assert!(!upload_expression(SERVER, emoji(), |_| panic!("nothing ran")));
    }

    #[test]
    fn inside_runs_leave_on_panic_unwind() {
        let bindings = Bindings { create_emoji, create_sticker, enter, leave, http_off: HTTP_OFF };
        let runtime = Runtime { kind: 1, counters: 0 };
        IS_INSIDE.set(false);
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = inside(bindings, &runtime, || -> () {
                assert!(IS_INSIDE.get());
                panic!("simulated callback panic");
            });
        }));
        assert!(outcome.is_err());
        assert!(!IS_INSIDE.get(), "bindings.leave must run during panic unwind");
    }

    #[test]
    fn sticker_form_mid_allocation_failure_releases_all_earlier_buffers() {
        struct FailingHostOps<'a> {
            inner: &'a SimulatedPhoenixHostOps,
            fail_on: usize,
            allocs: AtomicUsize,
        }

        impl PhoenixHostOps for FailingHostOps<'_> {
            fn tracking_alloc(&self, size: usize, align: usize) -> *mut u8 {
                let n = self.allocs.fetch_add(1, Ordering::AcqRel);
                if n == self.fail_on {
                    return std::ptr::null_mut();
                }
                self.inner.tracking_alloc(size, align)
            }

            fn tracking_dealloc(&self, ptr: *mut u8, size: usize, align: usize) {
                self.inner.tracking_dealloc(ptr, size, align);
            }

            fn read_live_bytes(&self) -> i64 {
                self.inner.read_live_bytes()
            }

            fn gpui_div_new(&self, out_div: &mut [u8; crate::splicer::PHOENIX_DIV_SIZE]) {
                self.inner.gpui_div_new(out_div);
            }

            fn gpui_div_into_any(
                &self,
                div_buf: &mut [u8; crate::splicer::PHOENIX_DIV_SIZE],
            ) -> crate::splicer::PhoenixAnyElement {
                self.inner.gpui_div_into_any(div_buf)
            }

            fn gpui_style_default(&self, out_style: &mut [u8; crate::seams::STYLE_REFINEMENT_SIZE]) {
                self.inner.gpui_style_default(out_style);
            }

            fn div_children_offset(&self) -> usize {
                self.inner.div_children_offset()
            }

            fn interactivity_style_ptr_offset(&self) -> usize {
                self.inner.interactivity_style_ptr_offset()
            }

            fn release_any_element(&self, elem: crate::splicer::PhoenixAnyElement) {
                self.inner.release_any_element(elem);
            }
        }

        let sticker = NewExpression::Sticker {
            name: "Wave".to_owned(),
            tags: "wave".to_owned(),
            description: "friendly wave".to_owned(),
            file_name: "wave.png".to_owned(),
            mime: "image/png".to_owned(),
            file: b"file-bytes".to_vec(),
            hash: "8c7dd922ad47494fc02c388e12c00eac".to_owned(),
        };
        let bindings = Bindings { create_emoji, create_sticker, enter, leave, http_off: HTTP_OFF };

        // Simulate failure on every allocation index 0..7 and confirm zero leaked bytes.
        for fail_on in 0..7 {
            let sim = SimulatedPhoenixHostOps::new(64);
            let failing = FailingHostOps {
                inner: &sim,
                fail_on,
                allocs: AtomicUsize::new(0),
            };
            let created = unsafe { create(&failing, bindings, 4096 + HTTP_OFF, SERVER, sticker.clone()) };
            assert!(created.is_none(), "allocation failure at index {fail_on} should fail create");
            assert_eq!(
                sim.read_live_bytes(),
                0,
                "SimulatedPhoenixHostOps must report zero leaked bytes when allocation {fail_on} fails"
            );
        }
    }

    #[test]
    fn poll_reclaims_owned_host_error_message_buffer() {
        let host = SimulatedPhoenixHostOps::new(64);
        let bindings = Bindings { create_emoji, create_sticker, enter, leave, http_off: HTTP_OFF };
        let runtime = Runtime { kind: 1, counters: 0 };
        let text = b"Maximum number of stickers reached";
        let owned = DiscordString::owned(&host, text).expect("host alloc should succeed");
        assert_eq!(host.read_live_bytes(), text.len() as i64);

        ANSWER.set([
            EMOJI_RESULT.failed,
            1,
            30039,
            owned.capacity as u64,
            owned.text as u64,
            owned.len as u64,
        ]);
        let upload = Upload {
            bindings,
            runtime,
            future: future(),
            tags: EMOJI_RESULT,
            client: 0,
            waker: Arc::new(UploadWaker { id: 0, is_queued: AtomicBool::new(false) }),
            done: Box::new(|_| ()),
            _body: None,
        };
        let polled = inside(bindings, &runtime, || unsafe { poll_with_host(&upload, Some(&host)) });
        assert_eq!(
            polled,
            Some(Some(Err(UploadError::Discord {
                code: Some(30039),
                message: "Maximum number of stickers reached".to_owned(),
            })))
        );
        assert_eq!(host.read_live_bytes(), 0, "owned error message buffer must be reclaimed");
    }

    #[test]
    fn pointer_guards_reject_invalid_client_counters_and_http_addresses() {
        use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};

        // `release` ignores null, below-min, above-max, and misaligned pointers without crashing.
        let valid_counter = AtomicUsize::new(2);
        let valid_addr = &raw const valid_counter as usize;
        for bad in [
            0,
            MIN_VALID_USER_PTR - 8,
            MAX_VALID_USER_PTR + 1,
            (MAX_VALID_USER_PTR & !7) + 8,
            valid_addr + 1,
        ] {
            release(bad);
        }
        assert_eq!(valid_counter.load(Ordering::Acquire), 2);

        // `acquire_account_handles` rejects invalid client or runtime.counters without dereferencing.
        let rt_counters = [AtomicUsize::new(2), AtomicUsize::new(1)];
        let good_record = [1usize, rt_counters.as_ptr() as usize];
        let bad_client_account = Account {
            record: good_record.as_ptr() as usize,
            client: valid_addr + 1,
            id: [1, 2],
        };
        assert!(unsafe { acquire_account_handles(bad_client_account) }.is_none());
        assert_eq!(rt_counters[0].load(Ordering::Acquire), 2);

        let misaligned_rt_record = [1usize, rt_counters.as_ptr() as usize + 1];
        let bad_rt_account = Account {
            record: misaligned_rt_record.as_ptr() as usize,
            client: valid_addr,
            id: [1, 2],
        };
        assert!(unsafe { acquire_account_handles(bad_rt_account) }.is_none());
        assert_eq!(valid_counter.load(Ordering::Acquire), 2);

        // `start` rejects null, misaligned, or overflowing client/http/counters addresses.
        let bindings = Bindings {
            create_emoji,
            create_sticker,
            enter,
            leave,
            http_off: usize::MAX,
        };
        let done_result: Arc<Mutex<Option<Result<(), UploadError>>>> = Arc::new(Mutex::new(None));
        let done_clone = done_result.clone();
        let job = Job {
            server: SERVER,
            expression: emoji(),
            done: Box::new(move |res| {
                *done_clone.lock() = Some(res);
            }),
        };
        let runtime = Runtime {
            kind: 1,
            counters: rt_counters.as_ptr() as usize,
        };
        start(bindings, valid_addr, runtime, job);
        assert_eq!(*done_result.lock(), Some(Err(UploadError::Unavailable)));
        // `release` decremented both counters from 2 -> 1 (preserving the floor of 1).
        assert_eq!(valid_counter.load(Ordering::Acquire), 1);
        assert_eq!(rt_counters[0].load(Ordering::Acquire), 1);

        // `resolve_http_addr` rejects null, misaligned, and overflowing addresses.
        assert_eq!(resolve_http_addr(0, 8), None);
        assert_eq!(resolve_http_addr(valid_addr + 1, 8), None);
        assert_eq!(resolve_http_addr(valid_addr, usize::MAX), None);
        assert_eq!(resolve_http_addr(valid_addr, 8), Some(valid_addr + 8));
    }

    #[test]
    fn poll_and_drop_future_validate_future_and_vtable_invariants() {
        use crate::ffi_guard::{MAX_VALID_USER_PTR, MIN_VALID_USER_PTR};

        let host = SimulatedPhoenixHostOps::new(64);
        let bindings = Bindings { create_emoji, create_sticker, enter, leave, http_off: HTTP_OFF };
        let runtime = Runtime { kind: 1, counters: 0 };

        // Valid non-ZST future allocated via host is dropped and deallocated cleanly.
        DROPS.set(0);
        let valid_vtable = FutureVtable {
            drop: Some(count_drop),
            size: 32,
            align: 8,
            poll: poll_answer,
        };
        let buf = host.tracking_alloc(32, 8);
        assert_eq!(host.read_live_bytes(), 32);
        unsafe { drop_future_with_host(&host, (buf as usize, &raw const valid_vtable as usize)) };
        assert_eq!(DROPS.get(), 1);
        assert_eq!(host.read_live_bytes(), 0);

        // Invalid vtable pointers (null, low, high, misaligned) rejected in poll and drop_future.
        let vtable_addr = &raw const valid_vtable as usize;
        for bad_vtable in [
            0,
            MIN_VALID_USER_PTR - 8,
            MAX_VALID_USER_PTR + 1,
            vtable_addr + 1,
        ] {
            let boxed = (MIN_VALID_USER_PTR, bad_vtable);
            assert!(unsafe { validate_boxed_future(boxed) }.is_none());
            unsafe { drop_future_with_host(&host, boxed) };
            let upload = Upload {
                bindings,
                runtime,
                future: boxed,
                tags: EMOJI_RESULT,
                client: 0,
                waker: Arc::new(UploadWaker { id: 0, is_queued: AtomicBool::new(false) }),
                done: Box::new(|_| ()),
                _body: None,
            };
            assert_eq!(
                unsafe { poll_with_host(&upload, Some(&host)) },
                Some(Err(UploadError::Failed))
            );
        }

        // Invalid vtable fields: align == 0, non-power-of-two align, oversized align,
        // oversized size, size not a multiple of align, null poll, bad drop, misaligned future.
        let dummy_buf = [0u64; 8];
        let dummy_future = dummy_buf.as_ptr() as usize;
        let poll_addr = poll_answer as *const () as usize;
        let drop_addr = count_drop as *const () as usize;

        let bad_vtables: [[usize; 4]; 8] = [
            [drop_addr, 16, 0, poll_addr],                    // align == 0
            [drop_addr, 12, 3, poll_addr],                    // non-power-of-two align
            [drop_addr, MAX_FUTURE_ALIGN * 2, MAX_FUTURE_ALIGN * 2, poll_addr], // align > MAX_FUTURE_ALIGN
            [drop_addr, MAX_FUTURE_SIZE + 8, 8, poll_addr],   // size > MAX_FUTURE_SIZE
            [drop_addr, 12, 8, poll_addr],                    // size % align != 0
            [drop_addr, 16, 8, 0],                            // null poll fn
            [0x1234, 16, 8, poll_addr],                       // invalid drop fn
            [drop_addr, 16, 8, 0x1234],                       // invalid poll fn
        ];
        DROPS.set(0);
        for raw_vt in &bad_vtables {
            let boxed = (dummy_future, raw_vt.as_ptr() as usize);
            assert!(unsafe { validate_boxed_future(boxed) }.is_none());
            unsafe { drop_future_with_host(&host, boxed) };
        }
        // Misaligned future and null future for valid vtable.
        for bad_future in [0, dummy_future + 1, MIN_VALID_USER_PTR - 8, MAX_VALID_USER_PTR & !7] {
            let boxed = (bad_future, vtable_addr);
            assert!(unsafe { validate_boxed_future(boxed) }.is_none());
            unsafe { drop_future_with_host(&host, boxed) };
        }
        assert_eq!(DROPS.get(), 0, "invalid futures/vtables must never invoke drop");
        assert_eq!(host.read_live_bytes(), 0);
    }
}
