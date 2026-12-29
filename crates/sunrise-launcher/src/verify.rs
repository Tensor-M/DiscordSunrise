use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;
use sunrise_abi::LocatorTable;
use sunrise_hooks::missing_features;

use crate::error::LauncherError;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyReport {
    pub exe_path: String,
    pub version: String,
    pub elapsed_ms: u64,
    pub resolved_caps: u64,
    pub cap_names: Vec<String>,
    pub missing_features: Vec<String>,
    pub rva_count: usize,
    pub missing_rvas: Vec<String>,
    pub global_count: usize,
    pub missing_globals: Vec<String>,
    pub offset_count: usize,
    pub missing_offsets: Vec<String>,
    pub missing_telemetry: Vec<String>,
    pub hook_problems: BTreeMap<String, String>,
    pub style_struct_size: usize,
    pub style_field_count: usize,
    pub style_valid_bounds: bool,
    pub quarantined_hooks: Vec<String>,
    pub locators: LocatorTable,
}

impl VerifyReport {
    pub fn find_problems(&self) -> Option<String> {
        let changed: Vec<String> =
            self.hook_problems.values().cloned().collect();
        let parts = [
            ("Features that are off", &self.missing_features),
            ("Addresses not found", &self.missing_rvas),
            ("Globals not found", &self.missing_globals),
            ("Offsets not found", &self.missing_offsets),
            ("Telemetry not found", &self.missing_telemetry),
            ("Changed functions", &changed),
        ];
        let mut text = format!("Discord {} does not have everything Sunrise needs", self.version);
        let mut has_problems = false;
        for (title, names) in parts.into_iter().filter(|(_, names)| !names.is_empty()) {
            has_problems = true;
            text += &format!("\n\n{title}: {}\n  {}", names.len(), names.join("\n  "));
        }
        has_problems.then_some(text)
    }
}

pub fn verify_binary(
    exe_path: &Path,
    cache_path: Option<&Path>,
) -> Result<VerifyReport, LauncherError> {
    let started = Instant::now();
    let report = sunrise_hooks::resolve_binary_with_report(exe_path, cache_path)
        .map_err(|e| LauncherError::HookSolver(e.to_string()))?;
    let locators = report.locators;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let owned = |names: Vec<&str>| names.into_iter().map(str::to_owned).collect::<Vec<_>>();
    let missing_telemetry = if report.cache_hit {
        Vec::new()
    } else {
        owned(report.telemetry_choke_points.missing())
    };

    Ok(VerifyReport {
        exe_path: exe_path.to_string_lossy().into_owned(),
        version: locators.fingerprint.as_ref().map(|build| build.file_version.clone()).unwrap_or_default(),
        elapsed_ms,
        resolved_caps: locators.resolved_caps,
        cap_names: owned(locators.caps().names()),
        missing_features: owned(missing_features(&locators)),
        rva_count: locators.rvas.len(),
        missing_rvas: owned(locators.missing_rvas()),
        global_count: locators.globals.len(),
        missing_globals: owned(locators.missing_globals()),
        offset_count: locators.struct_offsets.len(),
        missing_offsets: owned(locators.missing_offsets()),
        missing_telemetry,
        hook_problems: locators.hook_problems.clone(),
        style_struct_size: locators.style_map.struct_size,
        style_field_count: locators.style_map.fields.len(),
        style_valid_bounds: locators.style_map.validate_bounds(),
        quarantined_hooks: locators.quarantined_hooks.clone(),
        locators,
    })
}
