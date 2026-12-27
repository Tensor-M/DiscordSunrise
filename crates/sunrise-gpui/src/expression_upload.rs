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

use crate::account_actions::{AccountBindings, account_bindings, with_account};
use crate::ffi_guard::{bounded_raw_slice, checked_read_at};
use crate::splicer::{PhoenixHostOps, global_materializer};
use crate::wndproc::{post_ui_thread_task, post_ui_thread_task_after, subclassed_hwnd};

const RETRY_INTERVAL: Duration = Duration::from_millis(20);
const MAX_RETRIES: u32 = 10;
const TIMEOUT: Duration = Duration::from_secs(60);
const RESULT_WORDS: usize = 128;
const MAX_FUTURE_SIZE: usize = 0x4000;
const MAX_MESSAGE_LEN: usize = 1000;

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

fn start_or_retry(bindings: Bindings, account: AccountBindings, job: Job, retries: u32) {
    let mut found = None;
    let was_free = with_account(account, |account, _window, _app| {
        found = account.map(|account| {
            let runtime = unsafe { read_runtime(account.record) };
            for counters in std::iter::once(account.client).chain(runtime.map(|it| it.counters)) {
                unsafe { &*(counters as *const AtomicUsize) }.fetch_add(1, Ordering::Relaxed);
            }
            (account.client, runtime)
        });
    });
    match found {
        Some((client, Some(runtime))) => return start(bindings, client, runtime, job),
        Some((client, None)) => {
            tracing::warn!("Discord keeps its accounts in another way than expected");
            release(client);
            return (job.done)(Err(UploadError::Unavailable));
        }
        None => {}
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
    let result = run();
    unsafe { (bindings.leave)(&mut guard) };
    Some(result)
}

fn start(bindings: Bindings, client: usize, runtime: Runtime, job: Job) {
    let http = client + bindings.http_off;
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
            Some((future, EMOJI_RESULT, Some(body)))
        }
        NewExpression::Sticker { name, tags, description, file_name, mime, file, hash } => {
            let own = |bytes: &[u8]| DiscordString::owned(host, bytes);
            let mut form = StickerForm {
                name: own(name.as_bytes())?,
                tags: own(tags.as_bytes())?,
                description: own(description.as_bytes())?,
                file_name: own(file_name.as_bytes())?,
                mime: own(mime.as_bytes())?,
                file: own(file)?,
                hash: own(hash.as_bytes())?,
            };
            let future = unsafe { (bindings.create_sticker)(http, server, &mut form) };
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

unsafe fn poll(upload: &Upload) -> Option<Result<(), UploadError>> {
    let waker = Waker::from(upload.waker.clone());
    let mut cx = Context::from_waker(&waker);
    let mut out = [0u64; RESULT_WORDS];
    let (future, vtable) = upload.future;
    unsafe {
        let vtable = &*(vtable as *const FutureVtable);
        (vtable.poll)(out.as_mut_ptr(), future as *mut c_void, &mut cx);
        match out[0] {
            tag if tag == upload.tags.pending => None,
            tag if tag == upload.tags.failed => Some(Err(read_error(&out[ERROR_AT..]))),
            _ => Some(Ok(())),
        }
    }
}

unsafe fn read_error(error: &[u64]) -> UploadError {
    if error[0] > MAX_CODE_TAG {
        tracing::warn!(kind = error[0], "Discord could not send an upload");
        return UploadError::Failed;
    }
    let at = error[ERROR_MESSAGE_AT..].as_ptr() as usize;
    let message = unsafe {
        checked_read_at::<DiscordString>(at, 0)
            .and_then(|message| bounded_raw_slice(message.text, message.len, MAX_MESSAGE_LEN))
            .and_then(|message| std::str::from_utf8(message).ok())
    };
    UploadError::Discord {
        code: (error[0] == MAX_CODE_TAG).then_some(error[1]),
        message: message.unwrap_or_default().to_owned(),
    }
}

fn finish(upload: Upload, result: Result<(), UploadError>) {
    let drop = || unsafe { drop_future(upload.future) };
    let _ = inside(upload.bindings, &upload.runtime, drop);
    release(upload.client);
    release(upload.runtime.counters);
    (upload.done)(result);
}

unsafe fn drop_future((future, vtable): BoxedFuture) {
    let Some(materializer) = global_materializer() else {
        return;
    };
    unsafe {
        let vtable = &*(vtable as *const FutureVtable);
        if let Some(drop) = vtable.drop {
            drop(future as *mut c_void);
        }
        if (1..=MAX_FUTURE_SIZE).contains(&vtable.size) {
            let host = materializer.host();
            host.tracking_dealloc(future as *mut u8, vtable.size, vtable.align);
        }
    }
}

fn release(counters: usize) {
    let strong = unsafe { &*(counters as *const AtomicUsize) };
    // The last one would have to free it, so that one is kept.
    let _ = strong.try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
        (count > 1).then(|| count - 1)
    });
}

const _: () = assert!(std::mem::size_of::<EmojiBody>() == 0x60);
const _: () = assert!(std::mem::size_of::<StickerForm>() == 0xA8);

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
}
