//! The voice call that this Discord is in, and since when.

use serde_json::Value;
use std::time::{SystemTime, UNIX_EPOCH};
use sunrise_abi::{CurrentCall, VoiceStateRecord};

/// Discord may have to log in again during a call. If it is back in the same channel this soon,
/// the call never ended for the user.
const RECONNECT_MS: u64 = 60_000;

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

#[derive(Default)]
pub(crate) struct CallTracker {
    /// This Discord's gateway session. Voice states of other devices have another one.
    session_id: Option<String>,
    call: Option<CurrentCall>,
    /// The call that was going on when Discord logged in again, and when that was.
    interrupted: Option<(CurrentCall, u64)>,
}

impl CallTracker {
    pub fn current(&self) -> Option<CurrentCall> {
        self.call.clone()
    }

    pub fn on_ready(&mut self, data: &Value, now_ms: u64) {
        self.session_id = data
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        if let Some(call) = self.call.take() {
            self.interrupted = Some((call, now_ms));
        }
    }

    /// `state` is the user's own, `data` is what it was read from.
    pub fn on_voice_state(&mut self, state: &VoiceStateRecord, data: &Value, now_ms: u64) {
        let is_here = self
            .session_id
            .as_ref()
            .is_none_or(|own| *own == state.session_id);
        let Some(channel_id) = state.channel_id else {
            if is_here {
                self.call = None;
            }
            return;
        };
        if !is_here {
            self.call = None;
            return;
        }
        if self.call.as_ref().is_some_and(|call| call.channel_id == channel_id) {
            return;
        }
        let interrupted = self.interrupted.take().filter(|(call, at)| {
            call.channel_id == channel_id && now_ms.saturating_sub(*at) <= RECONNECT_MS
        });
        let since_ms = match interrupted {
            Some((call, _)) => call.since_ms,
            // Without a login that we saw, the call may be older than this message.
            None if self.session_id.is_none() && self.call.is_none() => data
                .get("connected_at")
                .and_then(parse_time_ms)
                .map_or(now_ms, |at| at.min(now_ms)),
            None => now_ms,
        };
        self.call = Some(CurrentCall {
            channel_id,
            guild_id: state.guild_id,
            since_ms,
        });
    }
}

/// A number of seconds or milliseconds, or a date in UTC like `2026-01-31T18:05:00.123+00:00`.
fn parse_time_ms(value: &Value) -> Option<u64> {
    let number = value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()));
    match number {
        Some(number) if number >= 1e11 => Some(number as u64),
        Some(number) if number > 0.0 => Some((number * 1000.0) as u64),
        Some(_) => None,
        None => parse_utc_date_ms(value.as_str()?),
    }
}

fn parse_utc_date_ms(text: &str) -> Option<u64> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<u32>().ok().map(i64::from);
    let zone = text.get(19..)?.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if !matches!(zone, "Z" | "+00:00") {
        return None;
    }
    let (month, day) = (number(5, 7)?, number(8, 10)?);
    // Counted from March, so that a leap day is the last one of its year.
    let year = number(0, 4)? - i64::from(month < 3);
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let days = 365 * year + year / 4 - year / 100 + year / 400 + day_of_year - 719_468;
    let seconds = days * 86_400 + number(11, 13)? * 3600 + number(14, 16)? * 60 + number(17, 19)?;
    u64::try_from(seconds * 1000).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const START: u64 = 1_800_000_000_000;

    fn voice_state(session: &str, channel_id: Option<u64>) -> VoiceStateRecord {
        VoiceStateRecord {
            guild_id: Some(5),
            channel_id,
            user_id: 1,
            session_id: session.to_owned(),
            deaf: false,
            mute: false,
            self_deaf: false,
            self_mute: false,
            self_stream: false,
            self_video: false,
        }
    }

    fn logged_in(session: &str) -> CallTracker {
        let mut tracker = CallTracker::default();
        tracker.on_ready(&json!({ "session_id": session }), START);
        tracker
    }

    fn since(tracker: &CallTracker) -> Option<(u64, u64)> {
        tracker.current().map(|call| (call.channel_id, call.since_ms - START))
    }

    #[test]
    fn a_call_lasts_until_the_user_leaves_or_moves() {
        let mut tracker = logged_in("here");
        let mut at = |channel_id, seconds: u64| {
            let state = voice_state("here", channel_id);
            tracker.on_voice_state(&state, &Value::Null, START + seconds);
            since(&tracker)
        };
        assert_eq!(at(Some(7), 10), Some((7, 10)));
        assert_eq!(at(Some(7), 20), Some((7, 10)), "for example a mute");
        assert_eq!(at(Some(8), 30), Some((8, 30)));
        assert_eq!(at(None, 40), None);
        assert_eq!(at(Some(8), 50), Some((8, 50)));
    }

    #[test]
    fn a_call_on_another_device_is_not_this_one() {
        let mut tracker = logged_in("here");
        tracker.on_voice_state(&voice_state("phone", Some(7)), &Value::Null, START);
        assert_eq!(since(&tracker), None);

        tracker.on_voice_state(&voice_state("here", Some(7)), &Value::Null, START + 5);
        tracker.on_voice_state(&voice_state("phone", None), &Value::Null, START + 6);
        assert_eq!(since(&tracker), Some((7, 5)), "the phone left, not this Discord");
        tracker.on_voice_state(&voice_state("phone", Some(7)), &Value::Null, START + 7);
        assert_eq!(since(&tracker), None, "the call moved to the phone");
    }

    #[test]
    fn a_new_login_keeps_the_call_if_discord_is_back_soon() {
        for (channel_id, after_ms, expected) in [
            (7, RECONNECT_MS, 5),
            (7, RECONNECT_MS + 1, 100 + RECONNECT_MS + 1),
            (8, 10, 110),
        ] {
            let mut tracker = logged_in("old");
            tracker.on_voice_state(&voice_state("old", Some(7)), &Value::Null, START + 5);
            tracker.on_ready(&json!({ "session_id": "new" }), START + 100);
            assert_eq!(since(&tracker), None);
            let state = voice_state("new", Some(channel_id));
            tracker.on_voice_state(&state, &Value::Null, START + 100 + after_ms);
            assert_eq!(since(&tracker), Some((channel_id, expected)));
        }
    }

    #[test]
    fn discords_own_start_time_counts_only_if_the_login_was_missed() {
        let data = json!({ "connected_at": START });
        let mut tracker = CallTracker::default();
        tracker.on_voice_state(&voice_state("any", Some(7)), &data, START + 90);
        assert_eq!(since(&tracker), Some((7, 0)));

        let mut tracker = logged_in("here");
        tracker.on_voice_state(&voice_state("here", Some(7)), &data, START + 90);
        assert_eq!(since(&tracker), Some((7, 90)));
    }

    #[test]
    fn times_are_read_in_every_form_and_nonsense_is_ignored() {
        for value in [
            json!(1_769_882_700_000_u64),
            json!(1_769_882_700),
            json!("1769882700"),
            json!("2026-01-31T18:05:00Z"),
            json!("2026-01-31T18:05:00.123456+00:00"),
        ] {
            assert_eq!(parse_time_ms(&value), Some(1_769_882_700_000), "{value}");
        }
        assert_eq!(parse_time_ms(&json!("2024-02-29T00:00:00Z")), Some(1_709_164_800_000));
        for value in [
            json!(null),
            json!(-5),
            json!(""),
            json!("soon"),
            json!("2026-01-31"),
            json!("2026-01-31T18:05:00+02:00"),
            json!("ééééééééééééééééééééé"),
            json!({ "at": 1 }),
        ] {
            assert_eq!(parse_time_ms(&value), None, "{value}");
        }
    }
}
