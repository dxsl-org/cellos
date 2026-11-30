//! The clock Python reads (`time.time`, `datetime.now`, `date.today`), in UTC.
//!
//! The PAL has no `SystemTime`, so the session runs with
//! `DateTimeSource::CallHost` and the cell answers each read. The RTC may tick
//! in whole seconds (or be absent, reading 0), so it is sampled once at start
//! and advanced by the monotonic timer: readings never go backwards and keep
//! sub-second resolution.

use monty_types::{MontyDate, MontyDateTime, MontyObject, MontyTimeZone};

pub struct Clock {
    wall_at_start_ns: u64,
    monotonic_at_start_ns: u64,
}

impl Clock {
    /// `wall_ns`: the RTC (0 when absent); `monotonic_ns`: the timer, both now.
    pub fn new(wall_ns: u64, monotonic_ns: u64) -> Self {
        Self {
            wall_at_start_ns: wall_ns,
            monotonic_at_start_ns: monotonic_ns,
        }
    }

    /// Nanoseconds since the Unix epoch at the monotonic reading `monotonic_ns`.
    pub fn unix_ns(&self, monotonic_ns: u64) -> u64 {
        self.wall_at_start_ns
            .saturating_add(monotonic_ns.saturating_sub(self.monotonic_at_start_ns))
    }
}

/// `time.time()` and every other `time` clock read: float seconds.
pub fn time_reply(unix_ns: u64) -> MontyObject {
    MontyObject::float(unix_ns as f64 / 1e9)
}

pub fn today_reply(unix_ns: u64) -> MontyObject {
    let (year, month, day) = civil_date(unix_ns / 1_000_000_000 / 86_400);
    MontyObject::date(MontyDate { year, month, day })
}

/// `datetime.now(tz)`: naive UTC without `tz`, else aware in `tz`'s offset.
pub fn now_reply(unix_ns: u64, tz: Option<MontyTimeZone>) -> MontyObject {
    MontyObject::datetime(local_datetime(unix_ns, tz))
}

fn local_datetime(unix_ns: u64, tz: Option<MontyTimeZone>) -> MontyDateTime {
    let offset = tz.as_ref().map_or(0, |tz| i64::from(tz.offset_seconds));
    let local_ns = (unix_ns as i128 + i128::from(offset) * 1_000_000_000).max(0) as u64;
    let secs = local_ns / 1_000_000_000;
    let (year, month, day) = civil_date(secs / 86_400);
    let in_day = secs % 86_400;
    MontyDateTime {
        year,
        month,
        day,
        hour: (in_day / 3600) as u8,
        minute: (in_day / 60 % 60) as u8,
        second: (in_day % 60) as u8,
        microsecond: (local_ns % 1_000_000_000 / 1000) as u32,
        offset_seconds: tz.as_ref().map(|tz| tz.offset_seconds),
        timezone_name: tz.and_then(|tz| tz.name),
    }
}

/// Gregorian (year, month, day) of `days` since 1970-01-01 (Howard Hinnant's
/// `civil_from_days`).
fn civil_date(days: u64) -> (i32, u8, u8) {
    let z = days as i64 + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year as i32, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_dates() {
        assert_eq!(civil_date(0), (1970, 1, 1));
        assert_eq!(civil_date(11_016), (2000, 2, 29));
        assert_eq!(civil_date(20_422), (2025, 11, 30));
        assert_eq!(civil_date(20_454), (2026, 1, 1));
    }

    #[test]
    fn the_clock_advances_with_the_timer() {
        let clock = Clock::new(5_000_000_000, 100);
        assert_eq!(clock.unix_ns(100), 5_000_000_000);
        assert_eq!(clock.unix_ns(600), 5_000_000_500);
        // A missing RTC still gives a clock that moves.
        assert_eq!(Clock::new(0, 10).unix_ns(1_000_000_010), 1_000_000_000);
    }

    #[test]
    fn now_applies_the_offset() {
        // 2025-11-30 23:30:00.25 UTC.
        let ns = (20_422 * 86_400 + 23 * 3600 + 30 * 60) * 1_000_000_000 + 250_000_000;
        let tz = MontyTimeZone {
            offset_seconds: 3600,
            name: Some("CET".into()),
        };
        let dt = local_datetime(ns, Some(tz));
        assert_eq!(
            (dt.year, dt.month, dt.day, dt.hour, dt.minute),
            (2025, 12, 1, 0, 30)
        );
        assert_eq!((dt.microsecond, dt.offset_seconds), (250_000, Some(3600)));
        let naive = local_datetime(ns, None);
        assert_eq!(
            (naive.day, naive.hour, naive.offset_seconds),
            (30, 23, None)
        );
    }
}
