//! File modification times for the shell tools (P4): calendar conversion (UTC; the
//! system keeps no time zone), the `ls -l` and `stat` renderings, `touch -d`/`-t`
//! parsing and the `find -mtime`/`-mmin` age test.
//!
//! Times are nanoseconds since the Unix epoch, as the VFS `StatEx` reply carries
//! them; 0 means "the backend keeps none" and renders as unknown.

extern crate alloc;
use alloc::format;
use alloc::string::String;

const NS: u64 = 1_000_000_000;
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// `ls -l` shows the year instead of the clock for files older (or newer) than this.
const RECENT_NS: u64 = 182 * 86_400 * NS;

/// A UTC calendar time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// Days since 1970-01-01 of a proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = i64::from(if month > 2 { month - 3 } else { month + 9 });
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The calendar time of `ns` since the epoch.
pub fn civil(ns: u64) -> Civil {
    let secs = ns / NS;
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    Civil {
        year: yoe + era * 400 + i64::from(month <= 2),
        month,
        day,
        hour: (rest / 3600) as u32,
        minute: (rest % 3600 / 60) as u32,
        second: (rest % 60) as u32,
    }
}

/// Nanoseconds since the epoch of a calendar time; `None` when a field is out of
/// range or the time is before 1970.
pub fn from_civil(c: Civil) -> Option<u64> {
    let valid = (1..=12).contains(&c.month)
        && (1..=31).contains(&c.day)
        && c.hour < 24
        && c.minute < 60
        && c.second < 61;
    if !valid {
        return None;
    }
    let days = days_from_civil(c.year, c.month, c.day);
    // Reject a day past the end of its month (Feb 30 would roll into March).
    if civil(u64::try_from(days).ok()? * 86_400 * NS).day != c.day {
        return None;
    }
    let secs =
        days * 86_400 + i64::from(c.hour) * 3600 + i64::from(c.minute) * 60 + i64::from(c.second);
    u64::try_from(secs).ok()?.checked_mul(NS)
}

/// The 12-column `ls -l` time: `Dec 14 09:31` when within about six months of
/// `now_ns`, else `Dec 14  2025`; blanks when the time is unknown (0).
pub fn ls_time(mtime_ns: u64, now_ns: u64) -> String {
    if mtime_ns == 0 {
        return String::from("            ");
    }
    let c = civil(mtime_ns);
    let month = MONTHS[(c.month - 1) as usize];
    if now_ns != 0 && now_ns.abs_diff(mtime_ns) > RECENT_NS {
        format!("{month} {:>2} {:>5}", c.day, c.year)
    } else {
        format!("{month} {:>2} {:02}:{:02}", c.day, c.hour, c.minute)
    }
}

/// The `stat` time: `2026-12-14 09:31:05.000000123 +0000`, or `-` when unknown.
pub fn stat_time(mtime_ns: u64) -> String {
    if mtime_ns == 0 {
        return String::from("-");
    }
    let c = civil(mtime_ns);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:09} +0000",
        c.year,
        c.month,
        c.day,
        c.hour,
        c.minute,
        c.second,
        mtime_ns % NS
    )
}

fn number(text: &str) -> Option<u32> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// `touch -d`: `@SECONDS`, `YYYY-MM-DD`, or that followed by ` HH:MM[:SS]` (a `T`
/// works as the separator too). UTC.
pub fn parse_date(text: &str) -> Option<u64> {
    let text = text.trim();
    if let Some(secs) = text.strip_prefix('@') {
        return secs.parse::<u64>().ok()?.checked_mul(NS);
    }
    let (date, clock) = match text.find([' ', 'T']) {
        Some(at) => (&text[..at], Some(text[at + 1..].trim())),
        None => (text, None),
    };
    let mut parts = date.split('-');
    let year = i64::from(number(parts.next()?)?);
    let month = number(parts.next()?)?;
    let day = number(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    let (hour, minute, second) = match clock {
        None => (0, 0, 0),
        Some(clock) => {
            let mut fields = clock.split(':');
            let hour = number(fields.next()?)?;
            let minute = number(fields.next()?)?;
            let second = fields.next().map_or(Some(0), number)?;
            if fields.next().is_some() {
                return None;
            }
            (hour, minute, second)
        }
    };
    from_civil(Civil {
        year,
        month,
        day,
        hour,
        minute,
        second,
    })
}

/// `touch -t [[CC]YY]MMDDhhmm[.ss]`. Without a year, the year of `now_ns`; a
/// two-digit year 69–99 is 19YY, else 20YY (POSIX).
pub fn parse_stamp(text: &str, now_ns: u64) -> Option<u64> {
    let (main, second) = match text.split_once('.') {
        Some((main, ss)) if ss.len() == 2 => (main, number(ss)?),
        Some(_) => return None,
        None => (text, 0),
    };
    if !main.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (year, rest) = match main.len() {
        8 => (civil(now_ns).year, main),
        10 => {
            let yy = i64::from(number(&main[..2])?);
            (if yy >= 69 { 1900 + yy } else { 2000 + yy }, &main[2..])
        }
        12 => (i64::from(number(&main[..4])?), &main[4..]),
        _ => return None,
    };
    from_civil(Civil {
        year,
        month: number(&rest[0..2])?,
        day: number(&rest[2..4])?,
        hour: number(&rest[4..6])?,
        minute: number(&rest[6..8])?,
        second,
    })
}

/// `find -mtime`/`-mmin`: the file's age in whole `unit_ns` (rounded down; a time
/// in the future is age 0) compared with `count`: `-1` less, `0` exactly, `1` more.
pub fn age_matches(mtime_ns: u64, now_ns: u64, unit_ns: u64, order: i8, count: u64) -> bool {
    let age = now_ns.saturating_sub(mtime_ns) / unit_ns;
    match order {
        -1 => age < count,
        0 => age == count,
        _ => age > count,
    }
}

/// Where `touch` takes the time from.
#[derive(Debug, PartialEq, Eq)]
pub enum TouchTime<'a> {
    /// The wall clock.
    Now,
    /// `-d`/`-t`: this time.
    At(u64),
    /// `-r FILE`: that file's time.
    Reference(&'a str),
}

/// Parsed `touch [-c] [-a|-m] [-d DATE|-t STAMP|-r FILE] PATH...`.
#[derive(Debug, PartialEq, Eq)]
pub struct TouchArgs<'a> {
    /// `-c`: never create a missing file.
    pub no_create: bool,
    pub time: TouchTime<'a>,
    pub paths: alloc::vec::Vec<&'a str>,
}

/// Parse `touch` words. `-a` is accepted and changes nothing: only the
/// modification time is kept. `now_ns` is the year for a `-t` stamp without one.
///
/// # Errors
/// The diagnostic for an unknown flag, a missing or unreadable time, or no path.
pub fn parse_touch<'a>(words: &[&'a str], now_ns: u64) -> Result<TouchArgs<'a>, String> {
    let mut args = TouchArgs {
        no_create: false,
        time: TouchTime::Now,
        paths: alloc::vec::Vec::new(),
    };
    let mut i = 0;
    let mut flags_done = false;
    while i < words.len() {
        let word = words[i];
        i += 1;
        if flags_done || word == "-" || !word.starts_with('-') {
            args.paths.push(word);
            continue;
        }
        if word == "--" {
            flags_done = true;
            continue;
        }
        let letters = &word[1..];
        for (at, c) in letters.char_indices() {
            match c {
                'c' => args.no_create = true,
                'a' | 'm' => {}
                'd' | 't' | 'r' => {
                    // The value is the rest of this word, else the next word.
                    let rest = &letters[at + 1..];
                    let value = if rest.is_empty() {
                        let value = *words.get(i).ok_or_else(|| {
                            format!("touch: option requires an argument -- '{c}'")
                        })?;
                        i += 1;
                        value
                    } else {
                        rest
                    };
                    args.time = match c {
                        'd' => TouchTime::At(
                            parse_date(value)
                                .ok_or_else(|| format!("touch: invalid date format '{value}'"))?,
                        ),
                        't' => TouchTime::At(
                            parse_stamp(value, now_ns)
                                .ok_or_else(|| format!("touch: invalid date format '{value}'"))?,
                        ),
                        _ => TouchTime::Reference(value),
                    };
                    break;
                }
                other => return Err(format!("touch: invalid option -- '{other}'")),
            }
        }
    }
    if args.paths.is_empty() {
        return Err(String::from("touch: missing file operand"));
    }
    Ok(args)
}

/// The wall clock in ns, 0 without an RTC.
pub fn now_ns() -> u64 {
    ostd::syscall::sys_get_wall_time()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: u64 = NS;

    #[test]
    fn civil_round_trips_known_dates() {
        let c = civil(0);
        assert_eq!((c.year, c.month, c.day, c.hour), (1970, 1, 1, 0));
        // 2000-02-29 12:34:56 UTC = 951827696.
        let leap = civil(951_827_696 * SEC);
        assert_eq!(
            leap,
            Civil {
                year: 2000,
                month: 2,
                day: 29,
                hour: 12,
                minute: 34,
                second: 56
            }
        );
        assert_eq!(from_civil(leap), Some(951_827_696 * SEC));
        for secs in [0u64, 86_399, 1_700_000_000, 4_102_444_800, 951_782_400] {
            assert_eq!(from_civil(civil(secs * SEC)), Some(secs * SEC), "{secs}");
        }
        assert_eq!(
            from_civil(Civil {
                day: 30,
                month: 2,
                ..leap
            }),
            None
        );
        assert_eq!(from_civil(Civil { month: 13, ..leap }), None);
        assert_eq!(from_civil(Civil { year: 1969, ..leap }), None);
    }

    #[test]
    fn ls_and_stat_renderings() {
        let t = 1_700_000_000 * SEC + 7; // 2023-11-14 22:13:20
        assert_eq!(ls_time(t, t), "Nov 14 22:13");
        assert_eq!(ls_time(t, t + 200 * 86_400 * SEC), "Nov 14  2023");
        assert_eq!(ls_time(t, 0), "Nov 14 22:13");
        assert_eq!(ls_time(0, t).len(), 12);
        assert_eq!(stat_time(t), "2023-11-14 22:13:20.000000007 +0000");
        assert_eq!(stat_time(0), "-");
    }

    #[test]
    fn touch_dates_and_stamps() {
        let t = 1_700_000_000 * SEC;
        assert_eq!(parse_date("@1700000000"), Some(t));
        assert_eq!(parse_date("2023-11-14 22:13:20"), Some(t));
        assert_eq!(parse_date("2023-11-14T22:13:20"), Some(t));
        assert_eq!(parse_date("2023-11-14 22:13"), Some(t - 20 * SEC));
        assert_eq!(parse_date("2023-11-14"), Some(t - 80_000 * SEC));
        for bad in [
            "",
            "yesterday",
            "2023-11",
            "2023-02-30",
            "2023-11-14 25:00",
            "@x",
        ] {
            assert_eq!(parse_date(bad), None, "{bad}");
        }
        assert_eq!(parse_stamp("202311142213.20", 0), Some(t));
        assert_eq!(parse_stamp("2311142213.20", 0), Some(t));
        assert_eq!(parse_stamp("11142213.20", t), Some(t));
        assert_eq!(parse_stamp("7001010000", 0), Some(0));
        for bad in ["1114221", "11142213.2", "1x142213", "13142213"] {
            assert_eq!(parse_stamp(bad, t), None, "{bad}");
        }
    }

    #[test]
    fn touch_flags() {
        let t = 1_700_000_000 * SEC;
        let parsed = parse_touch(&["-c", "-d", "@1700000000", "a", "b"], 0).unwrap();
        assert!(parsed.no_create);
        assert_eq!(parsed.time, TouchTime::At(t));
        assert_eq!(parsed.paths, ["a", "b"]);
        let parsed = parse_touch(&["-amt202311142213.20", "f"], 0).unwrap();
        assert_eq!(parsed.time, TouchTime::At(t));
        let parsed = parse_touch(&["-r", "ref", "--", "-x"], 0).unwrap();
        assert_eq!(parsed.time, TouchTime::Reference("ref"));
        assert_eq!(parsed.paths, ["-x"]);
        assert_eq!(parse_touch(&["f"], 0).unwrap().time, TouchTime::Now);
        for bad in [
            &[][..],
            &["-z", "f"],
            &["-d"],
            &["-d", "soon", "f"],
            &["-c"],
        ] {
            assert!(parse_touch(bad, 0).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn ages_round_down_and_compare() {
        let day = 86_400 * SEC;
        let now = 100 * day;
        assert!(age_matches(now - day - 1, now, day, 0, 1));
        assert!(age_matches(now - 2 * day, now, day, 1, 1));
        assert!(age_matches(now - 1, now, day, -1, 1));
        assert!(!age_matches(now - 3 * day, now, day, -1, 1));
        // Future times are age 0.
        assert!(age_matches(now + day, now, day, 0, 0));
    }
}
