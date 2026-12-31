use std::arch::asm;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};

use sunrise_abi::{BootState, HOOK_NAME_CAP};
use windows::Win32::System::Diagnostics::Debug::{
    EXCEPTION_CONTINUE_SEARCH, RemoveVectoredExceptionHandler,
};

#[repr(C)]
struct WinExceptionRecord {
    exception_code: u32,
    exception_flags: u32,
    exception_record: *mut WinExceptionRecord,
    exception_address: *mut c_void,
    number_parameters: u32,
    _pad: u32,
    exception_information: [usize; 15],
}

#[repr(C, align(16))]
struct WinContextX64 {
    _head: [u8; 0x78],
    registers: [u64; 16],
    rip: u64,
}

const _: () = assert!(offset_of!(WinContextX64, registers) == 0x78);
const _: () = assert!(offset_of!(WinContextX64, rip) == 0xF8);

#[repr(C)]
struct WinExceptionPointers {
    exception_record: *mut WinExceptionRecord,
    context_record: *mut WinContextX64,
}

type VectoredHandlerFn = unsafe extern "system" fn(*mut WinExceptionPointers) -> i32;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn AddVectoredExceptionHandler(first: u32, handler: Option<VectoredHandlerFn>) -> *mut c_void;
}

use crate::detour::InlineDetour;
use crate::error::HooksError;
use crate::hook_list::find_hook;
use crate::pe::RuntimeFunction;
use crate::unwind::{IS_FRAGMENT, Step, UnwindInfo};

pub const STATUS_ACCESS_VIOLATION: u32 = 0xC000_0005;
pub const STATUS_STACK_BUFFER_OVERRUN: u32 = 0xC000_0409;
pub const STATUS_ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
pub const STATUS_PRIV_INSTRUCTION: u32 = 0xC000_0096;
pub const STATUS_STACK_OVERFLOW: u32 = 0xC000_00FD;

const MAX_PROLOGUE_RANGES: usize = 256;
const MAX_FRAMES: usize = 256;
const MAX_FRAGMENTS: usize = 16;
const RSP: usize = 4;
const TRAMPOLINE_LEN: usize = 128;

struct PrologueRangeEntry {
    start_va: AtomicUsize,
    end_va: AtomicUsize,
    detour_va: AtomicUsize,
    trampoline_va: AtomicUsize,
    runs_everything: AtomicBool,
    hook_id: AtomicU32,
    name: [std::sync::atomic::AtomicU8; HOOK_NAME_CAP],
}

impl PrologueRangeEntry {
    const fn empty() -> Self {
        Self {
            start_va: AtomicUsize::new(0),
            end_va: AtomicUsize::new(0),
            detour_va: AtomicUsize::new(0),
            trampoline_va: AtomicUsize::new(0),
            runs_everything: AtomicBool::new(false),
            hook_id: AtomicU32::new(0),
            name: [const { std::sync::atomic::AtomicU8::new(0) }; HOOK_NAME_CAP],
        }
    }
}

static BOOT_STATE_PTR: AtomicPtr<u8> = AtomicPtr::new(std::ptr::null_mut());
static CORE_MODULE_START: AtomicUsize = AtomicUsize::new(0);
static CORE_MODULE_END: AtomicUsize = AtomicUsize::new(0);
static HOST_MODULE_BASE: AtomicUsize = AtomicUsize::new(0);
static PROLOGUE_COUNT: AtomicUsize = AtomicUsize::new(0);
static TERMINATE_LOCAL_ON_SUNRISE_FAULT: AtomicBool = AtomicBool::new(false);
static PROLOGUE_RANGES: [PrologueRangeEntry; MAX_PROLOGUE_RANGES] =
    [const { PrologueRangeEntry::empty() }; MAX_PROLOGUE_RANGES];
static HOST: Image = Image::empty();
static CORE: Image = Image::empty();

pub fn configure_veh_context(
    boot_state_mmap: *mut u8,
    core_module_base: usize,
    core_module_size: usize,
    host_module_base: usize,
    terminate_local_on_fault: bool,
) {
    BOOT_STATE_PTR.store(boot_state_mmap, Ordering::Release);
    CORE_MODULE_START.store(core_module_base, Ordering::Release);
    CORE_MODULE_END.store(core_module_base.saturating_add(core_module_size), Ordering::Release);
    HOST_MODULE_BASE.store(host_module_base, Ordering::Release);
    TERMINATE_LOCAL_ON_SUNRISE_FAULT.store(terminate_local_on_fault, Ordering::Release);
}

pub fn reset_prologue_registry() {
    PROLOGUE_COUNT.store(0, Ordering::Release);
    for entry in &PROLOGUE_RANGES {
        entry.start_va.store(0, Ordering::Relaxed);
        entry.end_va.store(0, Ordering::Relaxed);
        entry.detour_va.store(0, Ordering::Relaxed);
        entry.trampoline_va.store(0, Ordering::Relaxed);
        entry.runs_everything.store(false, Ordering::Relaxed);
        entry.hook_id.store(0, Ordering::Relaxed);
    }
}

pub fn unregister_patched_prologue(start_va: usize) -> bool {
    if start_va == 0 {
        return false;
    }
    let mut removed = false;
    for entry in registered_hooks() {
        if entry.start_va.load(Ordering::Acquire) == start_va {
            entry.start_va.store(0, Ordering::Release);
            entry.detour_va.store(0, Ordering::Release);
            entry.trampoline_va.store(0, Ordering::Release);
            entry.end_va.store(0, Ordering::Release);
            entry.runs_everything.store(false, Ordering::Release);
            entry.hook_id.store(0, Ordering::Release);
            removed = true;
        }
    }
    removed
}

pub fn register_patched_prologue(
    start_va: usize,
    len: usize,
    hook_id: u32,
    hook_name: &str,
) -> Result<usize, HooksError> {
    let idx = PROLOGUE_COUNT.fetch_add(1, Ordering::AcqRel);
    if idx >= MAX_PROLOGUE_RANGES {
        PROLOGUE_COUNT.store(MAX_PROLOGUE_RANGES, Ordering::Release);
        tracing::warn!(hook = hook_name, "too many hooks, crashes in this one are not noticed");
        return Err(HooksError::Veh("patched prologue table full".to_owned()));
    }
    let entry = &PROLOGUE_RANGES[idx];
    let bytes = hook_name.as_bytes();
    let max_copy = HOOK_NAME_CAP - 1;
    let copy_len = bytes.len().min(max_copy);
    for (i, slot) in entry.name.iter().enumerate() {
        let b = if i < copy_len { bytes[i] } else { 0 };
        slot.store(b, Ordering::Relaxed);
    }
    entry.hook_id.store(hook_id, Ordering::Relaxed);
    entry.end_va.store(start_va.saturating_add(len), Ordering::Relaxed);
    entry.start_va.store(start_va, Ordering::Release);
    Ok(idx)
}

pub fn register_detour(detour: &InlineDetour, hook_id: u32, hook_name: &str) {
    let Ok(idx) =
        register_patched_prologue(detour.target_va(), detour.stolen_len(), hook_id, hook_name)
    else {
        return;
    };
    let entry = &PROLOGUE_RANGES[idx];
    let runs_everything = find_hook(hook_name).is_some_and(|hook| hook.runs_everything);
    entry.runs_everything.store(runs_everything, Ordering::Relaxed);
    entry.trampoline_va.store(detour.trampoline_va(), Ordering::Relaxed);
    entry.detour_va.store(detour.detour_va(), Ordering::Release);
}

pub fn is_fatal_exception_code(code: u32) -> bool {
    matches!(
        code,
        STATUS_ACCESS_VIOLATION
            | STATUS_STACK_BUFFER_OVERRUN
            | STATUS_ILLEGAL_INSTRUCTION
            | STATUS_PRIV_INSTRUCTION
            | STATUS_STACK_OVERFLOW
    )
}

pub unsafe fn attribute_fault_raw(
    boot_state_base: *mut u8,
    exception_code: u32,
    rip: u64,
    return_addr: u64,
) -> bool {
    unsafe { attribute_fault(boot_state_base, exception_code, rip, return_addr, || None) }
}

unsafe fn attribute_fault(
    boot_state_base: *mut u8,
    exception_code: u32,
    rip: u64,
    return_addr: u64,
    find_on_stack: impl FnOnce() -> Option<&'static PrologueRangeEntry>,
) -> bool {
    if boot_state_base.is_null() || !is_fatal_exception_code(exception_code) {
        return false;
    }
    let core_start = CORE_MODULE_START.load(Ordering::Acquire) as u64;
    let core_end = CORE_MODULE_END.load(Ordering::Acquire) as u64;
    let host_base = HOST_MODULE_BASE.load(Ordering::Acquire) as u64;

    let mut attributed = false;
    if let Some(entry) = match_prologue_entry(rip as usize)
        .or_else(|| match_prologue_entry(return_addr as usize))
        .or_else(find_on_stack)
    {
        unsafe {
            write_active_hook_atomic(boot_state_base, entry);
        }
        attributed = true;
    } else if core_start != 0
        && ((rip >= core_start && rip < core_end)
            || (return_addr >= core_start && return_addr < core_end))
    {
        attributed = true;
    }

    if !attributed {
        return false;
    }

    let rva = if core_start != 0 && rip >= core_start && rip < core_end {
        rip - core_start
    } else if host_base != 0 && rip >= host_base {
        rip - host_base
    } else {
        0
    };

    unsafe {
        BootState::record_fault_atomic(boot_state_base, exception_code, rip, rva);
    }
    true
}

fn registered_hooks() -> impl Iterator<Item = &'static PrologueRangeEntry> {
    let count = PROLOGUE_COUNT.load(Ordering::Acquire).min(MAX_PROLOGUE_RANGES);
    PROLOGUE_RANGES[..count].iter()
}

fn match_prologue_entry(addr: usize) -> Option<&'static PrologueRangeEntry> {
    if addr == 0 {
        return None;
    }
    for entry in registered_hooks() {
        let start = entry.start_va.load(Ordering::Acquire);
        let end = entry.end_va.load(Ordering::Relaxed);
        let trampoline = entry.trampoline_va.load(Ordering::Relaxed);
        let is_in_trampoline = trampoline != 0 && (trampoline..trampoline + TRAMPOLINE_LEN).contains(&addr);
        if start != 0 && (addr >= start && addr < end || is_in_trampoline) {
            return Some(entry);
        }
    }
    None
}

struct Image {
    base: AtomicUsize,
    size: AtomicUsize,
    functions: AtomicUsize,
    count: AtomicUsize,
}

impl Image {
    const fn empty() -> Self {
        Self {
            base: AtomicUsize::new(0),
            size: AtomicUsize::new(0),
            functions: AtomicUsize::new(0),
            count: AtomicUsize::new(0),
        }
    }

    unsafe fn read_headers(&self, base: usize) {
        if base == 0 {
            return;
        }
        let word = |at: usize| unsafe { std::ptr::read_unaligned((base + at) as *const u32) };
        let options = word(0x3C) as usize + 24;
        let size = word(options + 56);
        let (functions, len) = (word(options + 136), word(options + 140));
        if functions == 0 || functions.checked_add(len).is_none_or(|end| end > size) {
            return;
        }
        self.functions.store(base + functions as usize, Ordering::Relaxed);
        self.count.store(len as usize / size_of::<RuntimeFunction>(), Ordering::Relaxed);
        self.size.store(size as usize, Ordering::Relaxed);
        self.base.store(base, Ordering::Release);
    }

    fn rva_of(&self, va: usize) -> Option<u32> {
        let base = self.base.load(Ordering::Acquire);
        let rva = va.checked_sub(base).filter(|_| base != 0)?;
        (rva < self.size.load(Ordering::Relaxed)).then_some(rva as u32)
    }

    fn bytes(&self, rva: u32, len: usize) -> Option<&'static [u8]> {
        let end = (rva as usize).checked_add(len)?;
        let base = self.base.load(Ordering::Acquire);
        (end <= self.size.load(Ordering::Relaxed))
            .then(|| unsafe { std::slice::from_raw_parts((base + rva as usize) as *const u8, len) })
    }

    fn find_function(&self, rva: u32) -> Option<RuntimeFunction> {
        let functions = self.functions.load(Ordering::Relaxed) as *const RuntimeFunction;
        let (mut lo, mut hi) = (0, self.count.load(Ordering::Relaxed));
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let function = unsafe { functions.add(mid).read() };
            if rva < function.begin_rva {
                hi = mid;
            } else if rva >= function.end_rva {
                lo = mid + 1;
            } else {
                return Some(function);
            }
        }
        None
    }
}

fn stack_of_this_thread() -> Range<usize> {
    let (start, end): (usize, usize);
    unsafe {
        asm!("mov {}, gs:[0x10]", out(reg) start, options(nostack, pure, readonly, preserves_flags));
        asm!("mov {}, gs:[0x08]", out(reg) end, options(nostack, pure, readonly, preserves_flags));
    }
    start..end
}

struct Walk {
    rip: usize,
    registers: [u64; 16],
    stack: Range<usize>,
}

impl Walk {
    fn read(&self, at: u64) -> Option<u64> {
        let at = at as usize;
        let is_on_stack = at.is_multiple_of(8)
            && at >= self.stack.start
            && at.checked_add(8).is_some_and(|end| end <= self.stack.end);
        is_on_stack.then(|| unsafe { std::ptr::read_volatile(at as *const u64) })
    }

    fn pop(&mut self) -> Option<u64> {
        let word = self.read(self.registers[RSP])?;
        self.registers[RSP] += 8;
        Some(word)
    }

    fn return_to_caller(&mut self) -> Option<()> {
        self.rip = self.pop()? as usize;
        Some(())
    }

    fn leave_function(&mut self, image: &Image, rva: u32) -> Option<usize> {
        let mut function = image.find_function(rva)?;
        let mut done = rva - function.begin_rva;
        for _ in 0..MAX_FRAGMENTS {
            let header = image.bytes(function.unwind_rva, 4)?.first_chunk::<4>()?;
            let len = UnwindInfo::len_in_bytes(*header);
            let unwind = UnwindInfo::parse(image.bytes(function.unwind_rva, len)?)?;
            self.undo(&unwind, done)?;
            if unwind.flags & IS_FRAGMENT == 0 {
                self.return_to_caller()?;
                return Some(image.base.load(Ordering::Relaxed) + function.begin_rva as usize);
            }
            let whole = image.bytes(function.unwind_rva + len as u32, size_of::<RuntimeFunction>())?;
            function = unsafe { whole.as_ptr().cast::<RuntimeFunction>().read_unaligned() };
            done = u32::MAX;
        }
        None
    }

    fn undo(&mut self, unwind: &UnwindInfo, done: u32) -> Option<()> {
        let frame = self.registers[unwind.frame_reg as usize].wrapping_sub(unwind.frame_off.into());
        let mut saved_from = self.registers[RSP];
        for step in unwind.steps() {
            if let (at, Step::SetFrame) = step?
                && u32::from(at) <= done
            {
                saved_from = frame;
            }
        }
        for step in unwind.steps() {
            let (at, step) = step?;
            if u32::from(at) > done {
                continue;
            }
            match step {
                Step::Push(register) => self.registers[register as usize] = self.pop()?,
                Step::Grow(by) => self.registers[RSP] = self.registers[RSP].checked_add(by.into())?,
                Step::SetFrame => self.registers[RSP] = frame,
                Step::Save(register, off) => {
                    self.registers[register as usize] = self.read(saved_from.checked_add(off.into())?)?;
                }
                Step::Other => {}
            }
        }
        Some(())
    }
}

fn find_guilty_hook(mut walk: Walk) -> Option<&'static PrologueRangeEntry> {
    let mut frames_in_discord = 0;
    let mut called_by_sunrise = None;
    let mut was_in_discord = true;
    let mut knows_hook = true;
    let mut back = 0;

    let is_in = |image: &Image| image.rva_of(walk.rip).map(|rva| image.find_function(rva).is_some());
    let has_frame = is_in(&HOST).or(is_in(&CORE)).unwrap_or(false);
    if !has_frame {
        if HOST.rva_of(walk.rip).is_some() {
            called_by_sunrise = Some(0);
            frames_in_discord = 1;
        }
        walk.return_to_caller()?;
        back = 1;
    }

    for _ in 0..MAX_FRAMES {
        let at = walk.rip.checked_sub(back)?;
        back = 1;
        if let Some(rva) = HOST.rva_of(at) {
            if !knows_hook {
                return None;
            }
            called_by_sunrise = Some(walk.leave_function(&HOST, rva)?);
            frames_in_discord += 1;
            was_in_discord = true;
            continue;
        }
        let begin = walk.leave_function(&CORE, CORE.rva_of(at)?)?;
        knows_hook &= !was_in_discord;
        was_in_discord = false;
        let Some(hook) = registered_hooks().find(|hook| hook.detour_va.load(Ordering::Acquire) == begin)
        else {
            continue;
        };
        let only_wraps_it = hook.runs_everything.load(Ordering::Relaxed)
            && called_by_sunrise == Some(hook.start_va.load(Ordering::Relaxed))
            && frames_in_discord > 1;
        if !only_wraps_it {
            return Some(hook);
        }
        knows_hook = true;
    }
    None
}

unsafe fn write_active_hook_atomic(base: *mut u8, entry: &PrologueRangeEntry) {
    let active_ptr = unsafe { &*(base.add(offset_of!(BootState, active_hook_id)) as *const AtomicU32) };
    active_ptr.store(entry.hook_id.load(Ordering::Relaxed), Ordering::Release);
    let dst = unsafe { base.add(offset_of!(BootState, active_hook_name)) };
    for (i, slot) in entry.name.iter().enumerate() {
        let b = slot.load(Ordering::Relaxed);
        unsafe {
            std::ptr::write_volatile(dst.add(i), b);
        }
    }
}

unsafe extern "system" fn sunrise_veh_handler(info: *mut WinExceptionPointers) -> i32 {
    sunrise_abi::ffi_guard!(
        "sunrise_veh_handler",
        {
            if info.is_null() {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            let rec = unsafe { (*info).exception_record };
            let ctx = unsafe { (*info).context_record };
            if rec.is_null() || ctx.is_null() {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            let code = unsafe { (*rec).exception_code };
            if !is_fatal_exception_code(code) {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            let rip = unsafe { (*ctx).rip };
            let registers = unsafe { (*ctx).registers };
            let walk = Walk { rip: rip as usize, registers, stack: stack_of_this_thread() };
            let return_addr = walk.read(registers[RSP]).unwrap_or(0);
            let boot_ptr = BOOT_STATE_PTR.load(Ordering::Acquire);
            let attributed = unsafe {
                attribute_fault(boot_ptr, code, rip, return_addr, || find_guilty_hook(walk))
            };
            if attributed && TERMINATE_LOCAL_ON_SUNRISE_FAULT.load(Ordering::Acquire) {
                unsafe {
                    windows::Win32::System::Threading::TerminateProcess(
                        windows::Win32::System::Threading::GetCurrentProcess(),
                        code,
                    )
                    .ok();
                }
            }
            EXCEPTION_CONTINUE_SEARCH
        },
        fallback => EXCEPTION_CONTINUE_SEARCH
    )
}

pub struct VehGuard {
    handle: *mut c_void,
}

unsafe impl Send for VehGuard {}
unsafe impl Sync for VehGuard {}

impl VehGuard {
    pub fn install(
        boot_state_mmap: *mut u8,
        core_module_base: usize,
        core_module_size: usize,
        host_module_base: usize,
        terminate_local_on_fault: bool,
    ) -> Result<Self, HooksError> {
        configure_veh_context(
            boot_state_mmap,
            core_module_base,
            core_module_size,
            host_module_base,
            terminate_local_on_fault,
        );
        unsafe {
            HOST.read_headers(host_module_base);
            CORE.read_headers(core_module_base);
        }
        let handle = unsafe { AddVectoredExceptionHandler(1, Some(sunrise_veh_handler)) };
        if handle.is_null() {
            return Err(HooksError::Veh(
                "AddVectoredExceptionHandler returned null".to_owned(),
            ));
        }
        Ok(Self { handle })
    }
}

impl Drop for VehGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                RemoveVectoredExceptionHandler(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hook_list::HOOKS;
    use crate::iat::current_exe_module_base;
    use std::hint::black_box;
    use sunrise_abi::QUARANTINE_NAME_CAP;
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::core::{s, w};

    type Compare = unsafe extern "C" fn(*const u64, *const u64) -> i32;
    type Sort = unsafe extern "C" fn(*mut u64, usize, usize, Compare);

    #[repr(C, align(16))]
    struct WholeContext([u8; 1232]);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn RtlCaptureContext(context: *mut WholeContext);
    }

    static SORT: AtomicUsize = AtomicUsize::new(0);
    static BLAMED: AtomicU32 = AtomicU32::new(0);

    fn sort(compare: Compare) {
        let sort: Sort = unsafe { std::mem::transmute(SORT.load(Ordering::Acquire)) };
        let mut numbers = [2, 1];
        unsafe { sort(numbers.as_mut_ptr(), 2, 8, compare) };
        assert!(BLAMED.load(Ordering::Acquire) != 0);
    }

    unsafe extern "C" fn crash_in_sort(_: *const u64, _: *const u64) -> i32 {
        let mut context = WholeContext([0; 1232]);
        unsafe { RtlCaptureContext(&mut context) };
        let context = unsafe { &*(&raw const context).cast::<WinContextX64>() };
        let mut walk = Walk {
            rip: context.rip as usize,
            registers: context.registers,
            stack: stack_of_this_thread(),
        };
        let rva = CORE.rva_of(walk.rip).expect("in the test");
        walk.leave_function(&CORE, rva).expect("back in sort");
        assert!(HOST.rva_of(walk.rip).is_some());
        let hook = find_guilty_hook(walk).map_or(u32::MAX, |hook| hook.hook_id.load(Ordering::Relaxed));
        BLAMED.store(hook, Ordering::Release);
        0
    }

    unsafe extern "C" fn sort_again(_: *const u64, _: *const u64) -> i32 {
        sort(crash_in_sort);
        0
    }

    unsafe extern "C" fn hook_that_sorts() {
        sort(crash_in_sort);
        assert_ne!(BLAMED.load(Ordering::Acquire), 0);
    }

    unsafe extern "C" fn hook_around_a_callback() {
        sort(sort_again);
        assert_ne!(BLAMED.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_crash_in_discord_is_blamed_on_the_hook_that_led_to_it() {
        let runtime = unsafe { GetModuleHandleW(w!("ucrtbase.dll")) }.expect("ucrtbase");
        let sort = unsafe { GetProcAddress(runtime, s!("qsort")) }.expect("qsort") as usize;
        SORT.store(sort, Ordering::Release);
        unsafe {
            HOST.read_headers(runtime.0 as usize);
            CORE.read_headers(current_exe_module_base().unwrap());
        }
        let hooks: [(unsafe extern "C" fn(), u32); 2] = [
            (hook_that_sorts, 7),
            (hook_around_a_callback, u32::MAX),
        ];
        for (hook, blamed) in hooks.map(black_box) {
            let at = register_patched_prologue(sort, 14, 7, "test").unwrap();
            PROLOGUE_RANGES[at].detour_va.store(hook as usize, Ordering::Release);
            unsafe { hook() };
            assert_eq!(BLAMED.swap(0, Ordering::AcqRel), blamed);
        }
    }

    #[test]
    fn unregister_patched_prologue_clears_matching_entry_only() {
        let addr_a = 0x1400_1000usize;
        let addr_b = 0x1400_2000usize;
        let idx_a = register_patched_prologue(addr_a, 16, 41, "hook_a").unwrap();
        let idx_b = register_patched_prologue(addr_b, 16, 42, "hook_b").unwrap();
        PROLOGUE_RANGES[idx_a].detour_va.store(0x7FF0_1000, Ordering::Release);
        PROLOGUE_RANGES[idx_a].trampoline_va.store(0x7FF1_1000, Ordering::Release);
        PROLOGUE_RANGES[idx_b].detour_va.store(0x7FF0_2000, Ordering::Release);
        PROLOGUE_RANGES[idx_b].trampoline_va.store(0x7FF1_2000, Ordering::Release);

        assert!(match_prologue_entry(addr_a + 4).is_some());
        assert!(match_prologue_entry(0x7FF1_1004).is_some());
        assert!(unregister_patched_prologue(addr_a));
        assert!(!unregister_patched_prologue(addr_a));
        assert!(!unregister_patched_prologue(0));

        assert!(match_prologue_entry(addr_a + 4).is_none());
        assert!(match_prologue_entry(0x7FF1_1004).is_none());
        assert_eq!(PROLOGUE_RANGES[idx_a].start_va.load(Ordering::Acquire), 0);
        assert_eq!(PROLOGUE_RANGES[idx_a].detour_va.load(Ordering::Acquire), 0);
        assert_eq!(PROLOGUE_RANGES[idx_a].trampoline_va.load(Ordering::Acquire), 0);

        // Sibling entry remains intact until explicitly unregistered.
        assert!(match_prologue_entry(addr_b + 4).is_some());
        assert!(match_prologue_entry(0x7FF1_2004).is_some());
        assert!(unregister_patched_prologue(addr_b));
        assert!(match_prologue_entry(addr_b + 4).is_none());
        assert!(match_prologue_entry(0x7FF1_2004).is_none());
    }

    #[test]
    fn all_hooks_fit_with_room_to_spare() {
        assert!(HOOKS.len() * 2 < MAX_PROLOGUE_RANGES);
        for (index, hook) in HOOKS.iter().enumerate() {
            assert!(hook.name.len() < QUARANTINE_NAME_CAP, "{}", hook.name);
            assert!(HOOKS[..index].iter().all(|other| other.rva != hook.rva), "{}", hook.rva);
        }
    }
}
