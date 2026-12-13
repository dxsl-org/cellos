//! Wall clock for file modification times, and the civil-date conversion FAT
//! directory entries need.
//!
//! The cell reads the RTC through `GetTime` (already in its allowlist). A
//! machine without an RTC answers 0, which every backend treats as "no time":
//! the recorded times are left as they were rather than set to 1970.

/// Nanoseconds since the Unix epoch, or 0 when the machine has no clock.
#[cfg(target_os = "none")]
pub(crate) fn now_ns() -> u64 {
    ostd::syscall::sys_get_wall_time()
}

#[cfg(not(target_os = "none"))]
std::thread_local! {
    // Per thread: host tests run in parallel and each sets its own clock.
    static HOST_NOW: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

/// Host tests: the value [`set_host_now`] last stored on this thread (0 until then).
#[cfg(not(target_os = "none"))]
pub(crate) fn now_ns() -> u64 {
    HOST_NOW.with(core::cell::Cell::get)
}

/// Host tests: make [`now_ns`] answer `ns` on this thread.
#[cfg(test)]
pub(crate) fn set_host_now(ns: u64) {
    HOST_NOW.with(|now| now.set(ns));
}

const NS_PER_SEC: u64 = 1_000_000_000;

/// Days since 1970-01-01 of the proleptic Gregorian date (Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `(year, month, day)` of `days` since 1970-01-01 (`civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A broken-down UTC time: year, month, day, hour, minute, second, millis.
pub(crate) type Civil = (u16, u16, u16, u16, u16, u16, u16);

/// `ns` since the epoch as UTC, clamped to what a FAT entry can hold
/// (1980-01-01 through 2107-12-31).
pub(crate) fn civil_from_ns(ns: u64) -> Civil {
    let secs = ns / NS_PER_SEC;
    let millis = ((ns % NS_PER_SEC) / 1_000_000) as u16;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    if year < 1980 {
        return (1980, 1, 1, 0, 0, 0, 0);
    }
    if year > 2107 {
        return (2107, 12, 31, 23, 59, 59, 0);
    }
    (
        year as u16,
        month as u16,
        day as u16,
        (rem / 3600) as u16,
        (rem % 3600 / 60) as u16,
        (rem % 60) as u16,
        millis,
    )
}

/// The epoch nanoseconds of a UTC civil time; 0 for an invalid date.
pub(crate) fn ns_from_civil(c: Civil) -> u64 {
    let (year, month, day, hour, min, sec, millis) = c;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return 0;
    }
    let days = days_from_civil(i64::from(year), u32::from(month), u32::from(day));
    let secs = days * 86_400 + i64::from(hour) * 3600 + i64::from(min) * 60 + i64::from(sec);
    u64::try_from(secs).map_or(0, |s| {
        s.saturating_mul(NS_PER_SEC)
            .saturating_add(u64::from(millis) * 1_000_000)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_round_trips_and_clamps_to_the_fat_range() {
        // 2026-12-13 08:30:15.250 UTC
        let ns = 1_797_150_615_250_000_000;
        let civil = civil_from_ns(ns);
        assert_eq!(civil, (2026, 12, 13, 8, 30, 15, 250));
        assert_eq!(ns_from_civil(civil), ns);
        // Leap day and the first day of a year.
        for c in [(2024, 2, 29, 0, 0, 0, 0), (2000, 1, 1, 23, 59, 58, 0)] {
            assert_eq!(civil_from_ns(ns_from_civil(c)), c);
        }
        assert_eq!(civil_from_ns(0), (1980, 1, 1, 0, 0, 0, 0));
        assert_eq!(civil_from_ns(u64::MAX).0, 2107);
        assert_eq!(ns_from_civil((2026, 13, 1, 0, 0, 0, 0)), 0);
    }
}
