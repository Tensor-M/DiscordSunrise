use windows::core::{GUID, PCWSTR};

/// Reads a `Copy` value from a potentially unaligned raw pointer.
///
/// # Safety
/// `ptr` must be non-null and valid for reads of `size_of::<T>()` bytes.
#[inline]
pub(crate) unsafe fn read_unaligned<T: Copy>(ptr: *const T) -> T {
    unsafe { std::ptr::read_unaligned(ptr) }
}

/// Writes a value to a potentially unaligned raw pointer.
///
/// # Safety
/// `ptr` must be non-null and valid for writes of `size_of::<T>()` bytes.
#[inline]
pub(crate) unsafe fn write_unaligned<T>(ptr: *mut T, value: T) {
    unsafe { std::ptr::write_unaligned(ptr, value) }
}

/// Reads a single UTF-16 code unit from a potentially unaligned `*const u16`.
///
/// # Safety
/// `ptr` must be non-null and valid for a 2-byte read.
#[inline]
pub(crate) unsafe fn read_u16_unaligned(ptr: *const u16) -> u16 {
    unsafe { read_unaligned(ptr) }
}

/// Reads a Win32 `GUID` from a potentially unaligned `*const GUID`.
///
/// # Safety
/// `ptr` must be non-null and valid for a `size_of::<GUID>()`-byte read.
#[inline]
pub(crate) unsafe fn read_guid_unaligned(ptr: *const GUID) -> GUID {
    unsafe { read_unaligned(ptr) }
}

/// Writes a `u64` to a potentially unaligned `*mut u8` destination without allocating.
///
/// # Safety
/// `ptr` must be non-null and valid for an 8-byte write.
#[inline]
pub(crate) unsafe fn write_u64_unaligned(ptr: *mut u8, value: u64) {
    unsafe { std::ptr::write_unaligned(ptr.cast::<u64>(), value) }
}

/// Reads a NUL-terminated UTF-16 string from a potentially unaligned `*const u16`,
/// reading at most `max_units` `u16` code units.
///
/// Returns `None` if `ptr` is null.
///
/// # Safety
/// If non-null, `ptr` must be valid for unaligned `u16` reads up to and including
/// the first NUL code unit or `max_units` code units, whichever comes first.
pub(crate) unsafe fn read_wide_opt(ptr: *const u16, max_units: usize) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    let mut units = Vec::new();
    for i in 0..max_units {
        let unit = unsafe { read_u16_unaligned(ptr.add(i)) };
        if unit == 0 {
            break;
        }
        units.push(unit);
    }
    Some(String::from_utf16_lossy(&units))
}

/// Reads a NUL-terminated UTF-16 string from a potentially unaligned `PCWSTR`,
/// reading at most `max_units` `u16` code units. Returns an empty string if null.
///
/// # Safety
/// Same safety preconditions as [`read_wide_opt`].
pub(crate) unsafe fn read_wide_string(ptr: PCWSTR, max_units: usize) -> String {
    unsafe { read_wide_opt(ptr.0, max_units) }.unwrap_or_default()
}

/// Copies a slice of `u16` code units into a potentially unaligned `*mut u16`
/// destination buffer using byte-level `copy_nonoverlapping`.
///
/// # Safety
/// `dst` must be non-null, non-overlapping with `src`, and valid for writes of
/// `src.len() * size_of::<u16>()` bytes.
#[inline]
pub(crate) unsafe fn write_wide_slice_unaligned(dst: *mut u16, src: &[u16]) {
    let byte_len = src.len() * std::mem::size_of::<u16>();
    unsafe {
        std::ptr::copy_nonoverlapping(src.as_ptr().cast::<u8>(), dst.cast::<u8>(), byte_len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_unaligned_wide(text: &str, nul_terminated: bool) -> Vec<u8> {
        // Prepend a single sentinel byte so index 1 is odd-byte aligned.
        let mut bytes = vec![0xAAu8];
        for unit in text.encode_utf16() {
            bytes.extend_from_slice(&unit.to_ne_bytes());
        }
        if nul_terminated {
            bytes.extend_from_slice(&0u16.to_ne_bytes());
        }
        bytes
    }

    #[test]
    fn read_wide_opt_handles_null_and_odd_byte_unaligned_buffers() {
        assert_eq!(unsafe { read_wide_opt(std::ptr::null(), 64) }, None);
        assert_eq!(unsafe { read_wide_string(PCWSTR::null(), 64) }, "");

        let raw = encode_unaligned_wide("DiscordSunrise-UTF16", true);
        let unaligned_ptr = unsafe { raw.as_ptr().add(1) as *const u16 };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<u16>(), 1);

        assert_eq!(
            unsafe { read_wide_opt(unaligned_ptr, 64) }.as_deref(),
            Some("DiscordSunrise-UTF16")
        );
        assert_eq!(
            unsafe { read_wide_string(PCWSTR(unaligned_ptr), 64) },
            "DiscordSunrise-UTF16"
        );
    }

    #[test]
    fn read_wide_opt_respects_max_units_without_nul() {
        let raw = encode_unaligned_wide("ABCDEFGH", false);
        let unaligned_ptr = unsafe { raw.as_ptr().add(1) as *const u16 };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<u16>(), 1);

        assert_eq!(
            unsafe { read_wide_opt(unaligned_ptr, 4) }.as_deref(),
            Some("ABCD")
        );
        assert_eq!(
            unsafe { read_wide_opt(unaligned_ptr, 0) }.as_deref(),
            Some("")
        );
    }

    #[test]
    fn read_guid_unaligned_decodes_odd_byte_pointer() {
        let expected = GUID::from_u128(0x1AC14E77_02E7_4E5D_B744_2EB1AE5198B7);
        let guid_bytes = unsafe {
            std::slice::from_raw_parts(
                (&expected as *const GUID).cast::<u8>(),
                std::mem::size_of::<GUID>(),
            )
        };
        let mut raw = vec![0x55u8; 1 + std::mem::size_of::<GUID>() + 1];
        raw[1..1 + std::mem::size_of::<GUID>()].copy_from_slice(guid_bytes);

        let unaligned_ptr = unsafe { raw.as_ptr().add(1).cast::<GUID>() };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<GUID>(), 1);

        let actual = unsafe { read_guid_unaligned(unaligned_ptr) };
        assert_eq!(actual, expected);
    }

    #[test]
    fn write_u64_unaligned_writes_at_odd_byte_offset_without_clobbering_neighbors() {
        #[repr(align(16))]
        struct Aligned16([u8; 16]);

        let mut raw = Aligned16([0x33u8; 16]);
        let unaligned_ptr = unsafe { raw.0.as_mut_ptr().add(1) };
        assert_eq!(unaligned_ptr as usize % std::mem::align_of::<u64>(), 1);

        unsafe { write_u64_unaligned(unaligned_ptr, u64::MAX) };
        assert_eq!(raw.0[0], 0x33);
        assert_eq!(&raw.0[1..9], &u64::MAX.to_ne_bytes());
        assert_eq!(raw.0[9], 0x33);
    }

    #[test]
    fn write_wide_slice_unaligned_copies_into_odd_byte_buffer() {
        let wide: Vec<u16> = "C:\\Sandbox\\Profile\0".encode_utf16().collect();
        let mut raw = vec![0x77u8; 1 + wide.len() * 2 + 1];
        let unaligned_dst = unsafe { raw.as_mut_ptr().add(1).cast::<u16>() };
        assert_eq!(unaligned_dst as usize % std::mem::align_of::<u16>(), 1);

        unsafe { write_wide_slice_unaligned(unaligned_dst, &wide) };
        assert_eq!(raw[0], 0x77);
        assert_eq!(*raw.last().unwrap(), 0x77);
        assert_eq!(
            unsafe { read_wide_opt(unaligned_dst, 64) }.as_deref(),
            Some("C:\\Sandbox\\Profile")
        );
    }
}
