use std::collections::{BTreeMap, BTreeSet};

use crate::bridge::BridgeError;

pub const PLUGIN_SVG_NAMESPACE_PREFIX: &str = "sunrise/icons/";
pub const MAX_PLUGIN_SVG_PATH_LEN: usize = 256;
pub const MAX_PLUGIN_SVG_ASSET_BYTES: usize = 64 * 1024;
pub const MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN: usize = 32;
pub const MAX_PLUGIN_SVG_LIFETIME_BYTES: usize = 512 * 1024;

/// Validates a plugin ID and returns its exclusive SVG asset namespace prefix
/// (`sunrise/icons/<plugin_id>/`).
pub fn plugin_svg_namespace_prefix(plugin_id: &str) -> Result<String, BridgeError> {
    if plugin_id.is_empty()
        || plugin_id.trim() != plugin_id
        || plugin_id == "."
        || plugin_id == ".."
        || plugin_id.contains("..")
        || plugin_id.chars().any(|c| {
            c == '/' || c == '\\' || c == '\0' || c == '#' || c == '?' || c.is_control() || c.is_whitespace()
        })
    {
        return Err(BridgeError::InvalidArgument(format!(
            "invalid plugin id for svg asset: {plugin_id:?}"
        )));
    }
    Ok(format!("{PLUGIN_SVG_NAMESPACE_PREFIX}{plugin_id}/"))
}

fn validate_svg_segment(segment: &str, raw_path: &str) -> Result<(), BridgeError> {
    if segment.is_empty()
        || segment == "."
        || segment == ".."
        || segment.contains("..")
        || segment
            .chars()
            .any(|c| c == '/' || c == '\\' || c == '\0' || c == '#' || c == '?' || c.is_control() || c.is_whitespace())
    {
        return Err(BridgeError::InvalidArgument(format!(
            "invalid svg asset path: {raw_path:?}"
        )));
    }
    Ok(())
}

fn normalize_svg_filename(filename: &str, raw_path: &str) -> Result<String, BridgeError> {
    validate_svg_segment(filename, raw_path)?;
    if let Some((stem, ext)) = filename.rsplit_once('.') {
        if ext != "svg" || stem.is_empty() || stem.starts_with('.') || stem.ends_with('.') {
            return Err(BridgeError::InvalidArgument(format!(
                "svg asset path must have a valid .svg extension: {raw_path:?}"
            )));
        }
        Ok(filename.to_owned())
    } else {
        Ok(format!("{filename}.svg"))
    }
}

/// Validates and normalizes a plugin SVG asset path into `sunrise/icons/<plugin_id>/<safe_path>.svg`.
///
/// Accepts only:
/// - Simple relative names without `/` (e.g. `badge` or `badge.svg`), or
/// - Paths already prefixed with `sunrise/icons/<plugin_id>/`.
///
/// Rejects foreign namespaces (including `icons/*` and other plugins' namespaces),
/// path traversal (`..`, `.`), backslashes, NUL bytes, query/fragment suffixes (`?`, `#`),
/// control characters, non-`.svg` extensions, and overly long paths.
pub fn normalize_and_validate_plugin_svg_path(
    plugin_id: &str,
    raw_path: &str,
) -> Result<String, BridgeError> {
    let prefix = plugin_svg_namespace_prefix(plugin_id)?;
    if raw_path
        .chars()
        .any(|c| c == '\0' || c == '\\' || c == '#' || c == '?' || c.is_control())
    {
        return Err(BridgeError::InvalidArgument(format!(
            "svg asset path contains forbidden characters: {raw_path:?}"
        )));
    }
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(BridgeError::InvalidArgument(
            "svg asset path must not be empty".to_owned(),
        ));
    }

    let normalized_rel = if let Some(rel) = trimmed.strip_prefix(&prefix) {
        if rel.is_empty() {
            return Err(BridgeError::InvalidArgument(format!(
                "svg asset path must name a file under {prefix}: {raw_path:?}"
            )));
        }
        let segments: Vec<&str> = rel.split('/').collect();
        let (filename, dirs) = segments.split_last().ok_or_else(|| {
            BridgeError::InvalidArgument(format!("invalid svg asset path: {raw_path:?}"))
        })?;
        for dir in dirs {
            validate_svg_segment(dir, raw_path)?;
        }
        let safe_file = normalize_svg_filename(filename, raw_path)?;
        if dirs.is_empty() {
            safe_file
        } else {
            format!("{}/{safe_file}", dirs.join("/"))
        }
    } else {
        if trimmed.contains('/') {
            return Err(BridgeError::InvalidArgument(format!(
                "svg asset path must be a simple relative name or start with {prefix}: {raw_path:?}"
            )));
        }
        normalize_svg_filename(trimmed, raw_path)?
    };

    let full = format!("{prefix}{normalized_rel}");
    if full.len() > MAX_PLUGIN_SVG_PATH_LEN {
        return Err(BridgeError::InvalidArgument(format!(
            "svg asset path exceeds maximum length of {MAX_PLUGIN_SVG_PATH_LEN} bytes"
        )));
    }
    Ok(full)
}

/// Validates a single plugin SVG payload's size.
pub fn validate_plugin_svg_bytes(svg_bytes: &[u8]) -> Result<(), BridgeError> {
    if svg_bytes.is_empty() {
        return Err(BridgeError::InvalidArgument(
            "svg asset bytes must not be empty".to_owned(),
        ));
    }
    if svg_bytes.len() > MAX_PLUGIN_SVG_ASSET_BYTES {
        return Err(BridgeError::QuotaExceeded(format!(
            "svg asset exceeds per-asset limit of {MAX_PLUGIN_SVG_ASSET_BYTES} bytes (got {} bytes)",
            svg_bytes.len()
        )));
    }
    Ok(())
}

/// Deterministic dual-64-bit fingerprint `(len, fnv1a_64, djb2_64)` for payload deduplication
/// in runtime quota tracking without external hash dependencies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SvgPayloadFingerprint(usize, u64, u64);

pub fn svg_payload_fingerprint(bytes: &[u8]) -> SvgPayloadFingerprint {
    let mut fnv: u64 = 0xcbf2_9ce4_8422_2325;
    let mut alt: u64 = 0x8422_2325_cbf2_9ce4;
    for &b in bytes {
        fnv ^= u64::from(b);
        fnv = fnv.wrapping_mul(0x0000_0100_0000_01b3);
        alt = alt.wrapping_mul(0x0000_0100_0000_01b3) ^ u64::from(b).wrapping_add(0x9e37_79b9_7f4a_7c15);
    }
    SvgPayloadFingerprint(bytes.len(), fnv, alt)
}

#[derive(Debug, Default)]
struct PluginSvgQuotaEntry {
    active_paths: BTreeSet<String>,
    lifetime_bytes: usize,
    seen_payloads: BTreeSet<SvgPayloadFingerprint>,
}

/// Tracks per-plugin active SVG asset count and cumulative lifetime allocated bytes.
///
/// `active_paths` is cleared when a plugin unloads, while `lifetime_bytes` and `seen_payloads`
/// persist across hot reloads to mirror the pinned host arena lifetime.
#[derive(Debug, Default)]
pub struct PluginSvgQuotaTracker {
    plugins: BTreeMap<String, PluginSvgQuotaEntry>,
}

impl PluginSvgQuotaTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Checks whether `plugin_id` may register `(normalized_path, svg_bytes)` without mutating state.
    pub fn check_can_register(
        &self,
        plugin_id: &str,
        normalized_path: &str,
        svg_bytes: &[u8],
    ) -> Result<(), BridgeError> {
        validate_plugin_svg_bytes(svg_bytes)?;
        let Some(entry) = self.plugins.get(plugin_id) else {
            return Ok(());
        };
        if !entry.active_paths.contains(normalized_path)
            && entry.active_paths.len() >= MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded max svg asset count of {MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN}"
            )));
        }
        let fp = svg_payload_fingerprint(svg_bytes);
        if !entry.seen_payloads.contains(&fp)
            && entry.lifetime_bytes.saturating_add(svg_bytes.len()) > MAX_PLUGIN_SVG_LIFETIME_BYTES
        {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded lifetime svg byte quota of {MAX_PLUGIN_SVG_LIFETIME_BYTES} bytes"
            )));
        }
        Ok(())
    }

    /// Checks whether staging `(normalized_path, svg_bytes)` on top of `staged` stays within quotas.
    pub fn check_staged(
        &self,
        plugin_id: &str,
        staged: &[(String, Vec<u8>)],
        normalized_path: &str,
        svg_bytes: &[u8],
    ) -> Result<(), BridgeError> {
        validate_plugin_svg_bytes(svg_bytes)?;

        let mut staged_paths: BTreeSet<&str> = staged.iter().map(|(p, _)| p.as_str()).collect();
        staged_paths.insert(normalized_path);
        if staged_paths.len() > MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded max svg asset count of {MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN}"
            )));
        }

        let committed = self.plugins.get(plugin_id);
        let mut total_bytes = committed.map_or(0, |e| e.lifetime_bytes);
        let mut staged_seen: BTreeSet<SvgPayloadFingerprint> = BTreeSet::new();

        for (_, existing_bytes) in staged {
            let fp = svg_payload_fingerprint(existing_bytes);
            let already_committed = committed.is_some_and(|e| e.seen_payloads.contains(&fp));
            if !already_committed && staged_seen.insert(fp) {
                total_bytes = total_bytes.saturating_add(existing_bytes.len());
            }
        }

        let new_fp = svg_payload_fingerprint(svg_bytes);
        let already_seen = committed.is_some_and(|e| e.seen_payloads.contains(&new_fp))
            || staged_seen.contains(&new_fp);
        if !already_seen && total_bytes.saturating_add(svg_bytes.len()) > MAX_PLUGIN_SVG_LIFETIME_BYTES {
            return Err(BridgeError::QuotaExceeded(format!(
                "plugin {plugin_id} exceeded lifetime svg byte quota of {MAX_PLUGIN_SVG_LIFETIME_BYTES} bytes"
            )));
        }
        Ok(())
    }

    /// Records a successfully registered SVG asset for `plugin_id`.
    pub fn record_registered(
        &mut self,
        plugin_id: &str,
        normalized_path: String,
        svg_bytes: &[u8],
    ) {
        let entry = self.plugins.entry(plugin_id.to_owned()).or_default();
        entry.active_paths.insert(normalized_path);
        let fp = svg_payload_fingerprint(svg_bytes);
        if entry.seen_payloads.insert(fp) {
            entry.lifetime_bytes = entry.lifetime_bytes.saturating_add(svg_bytes.len());
        }
    }

    /// Clears active registered paths on plugin unload while preserving lifetime byte accounting.
    pub fn clear_active_paths(&mut self, plugin_id: &str) {
        if let Some(entry) = self.plugins.get_mut(plugin_id) {
            entry.active_paths.clear();
        }
    }

    pub fn lifetime_bytes(&self, plugin_id: &str) -> usize {
        self.plugins.get(plugin_id).map_or(0, |e| e.lifetime_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_compliant_plugin_svg_paths() {
        assert_eq!(
            normalize_and_validate_plugin_svg_path("my-plugin", "badge").unwrap(),
            "sunrise/icons/my-plugin/badge.svg"
        );
        assert_eq!(
            normalize_and_validate_plugin_svg_path("my-plugin", "badge.svg").unwrap(),
            "sunrise/icons/my-plugin/badge.svg"
        );
        assert_eq!(
            normalize_and_validate_plugin_svg_path("my-plugin", "sunrise/icons/my-plugin/badge.svg")
                .unwrap(),
            "sunrise/icons/my-plugin/badge.svg"
        );
        assert_eq!(
            normalize_and_validate_plugin_svg_path(
                "my-plugin",
                "sunrise/icons/my-plugin/sub/badge.svg"
            )
            .unwrap(),
            "sunrise/icons/my-plugin/sub/badge.svg"
        );
    }

    #[test]
    fn rejects_foreign_malformed_and_non_svg_paths() {
        for bad in [
            "",
            "   ",
            "icons/Download.svg",
            "icons/sunrise.svg",
            "sunrise/icons/victim/badge.svg",
            "sunrise/other.svg",
            "/badge.svg",
            "../victim/badge.svg",
            "sunrise/icons/evil/../victim/badge.svg",
            "sunrise/icons/evil/./badge.svg",
            "sunrise/icons/evil/",
            "sunrise/icons/evil//badge.svg",
            "sunrise\\icons\\evil\\badge.svg",
            "badge\0.svg",
            "badge.svg#rot=5",
            "badge.svg?v=1",
            "badge.png",
            "badge.svg.txt",
            ".svg",
            "..svg",
            "badge.svg\n",
        ] {
            let err = normalize_and_validate_plugin_svg_path("evil", bad).unwrap_err();
            assert!(
                matches!(err, BridgeError::InvalidArgument(_)),
                "expected InvalidArgument for {bad:?}, got {err:?}"
            );
        }

        for bad_pid in ["", " ", ".", "..", "a/b", "a\\b", "a\0b", "a#b", "a?b"] {
            let err = normalize_and_validate_plugin_svg_path(bad_pid, "badge.svg").unwrap_err();
            assert!(
                matches!(err, BridgeError::InvalidArgument(_)),
                "expected InvalidArgument for plugin_id {bad_pid:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn validates_svg_payload_size_and_quotas() {
        assert!(matches!(
            validate_plugin_svg_bytes(b""),
            Err(BridgeError::InvalidArgument(_))
        ));
        assert!(validate_plugin_svg_bytes(&vec![b'a'; MAX_PLUGIN_SVG_ASSET_BYTES]).is_ok());
        assert!(matches!(
            validate_plugin_svg_bytes(&vec![b'a'; MAX_PLUGIN_SVG_ASSET_BYTES + 1]),
            Err(BridgeError::QuotaExceeded(_))
        ));

        let mut tracker = PluginSvgQuotaTracker::new();
        for i in 0..MAX_PLUGIN_SVG_ASSETS_PER_PLUGIN {
            let p = format!("sunrise/icons/p/icon-{i}.svg");
            let data = format!("<svg id=\"{i}\"/>").into_bytes();
            tracker.check_can_register("p", &p, &data).unwrap();
            tracker.record_registered("p", p, &data);
        }
        assert!(matches!(
            tracker.check_can_register("p", "sunrise/icons/p/extra.svg", b"<svg/>"),
            Err(BridgeError::QuotaExceeded(_))
        ));

        // Unloading clears active paths so reload can re-register, but lifetime bytes persist.
        let bytes_before = tracker.lifetime_bytes("p");
        tracker.clear_active_paths("p");
        assert_eq!(tracker.lifetime_bytes("p"), bytes_before);
        tracker
            .check_can_register("p", "sunrise/icons/p/reloaded.svg", b"<svg id=\"0\"/>")
            .unwrap();
    }

    #[test]
    fn lifetime_byte_quota_caps_repeated_overwrites_and_deduplicates_identical_payloads() {
        let mut tracker = PluginSvgQuotaTracker::new();
        let same = vec![b'x'; 64 * 1024];
        for _ in 0..20 {
            tracker
                .check_can_register("dedup", "sunrise/icons/dedup/a.svg", &same)
                .unwrap();
            tracker.record_registered("dedup", "sunrise/icons/dedup/a.svg".to_owned(), &same);
        }
        assert_eq!(tracker.lifetime_bytes("dedup"), 64 * 1024);

        // Distinct 64 KiB payloads cap out at 8 * 64 KiB = 512 KiB.
        for i in 0..8u8 {
            let mut buf = vec![b'a'; 64 * 1024];
            buf[0] = i;
            tracker
                .check_can_register("leak", "sunrise/icons/leak/a.svg", &buf)
                .unwrap();
            tracker.record_registered("leak", "sunrise/icons/leak/a.svg".to_owned(), &buf);
        }
        let mut ninth = vec![b'a'; 64 * 1024];
        ninth[0] = 99;
        assert!(matches!(
            tracker.check_can_register("leak", "sunrise/icons/leak/a.svg", &ninth),
            Err(BridgeError::QuotaExceeded(_))
        ));
    }
}
