//! `head`, `tail` and `sort` with their common flags (P3).
//!
//! The selection and ordering logic is pure (bytes in, bytes out) so it runs on the
//! host; the adapters read operands through [`crate::cmd_text::read_operand`] and
//! write exact bytes (a missing final newline stays missing).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::cmd_text::{fail, out, read_operand};

// ── head / tail ──────────────────────────────────────────────────────────────

/// What `head`/`tail` count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    Lines,
    Bytes,
}

/// `head`: the first `count` units, or (with `all_but`) all but the last `count`.
/// `tail`: the last `count` units, or (with `from_start`) from unit `count` on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub unit: Unit,
    pub count: usize,
    /// `head -n -N` / `tail -n +N`.
    pub signed: bool,
}

/// Parsed `head`/`tail` command line.
#[derive(Debug, PartialEq, Eq)]
pub struct HeadTail {
    pub span: Span,
    pub files: Vec<String>,
    /// `Some(true)` = `-v`, `Some(false)` = `-q`, `None` = headers with 2+ files.
    pub headers: Option<bool>,
    pub follow: bool,
    /// `tail -s`: seconds between `-f` polls.
    pub sleep_secs: u64,
}

/// Byte offsets where each line of `data` starts, plus `data.len()`.
fn line_starts(data: &[u8]) -> Vec<usize> {
    let mut starts = alloc::vec![0];
    for (i, &b) in data.iter().enumerate() {
        if b == b'\n' && i + 1 < data.len() {
            starts.push(i + 1);
        }
    }
    if data.is_empty() {
        starts.clear();
    }
    starts.push(data.len());
    starts
}

/// The bytes `head` prints from `data`.
pub fn head_bytes(data: &[u8], span: Span) -> &[u8] {
    let end = match span.unit {
        Unit::Bytes if span.signed => data.len().saturating_sub(span.count),
        Unit::Bytes => span.count.min(data.len()),
        Unit::Lines => {
            let starts = line_starts(data);
            let lines = starts.len() - 1;
            let keep = if span.signed {
                lines.saturating_sub(span.count)
            } else {
                span.count.min(lines)
            };
            starts[keep]
        }
    };
    &data[..end]
}

/// The bytes `tail` prints from `data`.
pub fn tail_bytes(data: &[u8], span: Span) -> &[u8] {
    let start = match span.unit {
        Unit::Bytes if span.signed => span.count.saturating_sub(1).min(data.len()),
        Unit::Bytes => data.len().saturating_sub(span.count),
        Unit::Lines => {
            let starts = line_starts(data);
            let lines = starts.len() - 1;
            let skip = if span.signed {
                span.count.saturating_sub(1).min(lines)
            } else {
                lines.saturating_sub(span.count)
            };
            starts[skip]
        }
    };
    &data[start..]
}

fn parse_count(text: &str, tail: bool) -> Option<(usize, bool)> {
    let (signed, digits) = match text.as_bytes().first() {
        Some(b'+') if tail => (true, &text[1..]),
        Some(b'-') if !tail => (true, &text[1..]),
        Some(b'+' | b'-') => (false, &text[1..]),
        _ => (false, text),
    };
    let (digits, scale) = match digits.as_bytes().last() {
        Some(b'k' | b'K') => (&digits[..digits.len() - 1], 1024),
        Some(b'M') => (&digits[..digits.len() - 1], 1024 * 1024),
        Some(b'b') => (&digits[..digits.len() - 1], 512),
        _ => (digits, 1),
    };
    let count: usize = digits.parse().ok()?;
    Some((count.checked_mul(scale)?, signed))
}

/// Parse `head` (`tail == false`) or `tail` arguments.
///
/// # Errors
/// The diagnostic for a bad count or an unknown flag.
pub fn parse_head_tail(args: &[String], tail: bool) -> Result<HeadTail, String> {
    let name = if tail { "tail" } else { "head" };
    let mut parsed = HeadTail {
        span: Span {
            unit: Unit::Lines,
            count: 10,
            signed: false,
        },
        files: Vec::new(),
        headers: None,
        follow: false,
        sleep_secs: 1,
    };
    let mut it = args.iter();
    let mut flags_done = false;
    while let Some(arg) = it.next() {
        if flags_done || arg == "-" || !arg.starts_with('-') && !(tail && arg.starts_with('+')) {
            parsed.files.push(arg.clone());
            continue;
        }
        let (flag, inline) = match arg.as_str() {
            "--" => {
                flags_done = true;
                continue;
            }
            "-q" | "--quiet" | "--silent" => {
                parsed.headers = Some(false);
                continue;
            }
            "-v" | "--verbose" => {
                parsed.headers = Some(true);
                continue;
            }
            "-f" | "-F" | "--follow" if tail => {
                parsed.follow = true;
                continue;
            }
            a if a.starts_with("--lines=") => ('n', Some(&a[8..])),
            a if a.starts_with("--bytes=") => ('c', Some(&a[8..])),
            a if a.starts_with("-n") || a.starts_with("-c") || tail && a.starts_with("-s") => {
                let flag = a.as_bytes()[1] as char;
                (flag, (a.len() > 2).then(|| &a[2..]))
            }
            // `-5` and (tail) `+5`: a line count.
            a if a.len() > 1 && a[1..].bytes().all(|b| b.is_ascii_digit()) => {
                ('n', Some(if a.starts_with('+') { a } else { &a[1..] }))
            }
            _ => return Err(format!("{name}: invalid option '{arg}'")),
        };
        let value = match inline {
            Some(value) => value,
            None => it
                .next()
                .ok_or_else(|| format!("{name}: option requires an argument -- '{flag}'"))?,
        };
        if flag == 's' {
            parsed.sleep_secs = value
                .parse()
                .ok()
                .filter(|&s| s > 0)
                .ok_or_else(|| format!("{name}: invalid number of seconds: '{value}'"))?;
            continue;
        }
        let (count, signed) = parse_count(value, tail).ok_or_else(|| {
            let what = if flag == 'n' { "lines" } else { "bytes" };
            format!("{name}: invalid number of {what}: '{value}'")
        })?;
        parsed.span = Span {
            unit: if flag == 'n' {
                Unit::Lines
            } else {
                Unit::Bytes
            },
            count,
            signed,
        };
    }
    Ok(parsed)
}

/// `head [-n [-]N] [-c [-]N] [-q|-v] [FILE...]`.
pub fn cmd_head(args: &[String]) -> i32 {
    head_tail(args, false)
}

/// `tail [-n [+]N] [-c [+]N] [-f] [-s SECS] [-q|-v] [FILE...]`.
pub fn cmd_tail(args: &[String]) -> i32 {
    head_tail(args, true)
}

fn head_tail(args: &[String], tail: bool) -> i32 {
    let name = if tail { "tail" } else { "head" };
    let parsed = match parse_head_tail(args, tail) {
        Ok(parsed) => parsed,
        Err(why) => return fail(&why, 1),
    };
    let files: Vec<String> = if parsed.files.is_empty() {
        alloc::vec![String::from("-")]
    } else {
        parsed.files.clone()
    };
    if parsed.follow && files.iter().any(|f| f == "-") {
        return fail("tail: -f follows files, not standard input", 1);
    }
    if parsed.follow && !crate::executor::interactive_terminal() {
        return fail(
            "tail: -f needs the interactive terminal (not a pipe or redirect)",
            1,
        );
    }
    let headers = parsed.headers.unwrap_or(files.len() > 1);
    let mut status = 0;
    let mut sizes = Vec::new();
    for (i, file) in files.iter().enumerate() {
        let data = match read_operand(name, file) {
            Ok(data) => data,
            Err(why) => {
                status = fail(&why, 1);
                sizes.push(None);
                continue;
            }
        };
        // `-f` shows output as it comes, so nothing waits in the command's capture.
        let emit = |bytes: &[u8]| {
            if parsed.follow {
                crate::executor::shell_console(&String::from_utf8_lossy(bytes));
            } else {
                out(bytes);
            }
        };
        if headers {
            let label = if file == "-" { "standard input" } else { file };
            emit(format!("{}==> {label} <==\n", if i > 0 { "\n" } else { "" }).as_bytes());
        }
        let picked = if tail {
            tail_bytes(&data, parsed.span)
        } else {
            head_bytes(&data, parsed.span)
        };
        emit(picked);
        sizes.push(Some(data.len()));
    }
    if parsed.follow {
        return follow(&files, sizes, headers, parsed.sleep_secs).max(status);
    }
    status
}

/// `tail -f`: poll each file every `secs` and print what was appended until Ctrl-C.
fn follow(files: &[String], mut sizes: Vec<Option<usize>>, headers: bool, secs: u64) -> i32 {
    let latch = crate::executor::job_latch();
    let mut last_shown: Option<usize> = (!files.is_empty()).then(|| files.len() - 1);
    loop {
        if crate::top::wait_until(secs * 1_000_000_000, &mut || latch.poll_now())
            == crate::top::Waited::Interrupted
        {
            crate::executor::shell_console("^C\n");
            return crate::typed::INTERRUPTED_STATUS;
        }
        for (i, file) in files.iter().enumerate() {
            let resolved = crate::cmd_fs::resolve_shell_path(file);
            let Some((size, false)) = crate::cmd_fs::stat_file_vfs(&resolved) else {
                continue;
            };
            let known = sizes[i].unwrap_or(0);
            if size == known {
                continue;
            }
            let Ok(data) = crate::cmd_fs::read_path_bytes_exact(&resolved) else {
                continue;
            };
            let mut text = String::new();
            if headers && last_shown != Some(i) {
                text.push_str(&format!("\n==> {file} <==\n"));
            }
            if data.len() < known {
                crate::executor::shell_console(&format!("tail: {file}: file truncated\n"));
                text.push_str(&String::from_utf8_lossy(&data));
            } else {
                text.push_str(&String::from_utf8_lossy(&data[known..]));
            }
            crate::executor::shell_console(&text);
            sizes[i] = Some(data.len());
            last_shown = Some(i);
        }
    }
}

// ── sort ─────────────────────────────────────────────────────────────────────

/// Per-key (or global) ordering options.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Order {
    pub numeric: bool,
    pub human: bool,
    pub version: bool,
    pub fold: bool,
    pub blanks: bool,
    pub reverse: bool,
}

impl Order {
    fn merge(self, other: Order) -> Order {
        Order {
            numeric: self.numeric || other.numeric,
            human: self.human || other.human,
            version: self.version || other.version,
            fold: self.fold || other.fold,
            blanks: self.blanks || other.blanks,
            reverse: self.reverse || other.reverse,
        }
    }

    fn any(&self) -> bool {
        *self != Order::default()
    }

    /// Apply one option letter; `false` when it is not one.
    fn set(&mut self, letter: char) -> bool {
        match letter {
            'n' => self.numeric = true,
            'h' => self.human = true,
            'V' => self.version = true,
            'f' => self.fold = true,
            'b' => self.blanks = true,
            'r' => self.reverse = true,
            _ => return false,
        }
        true
    }
}

/// `-k F1[.C1][OPTS][,F2[.C2][OPTS]]` (fields and characters count from 1; a
/// missing end is the end of the line, end character 0 the end of field F2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub start_field: usize,
    pub start_char: usize,
    pub end_field: Option<usize>,
    pub end_char: usize,
    pub order: Order,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct SortPlan {
    pub keys: Vec<Key>,
    pub order: Order,
    pub separator: Option<u8>,
    pub unique: bool,
    pub stable: bool,
    pub check: bool,
    pub zero: bool,
    pub output: Option<String>,
    pub files: Vec<String>,
}

fn parse_key_pos(text: &str, end: bool) -> Option<(usize, usize, Order)> {
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (pos, opts) = text.split_at(split);
    let mut order = Order::default();
    if !opts.chars().all(|c| order.set(c)) {
        return None;
    }
    let (field, ch) = match pos.split_once('.') {
        Some((field, ch)) => (field.parse().ok()?, ch.parse().ok()?),
        None => (pos.parse().ok()?, if end { 0 } else { 1 }),
    };
    if field == 0 || !end && ch == 0 {
        return None;
    }
    Some((field, ch, order))
}

fn parse_key(text: &str) -> Option<Key> {
    let (start, end) = match text.split_once(',') {
        Some((start, end)) => (start, Some(end)),
        None => (text, None),
    };
    let (start_field, start_char, mut order) = parse_key_pos(start, false)?;
    let (end_field, end_char) = match end {
        Some(end) => {
            let (field, ch, end_order) = parse_key_pos(end, true)?;
            order = order.merge(end_order);
            (Some(field), ch)
        }
        None => (None, 0),
    };
    Some(Key {
        start_field,
        start_char,
        end_field,
        end_char,
        order,
    })
}

/// Parse `sort` arguments.
///
/// # Errors
/// The diagnostic for a bad key, separator or flag.
pub fn parse_sort(args: &[String]) -> Result<SortPlan, String> {
    let mut plan = SortPlan::default();
    let mut it = args.iter();
    let mut flags_done = false;
    while let Some(arg) = it.next() {
        if flags_done || arg == "-" || !arg.starts_with('-') {
            plan.files.push(arg.clone());
            continue;
        }
        if arg == "--" {
            flags_done = true;
            continue;
        }
        let long = match arg.as_str() {
            "--numeric-sort" => Some('n'),
            "--human-numeric-sort" => Some('h'),
            "--version-sort" => Some('V'),
            "--ignore-case" => Some('f'),
            "--reverse" => Some('r'),
            "--unique" => Some('u'),
            "--stable" => Some('s'),
            "--check" => Some('c'),
            "--zero-terminated" => Some('z'),
            _ => None,
        };
        let letters: Vec<char> = match long {
            Some(letter) => alloc::vec![letter],
            None if arg.starts_with("--") => {
                return Err(format!("sort: unrecognized option '{arg}'"))
            }
            None => arg[1..].chars().collect(),
        };
        let mut i = 0;
        while i < letters.len() {
            let letter = letters[i];
            i += 1;
            if plan.order.set(letter) {
                continue;
            }
            match letter {
                'u' => plan.unique = true,
                's' => plan.stable = true,
                'c' => plan.check = true,
                'z' => plan.zero = true,
                'k' | 't' | 'o' => {
                    let rest: String = letters[i..].iter().collect();
                    i = letters.len();
                    let value = if rest.is_empty() {
                        it.next().cloned().ok_or_else(|| {
                            format!("sort: option requires an argument -- '{letter}'")
                        })?
                    } else {
                        rest
                    };
                    match letter {
                        'k' => plan.keys.push(
                            parse_key(&value)
                                .ok_or_else(|| format!("sort: invalid key '{value}'"))?,
                        ),
                        't' => {
                            let value = if value == "\\t" {
                                String::from("\t")
                            } else {
                                value
                            };
                            if value.len() != 1 {
                                return Err(String::from("sort: the separator must be one byte"));
                            }
                            plan.separator = Some(value.as_bytes()[0]);
                        }
                        _ => plan.output = Some(value),
                    }
                }
                other => return Err(format!("sort: invalid option -- '{other}'")),
            }
        }
    }
    Ok(plan)
}

/// Byte ranges of the fields of `line`: split at `sep`, or (without one) at each
/// blank-to-nonblank boundary with the blanks kept at the front of the field.
fn fields(line: &[u8], sep: Option<u8>) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    match sep {
        Some(sep) => {
            let mut start = 0;
            for (i, &b) in line.iter().enumerate() {
                if b == sep {
                    out.push((start, i));
                    start = i + 1;
                }
            }
            out.push((start, line.len()));
        }
        None => {
            let mut start = 0;
            let mut i = 0;
            while i < line.len() {
                while i < line.len() && matches!(line[i], b' ' | b'\t') {
                    i += 1;
                }
                while i < line.len() && !matches!(line[i], b' ' | b'\t') {
                    i += 1;
                }
                out.push((start, i));
                start = i;
            }
            if out.is_empty() {
                out.push((0, 0));
            }
        }
    }
    out
}

fn skip_blanks(text: &[u8]) -> &[u8] {
    let n = text
        .iter()
        .take_while(|b| matches!(b, b' ' | b'\t'))
        .count();
    &text[n..]
}

/// The bytes of `line` that `key` compares.
pub fn key_slice<'a>(line: &'a [u8], key: &Key, sep: Option<u8>, global_blanks: bool) -> &'a [u8] {
    let fs = fields(line, sep);
    let blanks = key.order.blanks || !key.order.any() && global_blanks;
    let Some(&(fs_start, fs_end)) = fs.get(key.start_field - 1) else {
        return &[];
    };
    let mut field = &line[fs_start..fs_end];
    if blanks {
        field = skip_blanks(field);
    }
    let start = (fs_end - field.len() + key.start_char - 1).min(fs_end);
    let end = match key.end_field {
        None => line.len(),
        Some(end_field) => match fs.get(end_field - 1) {
            None => line.len(),
            Some(&(es, ee)) => {
                if key.end_char == 0 {
                    ee
                } else {
                    let mut f = &line[es..ee];
                    if blanks {
                        f = skip_blanks(f);
                    }
                    (ee - f.len() + key.end_char).min(ee)
                }
            }
        },
    };
    if end <= start {
        &[]
    } else {
        &line[start..end]
    }
}

/// The leading number of `text` (blanks, `-`, digits, one `.` fraction); none is 0.
fn numeric_value(text: &[u8]) -> f64 {
    let t = skip_blanks(text);
    let mut end = usize::from(t.first() == Some(&b'-'));
    let mut seen_dot = false;
    while end < t.len() {
        match t[end] {
            b'0'..=b'9' => {}
            b'.' if !seen_dot => seen_dot = true,
            _ => break,
        }
        end += 1;
    }
    core::str::from_utf8(&t[..end])
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.0)
}

/// `-h`: the leading number scaled by its SI suffix (K M G T P E, powers of 1024).
fn human_value(text: &[u8]) -> f64 {
    let t = skip_blanks(text);
    let digits = t
        .iter()
        .take_while(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-'))
        .count();
    let scale = match t.get(digits).map(u8::to_ascii_uppercase) {
        Some(b'K') => 1,
        Some(b'M') => 2,
        Some(b'G') => 3,
        Some(b'T') => 4,
        Some(b'P') => 5,
        Some(b'E') => 6,
        _ => 0,
    };
    let mut value = numeric_value(t);
    for _ in 0..scale {
        value *= 1024.0;
    }
    value
}

/// `-V`: digit runs compare as numbers, everything else byte by byte.
pub fn version_cmp(a: &[u8], b: &[u8]) -> Ordering {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i].is_ascii_digit() && b[j].is_ascii_digit() {
            let si = i;
            while i < a.len() && a[i].is_ascii_digit() {
                i += 1;
            }
            let sj = j;
            while j < b.len() && b[j].is_ascii_digit() {
                j += 1;
            }
            let na = &a[si..i];
            let nb = &b[sj..j];
            let za = na.iter().take_while(|&&d| d == b'0').count();
            let zb = nb.iter().take_while(|&&d| d == b'0').count();
            let (na, nb) = (&na[za..], &nb[zb..]);
            let ord = na.len().cmp(&nb.len()).then_with(|| na.cmp(nb));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            if a[i] != b[j] {
                return a[i].cmp(&b[j]);
            }
            i += 1;
            j += 1;
        }
    }
    (a.len() - i).cmp(&(b.len() - j))
}

fn compare_with(a: &[u8], b: &[u8], order: &Order) -> Ordering {
    let ord = if order.numeric {
        numeric_value(a)
            .partial_cmp(&numeric_value(b))
            .unwrap_or(Ordering::Equal)
    } else if order.human {
        human_value(a)
            .partial_cmp(&human_value(b))
            .unwrap_or(Ordering::Equal)
    } else if order.version {
        version_cmp(a, b)
    } else if order.fold {
        a.iter()
            .map(u8::to_ascii_uppercase)
            .cmp(b.iter().map(u8::to_ascii_uppercase))
    } else if order.blanks {
        skip_blanks(a).cmp(skip_blanks(b))
    } else {
        a.cmp(b)
    };
    if order.reverse {
        ord.reverse()
    } else {
        ord
    }
}

/// Compare by the keys (or the whole line without keys) only.
fn key_cmp(plan: &SortPlan, a: &[u8], b: &[u8]) -> Ordering {
    if plan.keys.is_empty() {
        return compare_with(a, b, &plan.order);
    }
    for key in &plan.keys {
        let order = if key.order.any() {
            key.order
        } else {
            plan.order
        };
        let ka = key_slice(a, key, plan.separator, plan.order.blanks);
        let kb = key_slice(b, key, plan.separator, plan.order.blanks);
        let ord = compare_with(ka, kb, &order);
        if ord != Ordering::Equal {
            return ord;
        }
    }
    Ordering::Equal
}

/// The full order: keys, then (unless `-s`/`-u`) the whole line byte by byte.
fn line_cmp(plan: &SortPlan, a: &[u8], b: &[u8]) -> Ordering {
    let ord = key_cmp(plan, a, b);
    if ord != Ordering::Equal || plan.stable || plan.unique {
        return ord;
    }
    let last = a.cmp(b);
    if plan.order.reverse {
        last.reverse()
    } else {
        last
    }
}

/// Split `data` into records at `\n` (or NUL with `-z`).
pub fn records(data: &[u8], zero: bool) -> Vec<&[u8]> {
    let end = if zero { 0 } else { b'\n' };
    let body = data.strip_suffix(&[end]).unwrap_or(data);
    if data.is_empty() {
        return Vec::new();
    }
    body.split(|&b| b == end).collect()
}

/// Sorted (and with `-u` deduplicated) records.
pub fn sort_records<'a>(plan: &SortPlan, mut lines: Vec<&'a [u8]>) -> Vec<&'a [u8]> {
    lines.sort_by(|a, b| line_cmp(plan, a, b));
    if plan.unique {
        lines.dedup_by(|b, a| key_cmp(plan, a, b) == Ordering::Equal);
    }
    lines
}

/// `-c`: the 1-based number and text of the first record out of order.
pub fn first_disorder<'a>(plan: &SortPlan, lines: &[&'a [u8]]) -> Option<(usize, &'a [u8])> {
    lines.windows(2).enumerate().find_map(|(i, pair)| {
        let ord = line_cmp(plan, pair[0], pair[1]);
        let bad = ord == Ordering::Greater || plan.unique && ord == Ordering::Equal;
        bad.then_some((i + 2, pair[1]))
    })
}

/// `sort [-bfhnrsuVz] [-c] [-k KEY]... [-t SEP] [-o FILE] [FILE...]`.
pub fn cmd_sort(args: &[String]) -> i32 {
    let plan = match parse_sort(args) {
        Ok(plan) => plan,
        Err(why) => return fail(&why, 2),
    };
    let files = if plan.files.is_empty() {
        alloc::vec![String::from("-")]
    } else {
        plan.files.clone()
    };
    let mut data = Vec::new();
    for file in &files {
        match read_operand("sort", file) {
            Ok(mut bytes) => {
                let end = if plan.zero { 0 } else { b'\n' };
                if !bytes.is_empty() && bytes.last() != Some(&end) {
                    bytes.push(end);
                }
                data.extend(bytes);
            }
            Err(why) => return fail(&why, 2),
        }
    }
    let lines = records(&data, plan.zero);
    if plan.check {
        return match first_disorder(&plan, &lines) {
            Some((n, line)) => {
                let name = if files.len() == 1 {
                    files[0].as_str()
                } else {
                    "-"
                };
                fail(
                    &format!(
                        "sort: {name}:{n}: disorder: {}",
                        String::from_utf8_lossy(line)
                    ),
                    1,
                )
            }
            None => 0,
        };
    }
    let end = if plan.zero { 0 } else { b'\n' };
    let mut sorted = Vec::with_capacity(data.len());
    for line in sort_records(&plan, lines) {
        sorted.extend_from_slice(line);
        sorted.push(end);
    }
    match &plan.output {
        Some(path) => {
            let resolved = crate::cmd_fs::resolve_shell_path(path);
            if crate::cmd_fs::write_file(&resolved, &sorted) {
                0
            } else {
                fail(&format!("sort: cannot write '{path}'"), 2)
            }
        }
        None => {
            out(&sorted);
            0
        }
    }
}

#[cfg(test)]
#[path = "cmd_filter/tests.rs"]
mod tests;
