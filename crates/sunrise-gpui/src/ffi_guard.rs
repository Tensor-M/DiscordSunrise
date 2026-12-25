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
    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        &self.0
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
        assert_eq!(copy.as_slice(), &backing[1..]);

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
}
