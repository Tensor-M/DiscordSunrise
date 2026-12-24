use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;
use sunrise_abi::LocatorTable;

use crate::error::LauncherError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyReport {
    pub exe_path: String,
    pub elapsed_ms: u64,
    pub resolved_caps: u64,
    pub cap_names: Vec<String>,
    pub rva_count: usize,
    pub missing_rvas: Vec<String>,
    pub global_count: usize,
    pub missing_globals: Vec<String>,
    pub offset_count: usize,
    pub missing_offsets: Vec<String>,
    pub style_struct_size: usize,
    pub style_field_count: usize,
    pub style_valid_bounds: bool,
    pub quarantined_hooks: Vec<String>,
    pub locators: LocatorTable,
}

fn parse_pubkey_hex(input: &str) -> Result<[u8; 32], LauncherError> {
    let clean = input.trim();
    if clean.len() != 64 || !clean.is_ascii() {
        return Err(LauncherError::InvalidArg(
            "pubkey hex must be exactly 64 ASCII hex characters".to_owned(),
        ));
    }
    let mut out = [0u8; 32];
    hex::decode_to_slice(clean, &mut out)
        .map_err(|err| LauncherError::InvalidArg(format!("invalid hex in pubkey: {err}")))?;
    Ok(out)
}

pub fn verify_binary(
    exe_path: &Path,
    cache_path: Option<&Path>,
    fallback_manifest_path: Option<&Path>,
    pubkey_hex: Option<&str>,
) -> Result<VerifyReport, LauncherError> {
    let manifest_bytes = match fallback_manifest_path {
        Some(path) => Some(std::fs::read(path)?),
        None => None,
    };
    let pubkey = match pubkey_hex {
        Some(hex) => Some(parse_pubkey_hex(hex)?),
        None => None,
    };

    let started = Instant::now();
    let locators = sunrise_hooks::resolve_binary(
        exe_path,
        cache_path,
        manifest_bytes.as_deref(),
        pubkey.as_ref(),
    )
    .map_err(|e| LauncherError::HookSolver(e.to_string()))?;
    let elapsed_ms = started.elapsed().as_millis() as u64;

    let cap_names = locators
        .caps()
        .names()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let missing_rvas = locators
        .missing_rvas()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let missing_globals = locators
        .missing_globals()
        .into_iter()
        .map(str::to_owned)
        .collect();
    let missing_offsets = locators
        .missing_offsets()
        .into_iter()
        .map(str::to_owned)
        .collect();

    Ok(VerifyReport {
        exe_path: exe_path.to_string_lossy().into_owned(),
        elapsed_ms,
        resolved_caps: locators.resolved_caps,
        cap_names,
        rva_count: locators.rvas.len(),
        missing_rvas,
        global_count: locators.globals.len(),
        missing_globals,
        offset_count: locators.struct_offsets.len(),
        missing_offsets,
        style_struct_size: locators.style_map.struct_size,
        style_field_count: locators.style_map.fields.len(),
        style_valid_bounds: locators.style_map.validate_bounds(),
        quarantined_hooks: locators.quarantined_hooks.clone(),
        locators,
    })
}

#[cfg(test)]
mod tests {
    use super::parse_pubkey_hex;
    use crate::error::LauncherError;

    #[test]
    fn parse_pubkey_hex_accepts_valid_hex() {
        let hex_str = "  0123456789abcdefABCDEF01234567890123456789abcdefABCDEF0123456789 \n";
        let parsed = parse_pubkey_hex(hex_str).unwrap();
        assert_eq!(parsed[0], 0x01);
        assert_eq!(parsed[7], 0xef);
        assert_eq!(parsed[8], 0xab);
        assert_eq!(parsed[31], 0x89);
    }

    #[test]
    fn parse_pubkey_hex_rejects_wrong_length_and_invalid_ascii() {
        assert!(matches!(
            parse_pubkey_hex("0123"),
            Err(LauncherError::InvalidArg(_))
        ));
        assert!(matches!(
            parse_pubkey_hex(&"a".repeat(66)),
            Err(LauncherError::InvalidArg(_))
        ));
        assert!(matches!(
            parse_pubkey_hex(&"g".repeat(64)),
            Err(LauncherError::InvalidArg(_))
        ));
    }

    #[test]
    fn parse_pubkey_hex_rejects_64_byte_non_ascii_utf8_without_panicking() {
        // 32 two-byte UTF-8 chars = 64 bytes
        let two_byte = "é".repeat(32);
        assert_eq!(two_byte.len(), 64);
        assert!(matches!(
            parse_pubkey_hex(&two_byte),
            Err(LauncherError::InvalidArg(_))
        ));

        // 21 three-byte UTF-8 chars + 1 ASCII byte = 64 bytes (index 2 splits a char)
        let three_byte = format!("{}a", "€".repeat(21));
        assert_eq!(three_byte.len(), 64);
        assert!(matches!(
            parse_pubkey_hex(&three_byte),
            Err(LauncherError::InvalidArg(_))
        ));

        // 16 four-byte UTF-8 chars = 64 bytes (index 2 splits a char)
        let four_byte = "🔥".repeat(16);
        assert_eq!(four_byte.len(), 64);
        assert!(matches!(
            parse_pubkey_hex(&four_byte),
            Err(LauncherError::InvalidArg(_))
        ));
    }
}
