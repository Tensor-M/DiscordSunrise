use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::atomic::{AtomicPtr, Ordering};

use memchr::memmem;
use parking_lot::RwLock;
use rustc_hash::FxHashSet;
use sunrise_abi::{LocatorTable, RVA_CACHED_CHANNEL, RVA_CACHED_SERVER, RVA_CACHED_STICKERS};

use crate::chat_commands::{decode, rdata_lea, single};
use crate::pe::PeImage;
use crate::solver::{TextXrefIndex, find_direct_callers_batch, lea_sites};

const SERVER_FIELDS: &[u8] = b"struct GuildRecord with ";
const CHANNEL_FIELDS: &[u8] = b"struct WireChannel with ";
const STICKER_FIELDS: &[u8] = b"struct Sticker with ";
const MAX_CALLS_TO_STICKER: usize = 5;
const CLOSURE_CALL_OFF: u32 = 32;
const MAX_ROW_LEN: usize = 32 * 1024 * 1024;
const SERVER_OK: i64 = -1;
const NOT_A_CHANNEL: i64 = 2;

pub enum CachedRow<'a> {
    Server { id: &'a str, json: &'a str },
    Channel { json: &'a str },
    Stickers { json: &'a str },
}

type RowCallback = Arc<dyn Fn(CachedRow<'_>) + Send + Sync>;

static ON_ROW: RwLock<Option<RowCallback>> = RwLock::new(None);
static ORIG_SERVER: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_CHANNEL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static ORIG_STICKERS: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

pub fn set_cached_row_callback(callback: impl Fn(CachedRow<'_>) + Send + Sync + 'static) {
    *ON_ROW.write() = Some(Arc::new(callback));
}

pub(crate) fn add_cached_server_locators(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    table: &mut LocatorTable,
) {
    if let Some((server, channel, rows)) = solve(pe, xref_index) {
        if let Some(stickers) = solve_stickers(pe, xref_index, server, &rows) {
            table.rvas.insert(RVA_CACHED_STICKERS.to_owned(), stickers.into());
        }
        table.rvas.insert(RVA_CACHED_SERVER.to_owned(), server.into());
        table.rvas.insert(RVA_CACHED_CHANNEL.to_owned(), channel.into());
    }
}

fn solve(pe: &PeImage, xref_index: &TextXrefIndex) -> Option<(u32, u32, FxHashSet<u32>)> {
    let [server, channel] = functions_with_strs(pe, xref_index, [SERVER_FIELDS, CHANNEL_FIELDS])?;
    let callers = find_direct_callers_batch(pe, xref_index, &[server, channel]);
    let only_caller = |rva: u32| single(callers.get(&rva)?.iter().copied());
    let (server_from_json, channel_fast_path) = (only_caller(server)?, only_caller(channel)?);

    let callers = find_direct_callers_batch(pe, xref_index, &[server_from_json, channel_fast_path]);
    let places = pointers_to(pe, callers.get(&server_from_json)?);
    let (closure, server_row) = single(places.into_iter())?;
    let closure = closure.checked_sub(CLOSURE_CALL_OFF)?;
    let loads = single(
        lea_sites(xref_index, [closure])
            .into_iter()
            .filter_map(|(site, _)| Some(pe.find_function(site)?.begin_rva)),
    )?;
    let rows: FxHashSet<u32> = decode(pe, pe.find_function(loads)?)
        .iter()
        .filter_map(|instr| pe.va_to_rva(pe.read_u64_rva(rdata_lea(pe, instr)? + CLOSURE_CALL_OFF)?))
        .collect();

    let readers = callers.get(&channel_fast_path)?;
    let callers = find_direct_callers_batch(pe, xref_index, readers);
    let reads_rows = |reader: &&u32| {
        callers.get(*reader).is_some_and(|callers| callers.iter().any(|rva| rows.contains(rva)))
    };
    let channel_from_json = single(readers.iter().filter(reads_rows))?;
    Some((server_row, *channel_from_json, rows))
}

/// A server's own row holds stickers too, but fewer calls lead there from the row with only them.
fn solve_stickers(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    server: u32,
    rows: &FxHashSet<u32>,
) -> Option<u32> {
    let [sticker] = functions_with_strs(pe, xref_index, [STICKER_FIELDS])?;
    let mut seen = FxHashSet::from_iter([sticker]);
    let mut readers = vec![sticker];
    for _ in 0..MAX_CALLS_TO_STICKER {
        let callers = find_direct_callers_batch(pe, xref_index, &readers);
        readers = callers.into_values().flatten().filter(|rva| seen.insert(*rva)).collect();
        let mut found = readers.iter().copied().filter(|rva| rows.contains(rva)).peekable();
        if found.peek().is_some() {
            return single(found).filter(|rva| *rva != server);
        }
    }
    None
}

fn functions_with_strs<const N: usize>(
    pe: &PeImage,
    xref_index: &TextXrefIndex,
    texts: [&[u8]; N],
) -> Option<[u32; N]> {
    let rdata_rva = pe.rdata.virtual_address;
    let places: Vec<(usize, u32)> = texts
        .iter()
        .enumerate()
        .flat_map(|(which, text)| {
            memmem::find_iter(pe.rdata_bytes(), text).map(move |at| (which, rdata_rva + at as u32))
        })
        .collect();
    let strs = pointers_to(pe, &places.iter().map(|(_, rva)| *rva).collect::<Vec<_>>());
    let which = |str_rva: u32| {
        let (_, text) = strs.iter().find(|(place, _)| *place == str_rva)?;
        places.iter().find(|(_, rva)| rva == text).map(|(which, _)| *which)
    };
    let mut functions = [(); N].map(|_| FxHashSet::default());
    for (site, target) in lea_sites(xref_index, strs.iter().map(|&(place, _)| place)) {
        if let (Some(which), Some(f)) = (which(target), pe.find_function(site)) {
            functions[which].insert(f.begin_rva);
        }
    }
    let mut found = [0; N];
    for (found, functions) in found.iter_mut().zip(functions) {
        *found = single(functions.into_iter())?;
    }
    Some(found)
}

fn pointers_to(pe: &PeImage, targets: &[u32]) -> Vec<(u32, u32)> {
    let target = |bytes: &[u8]| {
        let rva = pe.va_to_rva(u64::from_le_bytes(bytes.try_into().unwrap()))?;
        targets.contains(&rva).then_some(rva)
    };
    let places = pe.rdata_bytes().chunks_exact(8).enumerate();
    places
        .filter_map(|(index, bytes)| {
            Some((pe.rdata.virtual_address + index as u32 * 8, target(bytes)?))
        })
        .collect()
}

type FnServerRow = unsafe extern "C" fn(
    out: *mut i64,
    closure: *mut c_void,
    id: *const u8,
    id_len: usize,
    json: *const u8,
    json_len: usize,
) -> *mut i64;
type FnChannelFromJson =
    unsafe extern "C" fn(out: *mut i64, json: *const u8, json_len: usize) -> *mut i64;

pub fn cached_server_hook_target() -> usize {
    sunrise_cached_server_detour as *const () as usize
}

pub fn cached_channel_hook_target() -> usize {
    sunrise_cached_channel_detour as *const () as usize
}

pub fn cached_stickers_hook_target() -> usize {
    sunrise_cached_stickers_detour as *const () as usize
}

pub fn install_cached_stickers_orig(orig: usize) {
    ORIG_STICKERS.store(orig as *mut c_void, Ordering::Release);
}

pub fn install_cached_server_orig(orig: usize) {
    ORIG_SERVER.store(orig as *mut c_void, Ordering::Release);
}

pub fn install_cached_channel_orig(orig: usize) {
    ORIG_CHANNEL.store(orig as *mut c_void, Ordering::Release);
}

unsafe fn text<'a>(ptr: *const u8, len: usize) -> Option<&'a str> {
    if ptr.is_null() || len > MAX_ROW_LEN {
        return None;
    }
    std::str::from_utf8(unsafe { std::slice::from_raw_parts(ptr, len) }).ok()
}

fn tell(row: CachedRow<'_>) {
    let callback = ON_ROW.read().clone();
    if let Some(callback) = callback {
        callback(row);
    }
}

pub unsafe extern "C" fn sunrise_cached_server_detour(
    out: *mut i64,
    closure: *mut c_void,
    id: *const u8,
    id_len: usize,
    json: *const u8,
    json_len: usize,
) -> *mut i64 {
    sunrise_abi::ffi_guard!(
        "sunrise_cached_server_detour",
        {
            let orig: FnServerRow =
                unsafe { std::mem::transmute(ORIG_SERVER.load(Ordering::Acquire)) };
            let result = unsafe { orig(out, closure, id, id_len, json, json_len) };
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let is_ok = unsafe { out.read_unaligned() } == SERVER_OK;
                let row = unsafe { text(id, id_len).zip(text(json, json_len)) };
                if let (true, Some((id, json))) = (is_ok, row) {
                    tell(CachedRow::Server { id, json });
                }
            }));
            result
        },
        fallback => out
    )
}

pub unsafe extern "C" fn sunrise_cached_stickers_detour(
    out: *mut i64,
    closure: *mut c_void,
    id: *const u8,
    id_len: usize,
    json: *const u8,
    json_len: usize,
) -> *mut i64 {
    sunrise_abi::ffi_guard!(
        "sunrise_cached_stickers_detour",
        {
            let orig: FnServerRow =
                unsafe { std::mem::transmute(ORIG_STICKERS.load(Ordering::Acquire)) };
            let result = unsafe { orig(out, closure, id, id_len, json, json_len) };
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let is_ok = unsafe { out.read_unaligned() } == SERVER_OK;
                if let (true, Some(json)) = (is_ok, unsafe { text(json, json_len) }) {
                    tell(CachedRow::Stickers { json });
                }
            }));
            result
        },
        fallback => out
    )
}

pub unsafe extern "C" fn sunrise_cached_channel_detour(
    out: *mut i64,
    json: *const u8,
    json_len: usize,
) -> *mut i64 {
    sunrise_abi::ffi_guard!(
        "sunrise_cached_channel_detour",
        {
            let orig: FnChannelFromJson =
                unsafe { std::mem::transmute(ORIG_CHANNEL.load(Ordering::Acquire)) };
            let result = unsafe { orig(out, json, json_len) };
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let is_channel =
                    unsafe { out.cast::<i32>().read_unaligned() } != NOT_A_CHANNEL as i32;
                if let (true, Some(json)) = (is_channel, unsafe { text(json, json_len) }) {
                    tell(CachedRow::Channel { json });
                }
            }));
            result
        },
        fallback => out
    )
}
