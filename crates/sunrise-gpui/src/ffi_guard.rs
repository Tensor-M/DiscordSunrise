//! Shared FFI boundary validation and safe memory helpers for `sunrise-gpui`.
//!
//! Centralizes user-space pointer range checks, 8-byte aligned stack copies,
//! bounded raw slice construction, non-empty host allocations, and bounded
//! UTF-16 clipboard decoding so detours do not repeat subtle FFI safety bugs.

/// Minimum plausible user-mode pointer address on 64-bit Windows.
/// Kept consistent with `crate::redraw::MIN_VALID_USER_PTR`.
pub const MIN_VALID_USER_PTR: usize = 0x10000;

/// Maximum plausible user-mode pointer address on 64-bit Windows.
/// Kept consistent with `crate::redraw::MAX_VALID_USER_PTR`.
pub const MAX_VALID_USER_PTR: usize = 0x7FFF_FFFE_FFFF;

/// Hard upper bound on UTF-16 code units scanned from Windows clipboard memory.
pub const MAX_CLIPBOARD_UTF16_UNITS: usize = 1_048_576;

/// Tag byte for a Phoenix 24-byte `SharedString` backed by a `&'static str`.
pub const PHOENIX_SHARED_STRING_STATIC_TAG: u8 = 24;

/// Tag byte for a Phoenix 24-byte `SharedString` backed by an `Arc<str>`.
pub const PHOENIX_SHARED_STRING_ARC_TAG: u8 = 25;

/// Byte offset from an `ArcInner` allocation pointer to the UTF-8 string bytes
/// (skipping strong + weak `AtomicUsize` counts on 64-bit targets).
pub const PHOENIX_SHARED_STRING_ARC_DATA_OFFSET: usize = 16;

/// Default maximum byte length accepted when decoding a Phoenix `SharedString`.
pub const MAX_PHOENIX_SHARED_STRING_LEN: usize = 4096;

/// Returns `true` if `addr` falls within the valid user-mode address range.
#[inline]
pub fn is_valid_user_addr(addr: usize) -> bool {
    (MIN_VALID_USER_PTR..=MAX_VALID_USER_PTR).contains(&addr)
}

/// Returns `true` if `ptr` falls within the valid user-mode address range.
#[inline]
pub fn is_valid_user_ptr<T>(ptr: *const T) -> bool {
    is_valid_user_addr(ptr as usize)
}

/// Validates `base`, `base + offset`, and the end of `T` within user-mode address
/// bounds before performing an unaligned read.
///
/// # Safety
/// If `base` and `base + offset` pass user-space range validation, the caller must
/// still ensure the host memory at `base + offset` is readable and valid for `T`.
pub unsafe fn checked_read_at<T: Copy>(base: usize, offset: usize) -> Option<T> {
    if !is_valid_user_addr(base) {
        return None;
    }
    let target = base.checked_add(offset)?;
    if !is_valid_user_addr(target) {
        return None;
    }
    let size = std::mem::size_of::<T>();
    if size > 0 {
        let end = target.checked_add(size - 1)?;
        if !is_valid_user_addr(end) {
            return None;
        }
    }
    Some(unsafe { std::ptr::read_unaligned(target as *const T) })
}

/// An 8-byte aligned stack buffer for copying host FFI structs before patching
/// fields and forwarding the pointer back to Discord.
#[repr(C, align(8))]
pub struct AlignedStackCopy<const N: usize>(pub [u8; N]);

impl<const N: usize> AlignedStackCopy<N> {
    /// Creates a zero-initialized 8-byte aligned stack buffer.
    #[inline]
    pub const fn zeroed() -> Self {
        Self([0u8; N])
    }

    /// Validates `src` and copies `N` bytes into an 8-byte aligned stack buffer.
    ///
    /// Returns `None` without reading memory if `src` or `src + N - 1` lies outside
    /// valid user-mode address bounds.
    ///
    /// # Safety
    /// When `src` passes user-space range validation, the caller must ensure `src`
    /// points to at least `N` readable bytes.
    pub unsafe fn copy_from_ptr(src: *const u8) -> Option<Self> {
        let start = src as usize;
        if !is_valid_user_addr(start) {
            return None;
        }
        if N > 0 {
            let end = start.checked_add(N - 1)?;
            if !is_valid_user_addr(end) {
                return None;
            }
        }
        let mut buf = Self::zeroed();
        if N > 0 {
            unsafe { std::ptr::copy_nonoverlapping(src, buf.0.as_mut_ptr(), N) };
        }
        Some(buf)
    }

    #[inline]
    pub fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    #[inline]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.0
    }
}

/// Constructs a byte slice from a raw host pointer and length after validating
/// user-mode pointer bounds, non-zero length, and `max_len`.
///
/// # Safety
/// When `ptr` and `len` pass validation, the caller must ensure the memory range
/// `[ptr, ptr + len)` is valid for reads for lifetime `'a`.
pub unsafe fn bounded_raw_slice<'a>(
    ptr: *const u8,
    len: usize,
    max_len: usize,
) -> Option<&'a [u8]> {
    if len == 0 || len > max_len || len > isize::MAX as usize {
        return None;
    }
    let start = ptr as usize;
    if !is_valid_user_addr(start) {
        return None;
    }
    let end = start.checked_add(len - 1)?;
    if !is_valid_user_addr(end) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

#[inline]
fn validate_typed_slice_bounds<T>(start: usize, len: usize, max_len: usize) -> bool {
    if len == 0 || len > max_len {
        return false;
    }
    let align = std::mem::align_of::<T>();
    if !is_valid_user_addr(start) || start % align != 0 {
        return false;
    }
    let elem_size = std::mem::size_of::<T>();
    if elem_size == 0 {
        return len <= isize::MAX as usize;
    }
    let Some(byte_len) = len.checked_mul(elem_size) else {
        return false;
    };
    if byte_len > isize::MAX as usize {
        return false;
    }
    let Some(end) = start.checked_add(byte_len - 1) else {
        return false;
    };
    is_valid_user_addr(end)
}

/// Constructs a typed slice from a raw host pointer and element count after
/// validating non-zero length, `max_len`, user-mode start and end bounds,
/// arithmetic overflow, and `std::mem::align_of::<T>()`.
///
/// # Safety
/// When `ptr` and `len` pass validation, the caller must ensure `[ptr, ptr + len)`
/// points to `len` properly initialized values of `T` valid for reads for lifetime `'a`.
pub unsafe fn bounded_typed_slice<'a, T>(
    ptr: *const T,
    len: usize,
    max_len: usize,
) -> Option<&'a [T]> {
    if !validate_typed_slice_bounds::<T>(ptr as usize, len, max_len) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// Constructs a mutable typed slice from a raw host pointer and element count after
/// validating non-zero length, `max_len`, user-mode start and end bounds,
/// arithmetic overflow, and `std::mem::align_of::<T>()`.
///
/// # Safety
/// When `ptr` and `len` pass validation, the caller must ensure `[ptr, ptr + len)`
/// points to `len` properly initialized values of `T` with exclusive access for lifetime `'a`.
pub unsafe fn bounded_typed_slice_mut<'a, T>(
    ptr: *mut T,
    len: usize,
    max_len: usize,
) -> Option<&'a mut [T]> {
    if !validate_typed_slice_bounds::<T>(ptr as usize, len, max_len) {
        return None;
    }
    Some(unsafe { std::slice::from_raw_parts_mut(ptr, len) })
}

/// Reads the raw UTF-8 byte slice of a 24-byte Phoenix `SharedString` using
/// `checked_read_at` and `bounded_raw_slice`.
///
/// Only inline tags (`1..24`), static tag (`24`), and `Arc` tag (`25`) are accepted.
/// Tag `0` (empty) and unknown/sentinel tags (`26..=255`) are rejected without
/// dereferencing pointer fields.
///
/// # Safety
/// When `ptr` passes user-space range validation, the caller must ensure the 24-byte
/// `SharedString` header and any referenced static/`Arc` byte range remain valid for
/// reads for lifetime `'a`.
pub unsafe fn read_phoenix_shared_string_bytes<'a>(
    ptr: *const u8,
    max_len: usize,
) -> Option<&'a [u8]> {
    let base = ptr as usize;
    let tag = unsafe { checked_read_at::<u8>(base, 0) }?;
    if tag < PHOENIX_SHARED_STRING_STATIC_TAG {
        let len = tag as usize;
        if len == 0 {
            return None;
        }
        let data_addr = base.checked_add(1)?;
        return unsafe {
            bounded_raw_slice(
                data_addr as *const u8,
                len,
                max_len.min((PHOENIX_SHARED_STRING_STATIC_TAG - 1) as usize),
            )
        };
    }
    if tag == PHOENIX_SHARED_STRING_STATIC_TAG {
        let str_ptr = unsafe { checked_read_at::<usize>(base, 8) }?;
        let str_len = unsafe { checked_read_at::<usize>(base, 16) }?;
        return unsafe { bounded_raw_slice(str_ptr as *const u8, str_len, max_len) };
    }
    if tag == PHOENIX_SHARED_STRING_ARC_TAG {
        let arc_ptr = unsafe { checked_read_at::<usize>(base, 8) }?;
        let str_len = unsafe { checked_read_at::<usize>(base, 16) }?;
        if !is_valid_user_addr(arc_ptr) {
            return None;
        }
        let data_addr = arc_ptr.checked_add(PHOENIX_SHARED_STRING_ARC_DATA_OFFSET)?;
        return unsafe { bounded_raw_slice(data_addr as *const u8, str_len, max_len) };
    }
    None
}

/// Reads a lifetime-bound UTF-8 `&'a str` from a 24-byte Phoenix `SharedString`.
///
/// # Safety
/// Same requirements as [`read_phoenix_shared_string_bytes`].
pub unsafe fn read_phoenix_shared_string<'a>(ptr: *const u8) -> Option<&'a str> {
    let bytes = unsafe { read_phoenix_shared_string_bytes(ptr, MAX_PHOENIX_SHARED_STRING_LEN) }?;
    std::str::from_utf8(bytes).ok()
}

/// Returns how many bytes starting at `addr` (capped at `max_len`) lie within
/// valid user-mode address bounds and committed, readable virtual memory.
///
/// On Windows, queries `VirtualQuery` to ensure pages are `MEM_COMMIT` with readable
/// protection (rejecting `PAGE_NOACCESS` and `PAGE_GUARD`) and clamps to the end of
/// the contiguous committed readable region.
pub fn committed_readable_len(addr: usize, max_len: usize) -> usize {
    if max_len == 0 || !is_valid_user_addr(addr) {
        return 0;
    }
    let user_avail = (MAX_VALID_USER_PTR - addr).saturating_add(1);
    let target_len = max_len.min(user_avail);

    #[cfg(windows)]
    {
        use std::ffi::c_void;
        use windows::Win32::System::Memory::{
            MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
            PAGE_READONLY, PAGE_READWRITE, VirtualQuery,
        };

        let mut total = 0usize;
        let mut cur = addr;
        for _ in 0..4 {
            if total >= target_len {
                break;
            }
            let mut mbi = MEMORY_BASIC_INFORMATION::default();
            let queried = unsafe {
                VirtualQuery(
                    Some(cur as *const c_void),
                    &mut mbi,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if queried == 0 || mbi.State != MEM_COMMIT {
                break;
            }
            let readable = matches!(
                mbi.Protect,
                PAGE_READONLY | PAGE_READWRITE | PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE
            );
            if !readable {
                break;
            }
            let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
            if region_end <= cur {
                break;
            }
            let avail = region_end - cur;
            let remaining = target_len - total;
            let take = avail.min(remaining);
            total += take;
            let Some(next) = cur.checked_add(take) else {
                break;
            };
            cur = next;
        }
        total
    }

    #[cfg(not(windows))]
    {
        target_len
    }
}

/// Searches an 8-byte-aligned host element allocation (up to `scan_len` bytes, clamped
/// to committed readable memory) for an inline Phoenix `SharedString` matching `expected_name`.
///
/// Reads candidate length tags and matching name bytes individually via `checked_read_at`
/// without constructing a raw `&[u8]` slice over potentially uninitialized struct padding.
///
/// # Safety
/// When `element_addr` is a valid 8-byte-aligned user pointer backed by committed readable
/// memory, the caller must ensure the memory is not concurrently deallocated or mutated.
pub unsafe fn match_inline_element_name(
    element_addr: usize,
    scan_len: usize,
    expected_name: &[u8],
) -> bool {
    if expected_name.is_empty()
        || expected_name.len() >= PHOENIX_SHARED_STRING_STATIC_TAG as usize
        || !is_valid_user_addr(element_addr)
        || element_addr % 8 != 0
    {
        return false;
    }
    let readable_len = committed_readable_len(element_addr, scan_len);
    let Some(needed) = expected_name.len().checked_add(1) else {
        return false;
    };
    if readable_len < needed {
        return false;
    }
    let mut offset = 0usize;
    while offset <= readable_len - needed {
        let Some(tag) = (unsafe { checked_read_at::<u8>(element_addr, offset) }) else {
            return false;
        };
        if tag as usize == expected_name.len() {
            let matched = expected_name.iter().enumerate().all(|(i, &expected_byte)| {
                (unsafe { checked_read_at::<u8>(element_addr, offset + 1 + i) })
                    == Some(expected_byte)
            });
            if matched {
                return true;
            }
        }
        let Some(next) = offset.checked_add(8) else {
            break;
        };
        offset = next;
    }
    false
}

/// Allocates a non-empty copy of `bytes` via `alloc` and copies `bytes` into it.
///
/// Returns `None` without invoking `alloc` when `bytes` is empty, or when `alloc`
/// returns a null pointer.
pub fn alloc_non_empty_copy<F>(bytes: &[u8], alloc: F) -> Option<(*mut u8, usize)>
where
    F: FnOnce(usize) -> *mut u8,
{
    if bytes.is_empty() {
        return None;
    }
    let len = bytes.len();
    let copy = alloc(len);
    if copy.is_null() {
        return None;
    }
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), copy, len) };
    Some((copy, len))
}

/// Decodes a UTF-16 string from a locked clipboard buffer of `byte_size` bytes,
/// stopping at the first NUL (`0`) code unit or at `(byte_size / 2).min(max_units)`.
///
/// # Safety
/// When `ptr` is non-null and `byte_size >= 2`, `ptr` must be valid for reads of
/// up to `(byte_size / 2).min(max_units)` `u16` elements (stopping at NUL).
pub unsafe fn decode_bounded_utf16_lossy(
    ptr: *const u16,
    byte_size: usize,
    max_units: usize,
) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let limit = (byte_size / std::mem::size_of::<u16>()).min(max_units);
    let mut len = 0usize;
    while len < limit {
        let unit = unsafe { std::ptr::read_unaligned(ptr.add(len)) };
        if unit == 0 {
            break;
        }
        len += 1;
    }
    if len == 0 {
        return Some(String::new());
    }
    if (ptr as usize) % std::mem::align_of::<u16>() == 0 {
        let slice = unsafe { std::slice::from_raw_parts(ptr, len) };
        Some(String::from_utf16_lossy(slice))
    } else {
        let units: Vec<u16> = (0..len)
            .map(|i| unsafe { std::ptr::read_unaligned(ptr.add(i)) })
            .collect();
        Some(String::from_utf16_lossy(&units))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn user_ptr_bounds_accept_valid_and_reject_invalid() {
        assert!(!is_valid_user_addr(0));
        assert!(!is_valid_user_addr(MIN_VALID_USER_PTR - 1));
        assert!(is_valid_user_addr(MIN_VALID_USER_PTR));
        assert!(is_valid_user_addr(MAX_VALID_USER_PTR));
        assert!(!is_valid_user_addr(MAX_VALID_USER_PTR + 1));
        assert!(!is_valid_user_addr(usize::MAX));

        assert!(!is_valid_user_ptr(std::ptr::null::<u8>()));
        assert!(!is_valid_user_ptr(0x100 as *const u8));
        let value = 42u64;
        assert!(is_valid_user_ptr(&value as *const u64));
    }

    #[test]
    fn checked_read_at_rejects_invalid_and_reads_valid() {
        #[repr(C)]
        struct Sample {
            a: u64,
            b: usize,
        }
        let sample = Sample {
            a: 0x1122_3344_5566_7788,
            b: 99,
        };
        let base = (&raw const sample) as usize;
        assert_eq!(unsafe { checked_read_at::<u64>(base, 0) }, Some(sample.a));
        assert_eq!(unsafe { checked_read_at::<usize>(base, 8) }, Some(99));

        assert_eq!(unsafe { checked_read_at::<usize>(0, 8) }, None);
        assert_eq!(
            unsafe { checked_read_at::<usize>(MIN_VALID_USER_PTR - 8, 8) },
            None
        );
        assert_eq!(
            unsafe { checked_read_at::<usize>(MAX_VALID_USER_PTR, 0) },
            None
        );
        assert_eq!(
            unsafe { checked_read_at::<usize>(base, usize::MAX) },
            None
        );
    }

    #[test]
    fn aligned_stack_copy_enforces_8_byte_alignment_and_bounds() {
        assert_eq!(std::mem::align_of::<AlignedStackCopy<0x68>>(), 8);

        // Intentionally misaligned source buffer (offset by 1 byte).
        let mut backing = [0u8; 0x69];
        for (i, byte) in backing[1..].iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(3).wrapping_add(1);
        }
        let unaligned_src = unsafe { backing.as_ptr().add(1) };
        let copy = unsafe { AlignedStackCopy::<0x68>::copy_from_ptr(unaligned_src) }
            .expect("valid user pointer should copy");
        assert_eq!(copy.as_ptr() as usize % 8, 0);
        assert_eq!(copy.0, backing[1..]);

        assert!(unsafe { AlignedStackCopy::<0x68>::copy_from_ptr(std::ptr::null()) }.is_none());
        assert!(unsafe { AlignedStackCopy::<0x68>::copy_from_ptr(0x100 as *const u8) }.is_none());
        assert!(
            unsafe { AlignedStackCopy::<0x68>::copy_from_ptr((MAX_VALID_USER_PTR - 4) as *const u8) }
                .is_none()
        );
    }

    #[test]
    fn bounded_raw_slice_rejects_invalid_and_oversized() {
        let data = b"hello sunrise";
        let ok = unsafe { bounded_raw_slice(data.as_ptr(), data.len(), 64) };
        assert_eq!(ok, Some(&data[..]));

        assert_eq!(unsafe { bounded_raw_slice(data.as_ptr(), 0, 64) }, None);
        assert_eq!(
            unsafe { bounded_raw_slice(data.as_ptr(), data.len(), data.len() - 1) },
            None
        );
        assert_eq!(unsafe { bounded_raw_slice(std::ptr::null(), 4, 64) }, None);
        assert_eq!(
            unsafe { bounded_raw_slice(0x200 as *const u8, 4, 64) },
            None
        );
        assert_eq!(
            unsafe { bounded_raw_slice((MAX_VALID_USER_PTR - 2) as *const u8, 8, 64) },
            None
        );
    }

    #[test]
    fn alloc_non_empty_copy_skips_allocator_for_empty_slice() {
        let calls = Cell::new(0usize);
        let res = alloc_non_empty_copy(&[], |_| {
            calls.set(calls.get() + 1);
            std::ptr::null_mut()
        });
        assert!(res.is_none());
        assert_eq!(calls.get(), 0);

        let null_res = alloc_non_empty_copy(b"abc", |_| {
            calls.set(calls.get() + 1);
            std::ptr::null_mut()
        });
        assert!(null_res.is_none());
        assert_eq!(calls.get(), 1);

        let mut buf = [0u8; 4];
        let ok = alloc_non_empty_copy(b"test", |size| {
            assert_eq!(size, 4);
            buf.as_mut_ptr()
        });
        assert_eq!(ok, Some((buf.as_mut_ptr(), 4)));
        assert_eq!(&buf, b"test");
    }

    #[test]
    fn decode_bounded_utf16_stops_at_allocation_limit_and_nul() {
        // Non-terminated buffer with sentinel after the GlobalSize limit.
        let non_terminated: [u16; 6] = [
            b'H' as u16,
            b'i' as u16,
            b'!' as u16,
            b'X' as u16,
            b'Y' as u16,
            b'Z' as u16,
        ];
        // GlobalSize = 6 bytes => 3 u16 code units, must stop before 'X'.
        let decoded = unsafe {
            decode_bounded_utf16_lossy(non_terminated.as_ptr(), 6, MAX_CLIPBOARD_UTF16_UNITS)
        };
        assert_eq!(decoded.as_deref(), Some("Hi!"));

        // Odd byte size (7 bytes) => 3 u16 code units.
        let decoded_odd = unsafe {
            decode_bounded_utf16_lossy(non_terminated.as_ptr(), 7, MAX_CLIPBOARD_UTF16_UNITS)
        };
        assert_eq!(decoded_odd.as_deref(), Some("Hi!"));

        // Capped by max_units when allocation is larger than max_units.
        let capped = unsafe { decode_bounded_utf16_lossy(non_terminated.as_ptr(), 12, 2) };
        assert_eq!(capped.as_deref(), Some("Hi"));

        // Stops at NUL terminator before allocation limit.
        let nul_terminated: [u16; 5] = [b'O' as u16, b'K' as u16, 0, b'!' as u16, b'!' as u16];
        let decoded_nul = unsafe {
            decode_bounded_utf16_lossy(nul_terminated.as_ptr(), 10, MAX_CLIPBOARD_UTF16_UNITS)
        };
        assert_eq!(decoded_nul.as_deref(), Some("OK"));

        // Null pointer returns None; zero/1-byte size returns empty string without reading.
        assert_eq!(
            unsafe { decode_bounded_utf16_lossy(std::ptr::null(), 10, MAX_CLIPBOARD_UTF16_UNITS) },
            None
        );
        assert_eq!(
            unsafe {
                decode_bounded_utf16_lossy(non_terminated.as_ptr(), 0, MAX_CLIPBOARD_UTF16_UNITS)
            },
            Some(String::new())
        );
        assert_eq!(
            unsafe {
                decode_bounded_utf16_lossy(non_terminated.as_ptr(), 1, MAX_CLIPBOARD_UTF16_UNITS)
            },
            Some(String::new())
        );
    }

    #[test]
    fn bounded_typed_slice_enforces_alignment_bounds_length_and_overflow() {
        let mut aligned = [10u64, 20, 30, 40];
        let slice = unsafe { bounded_typed_slice(aligned.as_ptr(), aligned.len(), 16) };
        assert_eq!(slice, Some(&aligned[..]));

        let mut_slice = unsafe { bounded_typed_slice_mut(aligned.as_mut_ptr(), 2, 16) }
            .expect("aligned mut slice should succeed");
        mut_slice[0] = 99;
        assert_eq!(aligned[0], 99);

        // Zero length and oversized length.
        assert_eq!(unsafe { bounded_typed_slice(aligned.as_ptr(), 0, 16) }, None);
        assert_eq!(
            unsafe { bounded_typed_slice_mut(aligned.as_mut_ptr(), 0, 16) },
            None
        );
        assert_eq!(
            unsafe { bounded_typed_slice(aligned.as_ptr(), 5, 4) },
            None
        );
        assert_eq!(
            unsafe { bounded_typed_slice_mut(aligned.as_mut_ptr(), 5, 4) },
            None
        );

        // Unaligned pointer for 8-byte-aligned u64.
        let unaligned_ptr = unsafe { (aligned.as_ptr() as *const u8).add(1) as *const u64 };
        assert_eq!(unsafe { bounded_typed_slice(unaligned_ptr, 1, 16) }, None);
        assert_eq!(
            unsafe { bounded_typed_slice_mut(unaligned_ptr as *mut u64, 1, 16) },
            None
        );

        // Null, below MIN_VALID_USER_PTR, and overflowing past MAX_VALID_USER_PTR.
        assert_eq!(
            unsafe { bounded_typed_slice::<u64>(std::ptr::null(), 1, 16) },
            None
        );
        assert_eq!(
            unsafe { bounded_typed_slice::<u64>(0x1000 as *const u64, 1, 16) },
            None
        );
        let near_max = (MAX_VALID_USER_PTR & !7) as *const u64;
        assert_eq!(unsafe { bounded_typed_slice(near_max, 2, 16) }, None);

        // Multiplication overflow.
        assert_eq!(
            unsafe { bounded_typed_slice(aligned.as_ptr(), usize::MAX, usize::MAX) },
            None
        );
    }

    #[test]
    fn read_phoenix_shared_string_handles_valid_variants_and_rejects_malformed_tags() {
        // Inline string (tag < 24).
        let mut inline = [0u8; 24];
        let text = b"sunrise-nav";
        inline[0] = text.len() as u8;
        inline[1..1 + text.len()].copy_from_slice(text);
        assert_eq!(
            unsafe { read_phoenix_shared_string(inline.as_ptr()) },
            Some("sunrise-nav")
        );

        // Empty inline string (tag == 0) returns None.
        let empty = [0u8; 24];
        assert_eq!(unsafe { read_phoenix_shared_string(empty.as_ptr()) }, None);

        // Static string (tag == 24).
        let static_text = b"a static phoenix shared string";
        let mut static_hdr = [0u8; 24];
        static_hdr[0] = PHOENIX_SHARED_STRING_STATIC_TAG;
        static_hdr[8..16].copy_from_slice(&(static_text.as_ptr() as usize).to_le_bytes());
        static_hdr[16..24].copy_from_slice(&static_text.len().to_le_bytes());
        assert_eq!(
            unsafe { read_phoenix_shared_string(static_hdr.as_ptr()) },
            Some("a static phoenix shared string")
        );

        // Arc string (tag == 25) with 16-byte refcount header.
        let arc_payload = b"an arc-backed phoenix shared string";
        let mut arc_buf = vec![0u8; PHOENIX_SHARED_STRING_ARC_DATA_OFFSET + arc_payload.len()];
        arc_buf[PHOENIX_SHARED_STRING_ARC_DATA_OFFSET..].copy_from_slice(arc_payload);
        let mut arc_hdr = [0u8; 24];
        arc_hdr[0] = PHOENIX_SHARED_STRING_ARC_TAG;
        arc_hdr[8..16].copy_from_slice(&(arc_buf.as_ptr() as usize).to_le_bytes());
        arc_hdr[16..24].copy_from_slice(&arc_payload.len().to_le_bytes());
        assert_eq!(
            unsafe { read_phoenix_shared_string(arc_hdr.as_ptr()) },
            Some("an arc-backed phoenix shared string")
        );

        // Tags 26..=255 must be rejected WITHOUT dereferencing pointer fields.
        let mut bad_tag_hdr = [0u8; 24];
        bad_tag_hdr[8..16].copy_from_slice(&0xDEAD_BEEFusize.to_le_bytes());
        bad_tag_hdr[16..24].copy_from_slice(&16usize.to_le_bytes());
        for tag in 26u8..=255 {
            bad_tag_hdr[0] = tag;
            assert_eq!(
                unsafe { read_phoenix_shared_string(bad_tag_hdr.as_ptr()) },
                None,
                "tag {tag} must be rejected"
            );
        }

        // Oversized length (> MAX_PHOENIX_SHARED_STRING_LEN) rejected.
        static_hdr[16..24].copy_from_slice(&(MAX_PHOENIX_SHARED_STRING_LEN + 1).to_le_bytes());
        assert_eq!(
            unsafe { read_phoenix_shared_string(static_hdr.as_ptr()) },
            None
        );

        // Arc pointer just below MIN_VALID_USER_PTR rejected even though arc_ptr + 16 >= MIN.
        arc_hdr[8..16].copy_from_slice(&(MIN_VALID_USER_PTR - 8).to_le_bytes());
        assert_eq!(unsafe { read_phoenix_shared_string(arc_hdr.as_ptr()) }, None);

        // Null / out-of-range header pointers rejected.
        assert_eq!(unsafe { read_phoenix_shared_string(std::ptr::null()) }, None);
        assert_eq!(
            unsafe { read_phoenix_shared_string((MAX_VALID_USER_PTR + 1) as *const u8) },
            None
        );
    }

    #[test]
    fn match_inline_element_name_validates_alignment_bounds_and_short_scans() {
        #[repr(C, align(8))]
        struct AlignedElem([u8; 64]);

        let mut elem = AlignedElem([0u8; 64]);
        elem.0[40] = 5;
        elem.0[41..46].copy_from_slice(b"panel");

        let addr = elem.0.as_ptr() as usize;
        assert!(unsafe { match_inline_element_name(addr, 64, b"panel") });
        assert!(!unsafe { match_inline_element_name(addr, 64, b"page") });

        // Scan length too short to cover offset 40..46 must reject without reading past bound.
        assert!(!unsafe { match_inline_element_name(addr, 45, b"panel") });
        assert!(unsafe { match_inline_element_name(addr, 46, b"panel") });

        // Unaligned, null, out-of-range, empty, or >= 24-byte names are rejected.
        assert!(!unsafe { match_inline_element_name(addr + 1, 64, b"panel") });
        assert!(!unsafe { match_inline_element_name(0, 64, b"panel") });
        assert!(!unsafe { match_inline_element_name(MAX_VALID_USER_PTR + 8, 64, b"panel") });
        assert!(!unsafe { match_inline_element_name(addr, 64, b"") });
        assert!(!unsafe { match_inline_element_name(addr, 64, &[b'a'; 24]) });
    }

    #[cfg(windows)]
    #[test]
    fn match_inline_element_name_stops_before_noaccess_guard_page() {
        use windows::Win32::System::Memory::{
            MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc,
            VirtualFree, VirtualProtect,
        };

        const PAGE_SIZE: usize = 4096;
        let base = unsafe {
            VirtualAlloc(
                None,
                PAGE_SIZE * 2,
                MEM_RESERVE | MEM_COMMIT,
                PAGE_READWRITE,
            )
        } as *mut u8;
        assert!(!base.is_null(), "VirtualAlloc failed");

        let mut old_protect = PAGE_READWRITE;
        let guard_ok = unsafe {
            VirtualProtect(
                base.add(PAGE_SIZE) as *const std::ffi::c_void,
                PAGE_SIZE,
                PAGE_NOACCESS,
                &mut old_protect,
            )
        };
        assert!(guard_ok.is_ok(), "VirtualProtect failed");

        // Place a 32-byte variant-10 allocation right before the PAGE_NOACCESS guard page.
        let short_elem = unsafe { base.add(PAGE_SIZE - 32) };
        unsafe {
            std::ptr::write_bytes(short_elem, 0, 32);
            *short_elem.add(8) = 5;
            std::ptr::copy_nonoverlapping(b"panel".as_ptr(), short_elem.add(9), 5);
        }

        // committed_readable_len must clamp to 32 bytes instead of 0x168.
        assert_eq!(committed_readable_len(short_elem as usize, 0x168), 32);
        // Scanning 0x168 bytes finds "panel" inside the 32 readable bytes without faulting.
        assert!(unsafe { match_inline_element_name(short_elem as usize, 0x168, b"panel") });
        // Missing name stops at the 32-byte boundary without touching the guard page.
        assert!(!unsafe { match_inline_element_name(short_elem as usize, 0x168, b"page") });
        // Pointer directly inside PAGE_NOACCESS returns 0 readable bytes and false.
        let guard_addr = unsafe { base.add(PAGE_SIZE) } as usize;
        assert_eq!(committed_readable_len(guard_addr, 0x168), 0);
        assert!(!unsafe { match_inline_element_name(guard_addr, 0x168, b"panel") });

        let _ = unsafe { VirtualFree(base as *mut std::ffi::c_void, 0, MEM_RELEASE) };
    }
}
