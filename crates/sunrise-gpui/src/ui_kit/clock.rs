//! Times that change by themselves. What a clock shows follows from its [`ClockSpec`] and the
//! current time, so the plugin only has to speak up when the clock stops or jumps.

use std::time::{Duration, SystemTime, UNIX_EPOCH};
use sunrise_abi::ClockSpec;

/// Timers have whole milliseconds, and one that fires too early would show the old second again.
const PAST_THE_SECOND: Duration = Duration::from_millis(1);

pub fn unix_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |since| since.as_secs_f64() * 1000.0)
}

/// The time on the clock, in milliseconds.
pub fn clock_value(clock: &ClockSpec, now_ms: f64) -> f64 {
    let passed = if clock.running {
        (now_ms - clock.at_ms).max(0.0) * clock.rate.max(0.0)
    } else {
        0.0
    };
    let value = match clock.to_ms {
        Some(to) if counts_down(clock) => (clock.from_ms - passed).max(to),
        Some(to) => (clock.from_ms + passed).min(to),
        None => clock.from_ms + passed,
    };
    value.max(0.0)
}

pub fn clock_text(clock: &ClockSpec, now_ms: f64) -> String {
    format_clock(shown_seconds(clock, clock_value(clock, now_ms)))
}

/// `3:07`, or `1:02:45` from an hour on.
pub fn format_clock(seconds: f64) -> String {
    let seconds = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

/// How long until the clock shows another second or gets to its end. None if it stands still.
pub fn next_clock_change(clock: &ClockSpec, now_ms: f64) -> Option<Duration> {
    if !clock.running {
        return None;
    }
    let value = clock_value(clock, now_ms);
    let shown_ms = shown_seconds(clock, value) * 1000.0;
    let (left, to_end) = if counts_down(clock) {
        (value - (shown_ms - 1000.0), clock.to_ms.map(|to| value - to.max(0.0)))
    } else {
        (shown_ms + 1000.0 - value, clock.to_ms.map(|to| to - value))
    };
    let left = to_end.map_or(left, |to_end| left.min(to_end));
    if left <= 0.0 {
        return None;
    }
    let until_start = (clock.at_ms - now_ms).max(0.0);
    let delay = Duration::try_from_secs_f64((left / clock.rate + until_start) / 1000.0).ok()?;
    Some(delay.saturating_add(PAST_THE_SECOND))
}

fn counts_down(clock: &ClockSpec) -> bool {
    clock.to_ms.is_some_and(|to| to < clock.from_ms)
}

/// A countdown shows a second until it is over, so that it says 0:00 only at the end.
fn shown_seconds(clock: &ClockSpec, value_ms: f64) -> f64 {
    if counts_down(clock) {
        (value_ms / 1000.0).ceil()
    } else {
        (value_ms / 1000.0).floor()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(from_ms: f64, to_ms: Option<f64>) -> ClockSpec {
        ClockSpec {
            from_ms,
            to_ms,
            at_ms: 50_000.0,
            rate: 1.0,
            running: true,
        }
    }

    fn change_ms(clock: &ClockSpec, now_ms: f64) -> Option<u128> {
        next_clock_change(clock, now_ms).map(|delay| delay.as_millis())
    }

    #[test]
    fn counts_up_and_stops_at_the_end() {
        let song = clock(185_400.0, Some(187_500.0));
        assert_eq!(clock_text(&song, 50_000.0), "3:05");
        assert_eq!(change_ms(&song, 50_000.0), Some(601));
        assert_eq!(clock_text(&song, 50_600.0), "3:06");
        assert_eq!(clock_text(&song, 51_600.0), "3:07");
        assert_eq!(change_ms(&song, 51_600.0), Some(501), "the end comes before the next second");
        assert_eq!(clock_text(&song, 90_000.0), "3:07");
        assert_eq!(change_ms(&song, 90_000.0), None);
    }

    #[test]
    fn counts_down_to_zero() {
        let left = clock(2_000.0, Some(0.0));
        assert_eq!(clock_text(&left, 50_000.0), "0:02");
        assert_eq!(change_ms(&left, 50_000.0), Some(1001));
        assert_eq!(clock_text(&left, 50_999.0), "0:02");
        assert_eq!(clock_text(&left, 51_000.0), "0:01");
        assert_eq!(clock_text(&left, 52_000.0), "0:00");
        assert_eq!(change_ms(&left, 52_000.0), None);
    }

    #[test]
    fn a_stopped_clock_stands_still() {
        let paused = ClockSpec {
            running: false,
            ..clock(65_900.0, None)
        };
        assert_eq!(clock_text(&paused, 9_999_999.0), "1:05");
        assert_eq!(change_ms(&paused, 9_999_999.0), None);
    }

    #[test]
    fn speed_and_a_later_start_count() {
        let fast = ClockSpec {
            rate: 2.0,
            ..clock(0.0, None)
        };
        assert_eq!(clock_text(&fast, 53_000.0), "0:06");
        assert_eq!(change_ms(&fast, 53_000.0), Some(501));
        assert_eq!(clock_text(&fast, 49_000.0), "0:00");
        assert_eq!(change_ms(&fast, 49_000.0), Some(1501));
        for rate in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e-300] {
            let odd = ClockSpec {
                rate,
                ..clock(5_000.0, None)
            };
            let _ = (clock_text(&odd, 60_000.0), change_ms(&odd, 60_000.0));
        }
    }

    #[test]
    fn a_view_wakes_for_its_soonest_change() {
        let mut engine = crate::animations::MotionTrackEngine::new();
        let ms = Duration::from_millis;
        engine.wake_after(ms(5));
        engine.begin_pass("panel");
        assert_eq!(engine.next_wake(), None, "asked for outside of the pass");
        engine.wake_after(ms(900));
        engine.wake_after(ms(300));
        engine.wake_after(ms(700));
        assert_eq!(engine.next_wake(), Some(ms(300)));
        assert!(!engine.end_pass(true), "waiting is no reason to render every frame");
    }

    #[test]
    fn hours_get_their_own_place() {
        assert_eq!(format_clock(0.0), "0:00");
        assert_eq!(format_clock(3599.0), "59:59");
        assert_eq!(format_clock(3765.0), "1:02:45");
        assert_eq!(format_clock(-3.0), "0:00");
    }
}
