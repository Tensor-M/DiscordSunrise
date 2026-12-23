use dashmap::DashMap;
use serde_json::Value;
use sunrise_abi::Snowflake;

use crate::proto::parse_snowflake_value;

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// The servers that the user muted, and until when.
#[derive(Default)]
pub(crate) struct ServerMutes {
    until_ms: DashMap<Snowflake, i64>,
}

impl ServerMutes {
    pub fn read_ready(&self, ready: &Value) {
        let Some(settings) = ready.get("user_guild_settings") else {
            return;
        };
        let is_partial = settings.get("partial").and_then(Value::as_bool) == Some(true);
        if !is_partial {
            self.until_ms.clear();
        }
        let entries = settings.get("entries").unwrap_or(settings).as_array();
        for entry in entries.into_iter().flatten() {
            self.read_update(entry);
        }
    }

    pub fn read_update(&self, settings: &Value) {
        let Some(server) = settings.get("guild_id").and_then(parse_snowflake_value) else {
            return;
        };
        if settings.get("muted").and_then(Value::as_bool) != Some(true) {
            self.until_ms.remove(&server);
            return;
        }
        let end = settings.get("mute_config").and_then(|mute| mute.get("end_time"));
        let end = end.and_then(Value::as_str).and_then(parse_utc_ms);
        self.until_ms.insert(server, end.unwrap_or(i64::MAX));
    }

    pub fn is_muted(&self, server: Snowflake, now_ms: i64) -> bool {
        self.until_ms.get(&server).is_some_and(|until| *until > now_ms)
    }
}

/// Reads a time like `2030-01-31T12:00:00.000000+00:00`. Discord always sends UTC.
fn parse_utc_ms(text: &str) -> Option<i64> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hours, minutes, seconds) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    // Years that start in March have their leap day at the end.
    let year = if month <= 2 { year - 1 } else { year };
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = 365 * year + year / 4 - year / 100 + year / 400 + day_of_year - 719_468;
    Some(days * DAY_MS + ((hours * 60 + minutes) * 60 + seconds) * 1000)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn times_are_read_as_utc() {
        assert_eq!(parse_utc_ms("1970-01-01T00:00:00.000000+00:00"), Some(0));
        assert_eq!(parse_utc_ms("2000-02-29T00:00:01Z"), Some(951_782_401_000));
        assert_eq!(parse_utc_ms("2030-03-01T12:30:00+00:00"), Some(1_898_598_600_000));
        assert_eq!(parse_utc_ms("soon"), None);
    }

    #[test]
    fn a_mute_ends_by_itself_or_when_the_user_ends_it() {
        let mutes = ServerMutes::default();
        mutes.read_ready(&json!({ "user_guild_settings": { "partial": false, "entries": [
            { "guild_id": "1", "muted": true, "mute_config": null },
            { "guild_id": "2", "muted": true, "mute_config": { "end_time": "1970-01-01T00:00:02+00:00" } },
            { "guild_id": "3", "muted": false },
            { "guild_id": null, "muted": true },
        ] } }));
        let muted = |now| [1, 2, 3].map(|server| mutes.is_muted(server, now));
        assert_eq!(muted(1_000), [true, true, false]);
        assert_eq!(muted(2_000), [true, false, false]);
        mutes.read_update(&json!({ "guild_id": "1", "muted": false }));
        mutes.read_update(&json!({ "guild_id": "3", "muted": true }));
        assert_eq!(muted(1_000), [false, true, true]);
        mutes.read_ready(&json!({ "user_guild_settings": { "partial": true, "entries": [] } }));
        assert_eq!(muted(1_000), [false, true, true]);
        mutes.read_ready(&json!({ "user_guild_settings": { "entries": [] } }));
        assert_eq!(muted(1_000), [false; 3]);
    }
}
