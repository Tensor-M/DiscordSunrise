use std::collections::BTreeMap;

pub const ENV_DISABLE_TELEMETRY: &str = "SUNRISE_DISABLE_TELEMETRY";
pub const ENV_DISABLE_CRASH_REPORTS: &str = "SUNRISE_DISABLE_CRASH_REPORTS";

pub const PRIVACY_ENV_DEFAULTS: &[(&str, &str)] = &[
    (ENV_DISABLE_TELEMETRY, "1"),
    (ENV_DISABLE_CRASH_REPORTS, "1"),
    ("CRASH_REPORTS", "0"),
    ("SENTRY_DSN", ""),
    ("HOOK_SENTRY_DSN", ""),
    ("DISCORD_DESKTOP_CRASH_REPORTS", "0"),
    ("DISCORD_DESKTOP_SENTRY_DSN", ""),
    ("DISCORD_DESKTOP_HOOK_SENTRY_DSN", ""),
    ("DISCORD_DESKTOP_CRASH_HANDLER", ""),
    ("LIBDISCORD_DEV_ANALYTICS", "0"),
];

pub const PRIVACY_ENV_UNSET: &[&str] = &["LIBDISCORD_MUX_COLLECTOR"];

pub fn apply_privacy_env_defaults(env: &mut BTreeMap<String, String>) {
    for &(key, val) in PRIVACY_ENV_DEFAULTS {
        env.insert(key.to_owned(), val.to_owned());
    }
    for &key in PRIVACY_ENV_UNSET {
        env.retain(|existing, _| !existing.eq_ignore_ascii_case(key));
    }
}

pub fn validate_privacy_env(env: &BTreeMap<String, String>) -> bool {
    for &(key, expected) in PRIVACY_ENV_DEFAULTS {
        if env.get(key).map(String::as_str) != Some(expected) {
            return false;
        }
    }
    for &key in PRIVACY_ENV_UNSET {
        if env.keys().any(|existing| existing.eq_ignore_ascii_case(key)) {
            return false;
        }
    }
    true
}
