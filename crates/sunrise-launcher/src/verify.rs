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
    if clean.len() != 64 {
        return Err(LauncherError::InvalidArg(
            "pubkey hex must be exactly 64 hex characters".to_owned(),
        ));
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        let byte_str = &clean[i * 2..i * 2 + 2];
        out[i] = u8::from_str_radix(byte_str, 16).map_err(|_| {
            LauncherError::InvalidArg(format!("invalid hex byte in pubkey: {byte_str}"))
        })?;
    }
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
