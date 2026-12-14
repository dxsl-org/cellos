//! Small POSIX text and path tools (B4): `true`, `false`, `basename`, `dirname`,
//! `printf`, `seq`, `cut`, `tr`, `hexdump`, `diff`, `which`, `stat`.
//!
//! Each tool is a pure function over bytes (host-tested in `cmd_text/tests.rs`) plus a
//! thin `cmd_*` adapter that reads operands, files or stdin and writes captured stdout.
//! Statuses follow the catalog rule: 0 success, 1 operational failure (`diff`: the
//! inputs differ), 2 invalid usage (`diff`: trouble).

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Invalid options or operands.
pub(crate) const USAGE: i32 = 2;
/// Most numbers one `seq` prints.
pub const SEQ_MAX: u64 = 1_000_000;
/// Edit distance above which `diff` gives up rather than exhaust the heap.
pub const DIFF_MAX_EDITS: usize = 700;
const DIFF_CONTEXT: usize = 3;

// ── basename / dirname ───────────────────────────────────────────────────────

/// POSIX `basename`: the last path component, `suffix` removed unless it is all of it.
pub fn basename(path: &str, suffix: Option<&str>) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return String::from(if path.is_empty() { "" } else { "/" });
    }
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    match suffix {
        Some(s) if !s.is_empty() && base.len() > s.len() && base.ends_with(s) => {
            String::from(&base[..base.len() - s.len()])
        }
        _ => String::from(base),
    }
}

/// POSIX `dirname`: everything before the last component, `.` when there is none.
pub fn dirname(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return String::from(if path.starts_with('/') { "/" } else { "." });
    }
    match trimmed.rfind('/') {
        None => String::from("."),
        Some(at) => {
            let dir = trimmed[..at].trim_end_matches('/');
            String::from(if dir.is_empty() { "/" } else { dir })
        }
    }
}

// ── printf ───────────────────────────────────────────────────────────────────

/// One backslash escape at the start of `rest` (after the `\`): the bytes it stands for
/// and how many input bytes it used. `octal_zero`: `%b` style `\0NNN`.
fn escape(rest: &[u8], octal_zero: bool) -> (Vec<u8>, usize) {
    let Some(&c) = rest.first() else {
        return (alloc::vec![b'\\'], 0);
    };
    let simple = match c {
        b'n' => Some(b'\n'),
        b't' => Some(b'\t'),
        b'r' => Some(b'\r'),
        b'\\' => Some(b'\\'),
        b'a' => Some(7),
        b'b' => Some(8),
        b'f' => Some(12),
        b'v' => Some(11),
        b'"' => Some(b'"'),
        b'\'' => Some(b'\''),
        _ => None,
    };
    if let Some(byte) = simple {
        return (alloc::vec![byte], 1);
    }
    if (b'0'..=b'7').contains(&c) {
        let (start, max) = if octal_zero && c == b'0' {
            (1, 4)
        } else {
            (0, 3)
        };
        let mut value: u32 = 0;
        let mut used = start;
        while used < max && used < rest.len() && (b'0'..=b'7').contains(&rest[used]) {
            value = value * 8 + u32::from(rest[used] - b'0');
            used += 1;
        }
        return (alloc::vec![value as u8], used);
    }
    (alloc::vec![b'\\', c], 1)
}

/// Backslash escapes of `%b` and of the format string.
pub fn unescape(text: &[u8], octal_zero: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        if text[i] == b'\\' {
            let (bytes, used) = escape(&text[i + 1..], octal_zero);
            out.extend(bytes);
            i += 1 + used;
        } else {
            out.push(text[i]);
            i += 1;
        }
    }
    out
}

/// A numeric operand: decimal, `0x` hex, leading `0` octal, or `'c` / `"c` (its code).
fn number(arg: &str) -> Result<i64, String> {
    let bad = || format!("printf: invalid number '{arg}'");
    if let Some(ch) = arg.strip_prefix('\'').or_else(|| arg.strip_prefix('"')) {
        return ch.chars().next().map(|c| c as i64).ok_or_else(bad);
    }
    let (negative, digits) = match arg.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, arg.strip_prefix('+').unwrap_or(arg)),
    };
    let value = if let Some(hex) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16)
    } else if digits.len() > 1 && digits.starts_with('0') {
        i64::from_str_radix(&digits[1..], 8)
    } else {
        digits.parse::<i64>()
    }
    .map_err(|_| bad())?;
    Ok(if negative { -value } else { value })
}

fn pad(body: String, width: usize, left: bool, zero: bool) -> String {
    let len = body.chars().count();
    if len >= width {
        return body;
    }
    let fill = width - len;
    if left {
        let mut s = body;
        s.extend(core::iter::repeat_n(' ', fill));
        s
    } else if zero {
        let (sign, digits) = match body.strip_prefix('-') {
            Some(rest) => ("-", rest),
            None => ("", body.as_str()),
        };
        let mut s = String::from(sign);
        s.extend(core::iter::repeat_n('0', fill));
        s.push_str(digits);
        s
    } else {
        let mut s: String = core::iter::repeat_n(' ', fill).collect();
        s.push_str(&body);
        s
    }
}

/// POSIX `printf FORMAT [ARG...]`: the format is reused while arguments remain.
pub fn printf(format: &str, args: &[String]) -> Result<Vec<u8>, String> {
    let fmt = format.as_bytes();
    let mut out = Vec::new();
    let mut next = 0usize;
    loop {
        let before = next;
        let mut i = 0;
        while i < fmt.len() {
            match fmt[i] {
                b'\\' => {
                    let (bytes, used) = escape(&fmt[i + 1..], false);
                    out.extend(bytes);
                    i += 1 + used;
                }
                b'%' if fmt.get(i + 1) == Some(&b'%') => {
                    out.push(b'%');
                    i += 2;
                }
                b'%' => {
                    i += 1;
                    let (mut left, mut zero) = (false, false);
                    while let Some(&f) = fmt.get(i) {
                        match f {
                            b'-' => left = true,
                            b'0' => zero = true,
                            b' ' | b'+' | b'#' => {}
                            _ => break,
                        }
                        i += 1;
                    }
                    let mut width = 0usize;
                    while let Some(d @ b'0'..=b'9') = fmt.get(i) {
                        width = (width * 10 + usize::from(d - b'0')).min(4096);
                        i += 1;
                    }
                    let mut precision = None;
                    if fmt.get(i) == Some(&b'.') {
                        i += 1;
                        let mut p = 0usize;
                        while let Some(d @ b'0'..=b'9') = fmt.get(i) {
                            p = (p * 10 + usize::from(d - b'0')).min(4096);
                            i += 1;
                        }
                        precision = Some(p);
                    }
                    let Some(&conv) = fmt.get(i) else {
                        return Err(String::from("printf: missing conversion"));
                    };
                    i += 1;
                    let arg = args.get(next).map(String::as_str);
                    if arg.is_some() {
                        next += 1;
                    }
                    let body = match conv {
                        b's' => {
                            let s = arg.unwrap_or("");
                            match precision {
                                Some(p) => s.chars().take(p).collect(),
                                None => String::from(s),
                            }
                        }
                        b'b' => {
                            let bytes = unescape(arg.unwrap_or("").as_bytes(), true);
                            String::from_utf8_lossy(&bytes).into_owned()
                        }
                        b'c' => arg
                            .and_then(|a| a.chars().next())
                            .map_or(String::new(), |c| {
                                let mut s = String::new();
                                s.push(c);
                                s
                            }),
                        b'd' | b'i' | b'u' => number(arg.unwrap_or("0"))?.to_string(),
                        b'x' => format!("{:x}", number(arg.unwrap_or("0"))?),
                        b'X' => format!("{:X}", number(arg.unwrap_or("0"))?),
                        b'o' => format!("{:o}", number(arg.unwrap_or("0"))?),
                        other => {
                            return Err(format!("printf: %{}: invalid conversion", other as char))
                        }
                    };
                    let numeric = matches!(conv, b'd' | b'i' | b'u' | b'x' | b'X' | b'o');
                    out.extend(pad(body, width, left, zero && numeric && !left).bytes());
                }
                byte => {
                    out.push(byte);
                    i += 1;
                }
            }
        }
        // Reuse the format only while it consumes arguments.
        if next >= args.len() || next == before {
            return Ok(out);
        }
    }
}

// ── seq ──────────────────────────────────────────────────────────────────────

/// `seq LAST`, `seq FIRST LAST`, `seq FIRST INCR LAST` over integers.
pub fn seq(args: &[String]) -> Result<Vec<u8>, String> {
    let parse = |s: &String| {
        s.parse::<i64>()
            .map_err(|_| format!("seq: invalid integer '{s}'"))
    };
    let (first, step, last) = match args {
        [last] => (1, 1, parse(last)?),
        [first, last] => (parse(first)?, 1, parse(last)?),
        [first, step, last] => (parse(first)?, parse(step)?, parse(last)?),
        _ => return Err(String::from("Usage: seq [FIRST [INCR]] LAST")),
    };
    if step == 0 {
        return Err(String::from("seq: increment must not be 0"));
    }
    let count = if (step > 0 && first > last) || (step < 0 && first < last) {
        0
    } else {
        (last.abs_diff(first) / step.unsigned_abs()) + 1
    };
    if count > SEQ_MAX {
        return Err(format!("seq: more than {SEQ_MAX} numbers"));
    }
    let mut out = Vec::new();
    let mut value = first;
    for _ in 0..count {
        out.extend(value.to_string().bytes());
        out.push(b'\n');
        value = value.saturating_add(step);
    }
    Ok(out)
}

// ── cut ──────────────────────────────────────────────────────────────────────

/// 1-based inclusive ranges of a `cut` list (`N`, `N-`, `-M`, `N-M`, comma separated).
pub fn parse_list(list: &str) -> Option<Vec<(usize, usize)>> {
    let mut ranges = Vec::new();
    for part in list.split(',') {
        let num = |s: &str| s.parse::<usize>().ok().filter(|n| *n > 0);
        let range = match part.split_once('-') {
            None => {
                let n = num(part)?;
                (n, n)
            }
            Some(("", "")) => return None,
            Some(("", hi)) => (1, num(hi)?),
            Some((lo, "")) => (num(lo)?, usize::MAX),
            Some((lo, hi)) => (num(lo)?, num(hi)?),
        };
        if range.0 > range.1 {
            return None;
        }
        ranges.push(range);
    }
    Some(ranges)
}

fn selected(ranges: &[(usize, usize)], index: usize) -> bool {
    ranges.iter().any(|(lo, hi)| (*lo..=*hi).contains(&index))
}

/// What `cut` selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutMode {
    /// `-c`/`-b`: bytes.
    Bytes(Vec<(usize, usize)>),
    /// `-f` with the `-d` delimiter; `only_delimited`: `-s`.
    Fields {
        ranges: Vec<(usize, usize)>,
        delim: u8,
        only_delimited: bool,
    },
}

pub fn cut(input: &[u8], mode: &CutMode) -> Vec<u8> {
    let mut out = Vec::new();
    for line in lines(input) {
        match mode {
            CutMode::Bytes(ranges) => {
                for (i, &b) in line.iter().enumerate() {
                    if selected(ranges, i + 1) {
                        out.push(b);
                    }
                }
            }
            CutMode::Fields {
                ranges,
                delim,
                only_delimited,
            } => {
                if !line.contains(delim) {
                    if !only_delimited {
                        out.extend_from_slice(line);
                        out.push(b'\n');
                    }
                    continue;
                }
                let mut first = true;
                for (i, field) in line.split(|b| b == delim).enumerate() {
                    if selected(ranges, i + 1) {
                        if !first {
                            out.push(*delim);
                        }
                        out.extend_from_slice(field);
                        first = false;
                    }
                }
            }
        }
        out.push(b'\n');
    }
    out
}

/// `cut` argv (after the name): the mode and the file operands.
pub fn parse_cut(args: &[String]) -> Result<(CutMode, Vec<String>), String> {
    let usage = || String::from("Usage: cut -b LIST | -c LIST | -f LIST [-d DELIM] [-s] [FILE...]");
    let mut bytes = None;
    let mut fields = None;
    let mut delim = b'\t';
    let mut only_delimited = false;
    let mut files = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        let mut value = |flag: &str| -> Result<String, String> {
            if a.len() > 2 {
                Ok(String::from(&a[2..]))
            } else {
                i += 1;
                args.get(i)
                    .cloned()
                    .ok_or_else(|| format!("cut: {flag} needs a value"))
            }
        };
        match a.get(..2) {
            Some("-b") | Some("-c") => bytes = Some(value(a)?),
            Some("-f") => fields = Some(value("-f")?),
            Some("-d") => {
                let d = value("-d")?;
                if d.len() != 1 {
                    return Err(String::from("cut: the delimiter must be one byte"));
                }
                delim = d.as_bytes()[0];
            }
            Some("-s") if a.len() == 2 => only_delimited = true,
            _ if a.starts_with('-') && a != "-" => return Err(usage()),
            _ => files.push(String::from(a)),
        }
        i += 1;
    }
    let mode = match (bytes, fields) {
        (Some(list), None) => CutMode::Bytes(parse_list(&list).ok_or_else(usage)?),
        (None, Some(list)) => CutMode::Fields {
            ranges: parse_list(&list).ok_or_else(usage)?,
            delim,
            only_delimited,
        },
        _ => return Err(usage()),
    };
    Ok((mode, files))
}

// ── tr ───────────────────────────────────────────────────────────────────────

/// A `tr` set: escapes, `a-z` ranges and `[:class:]`.
pub fn expand_set(set: &str) -> Result<Vec<u8>, String> {
    type ClassTest = fn(&u8) -> bool;
    const CLASSES: &[(&str, ClassTest)] = &[
        ("[:upper:]", u8::is_ascii_uppercase),
        ("[:lower:]", u8::is_ascii_lowercase),
        ("[:digit:]", u8::is_ascii_digit),
        ("[:alpha:]", u8::is_ascii_alphabetic),
        ("[:alnum:]", u8::is_ascii_alphanumeric),
        ("[:space:]", u8::is_ascii_whitespace),
        ("[:punct:]", u8::is_ascii_punctuation),
    ];
    let raw = set.as_bytes();
    let mut chars = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        if let Some((name, test)) = CLASSES
            .iter()
            .find(|(n, _)| raw[i..].starts_with(n.as_bytes()))
        {
            chars.extend((0u8..=127).filter(test));
            i += name.len();
            continue;
        }
        let (c, used) = if raw[i] == b'\\' {
            let (bytes, used) = escape(&raw[i + 1..], false);
            (bytes[bytes.len() - 1], 1 + used)
        } else {
            (raw[i], 1)
        };
        i += used;
        if raw.get(i) == Some(&b'-') && i + 1 < raw.len() {
            let (hi, used) = if raw[i + 1] == b'\\' {
                let (bytes, used) = escape(&raw[i + 2..], false);
                (bytes[bytes.len() - 1], 2 + used)
            } else {
                (raw[i + 1], 2)
            };
            if hi < c {
                return Err(format!(
                    "tr: range '{}-{}' is reversed",
                    c as char, hi as char
                ));
            }
            chars.extend(c..=hi);
            i += used;
        } else {
            chars.push(c);
        }
    }
    Ok(chars)
}

/// `tr [-d] [-s] SET1 [SET2]` over bytes.
pub fn tr(input: &[u8], delete: bool, squeeze: bool, set1: &[u8], set2: &[u8]) -> Vec<u8> {
    let mut map: [Option<u8>; 256] = [None; 256];
    let mut drop = [false; 256];
    if delete {
        for &c in set1 {
            drop[c as usize] = true;
        }
    } else if let Some(&last) = set2.last() {
        for (i, &c) in set1.iter().enumerate() {
            map[c as usize] = Some(*set2.get(i).unwrap_or(&last));
        }
    }
    // Squeeze applies to the last set given (SET2 when translating or deleting with two).
    let squeeze_set: &[u8] = if set2.is_empty() { set1 } else { set2 };
    let mut squeezable = [false; 256];
    if squeeze {
        for &c in squeeze_set {
            squeezable[c as usize] = true;
        }
    }
    let mut out = Vec::with_capacity(input.len());
    for &b in input {
        if drop[b as usize] {
            continue;
        }
        let c = map[b as usize].unwrap_or(b);
        if squeezable[c as usize] && out.last() == Some(&c) {
            continue;
        }
        out.push(c);
    }
    out
}

// ── hexdump ──────────────────────────────────────────────────────────────────

/// `hexdump -C`: offset, 16 hex bytes in two groups of eight, printable ASCII.
pub fn hexdump(bytes: &[u8]) -> String {
    let mut out = String::new();
    for (row, chunk) in bytes.chunks(16).enumerate() {
        out.push_str(&format!("{:08x} ", row * 16));
        for i in 0..16 {
            if i == 8 {
                out.push(' ');
            }
            match chunk.get(i) {
                Some(b) => out.push_str(&format!(" {b:02x}")),
                None => out.push_str("   "),
            }
        }
        out.push_str("  |");
        for &b in chunk {
            out.push(if (0x20..0x7f).contains(&b) {
                b as char
            } else {
                '.'
            });
        }
        out.push_str("|\n");
    }
    out.push_str(&format!("{:08x}\n", bytes.len()));
    out
}

// ── diff ─────────────────────────────────────────────────────────────────────

/// Lines of `text` without their `\n`; a final unterminated line counts.
pub fn lines(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let body = text.strip_suffix(b"\n").unwrap_or(text);
    let empty = text.is_empty();
    body.split(|&b| b == b'\n').filter(move |_| !empty)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edit {
    Keep,
    Delete,
    Insert,
}

/// Shortest edit script (Myers) turning `a` into `b`; `None` beyond `max_edits`.
pub fn edit_script(a: &[&[u8]], b: &[&[u8]], max_edits: usize) -> Option<Vec<Edit>> {
    let (n, m) = (a.len() as isize, b.len() as isize);
    let max = (n + m).min(max_edits as isize);
    let offset = max + 1;
    let mut v = alloc::vec![0isize; 2 * offset as usize + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = None;
    'search: for d in 0..=max {
        let mut k = -d;
        while k <= d {
            let at = |k: isize| (k + offset) as usize;
            let mut x = if k == -d || (k != d && v[at(k - 1)] < v[at(k + 1)]) {
                v[at(k + 1)]
            } else {
                v[at(k - 1)] + 1
            };
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[at(k)] = x;
            if x >= n && y >= m {
                trace.push(v[at(-d)..=at(d)].to_vec());
                found = Some(d);
                break 'search;
            }
            k += 2;
        }
        trace.push(v[(offset - d) as usize..=(offset + d) as usize].to_vec());
    }
    let depth = found?;
    let mut edits = Vec::new();
    let (mut x, mut y) = (n, m);
    for d in (1..=depth).rev() {
        let prev = &trace[d as usize - 1];
        let get = |k: isize| prev[(k + d - 1) as usize];
        let k = x - y;
        let prev_k = if k == -d || (k != d && get(k - 1) < get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = get(prev_k);
        let prev_y = prev_x - prev_k;
        while x > prev_x && y > prev_y {
            edits.push(Edit::Keep);
            x -= 1;
            y -= 1;
        }
        edits.push(if x == prev_x {
            Edit::Insert
        } else {
            Edit::Delete
        });
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 {
        edits.push(Edit::Keep);
        x -= 1;
        y -= 1;
    }
    edits.reverse();
    Some(edits)
}

/// Unified diff body (`@@` hunks, 3 lines of context) of `a` → `b`; empty when equal.
pub fn unified(a: &[&[u8]], b: &[&[u8]], edits: &[Edit]) -> Vec<u8> {
    // Line numbers before each edit.
    let mut pos = Vec::with_capacity(edits.len() + 1);
    let (mut ia, mut ib) = (0usize, 0usize);
    for e in edits {
        pos.push((ia, ib));
        match e {
            Edit::Keep => {
                ia += 1;
                ib += 1;
            }
            Edit::Delete => ia += 1,
            Edit::Insert => ib += 1,
        }
    }
    pos.push((ia, ib));
    let changes: Vec<usize> = (0..edits.len())
        .filter(|&i| edits[i] != Edit::Keep)
        .collect();
    let mut out = Vec::new();
    let mut c = 0;
    while c < changes.len() {
        let start = changes[c].saturating_sub(DIFF_CONTEXT);
        let mut last = changes[c];
        while c + 1 < changes.len() && changes[c + 1] - last <= 2 * DIFF_CONTEXT {
            c += 1;
            last = changes[c];
        }
        c += 1;
        let end = (last + 1 + DIFF_CONTEXT).min(edits.len());
        let (a0, b0) = pos[start];
        let (a1, b1) = pos[end];
        let range = |s: usize, len: usize| {
            if len == 0 {
                format!("{s},0")
            } else if len == 1 {
                format!("{}", s + 1)
            } else {
                format!("{},{len}", s + 1)
            }
        };
        out.extend(format!("@@ -{} +{} @@\n", range(a0, a1 - a0), range(b0, b1 - b0)).bytes());
        for i in start..end {
            let (pa, pb) = pos[i];
            let (mark, line) = match edits[i] {
                Edit::Keep => (b' ', a[pa]),
                Edit::Delete => (b'-', a[pa]),
                Edit::Insert => (b'+', b[pb]),
            };
            out.push(mark);
            out.extend_from_slice(line);
            out.push(b'\n');
        }
    }
    out
}

/// `diff` of two byte texts with the `---`/`+++` header: `None` when they are equal,
/// `Err` when the edit distance exceeds [`DIFF_MAX_EDITS`].
pub fn diff(name_a: &str, a: &[u8], name_b: &str, b: &[u8]) -> Result<Option<Vec<u8>>, String> {
    if a == b {
        return Ok(None);
    }
    let la: Vec<&[u8]> = lines(a).collect();
    let lb: Vec<&[u8]> = lines(b).collect();
    let edits = edit_script(&la, &lb, DIFF_MAX_EDITS)
        .ok_or_else(|| format!("diff: more than {DIFF_MAX_EDITS} changed lines"))?;
    let mut out = format!("--- {name_a}\n+++ {name_b}\n").into_bytes();
    let body = unified(&la, &lb, &edits);
    if body.is_empty() {
        // Same lines, different bytes (only the final newline differs).
        out.extend(b"\\ files differ only in the final newline\n");
    } else {
        out.extend(body);
    }
    Ok(Some(out))
}

// ── adapters (the shell's I/O) ───────────────────────────────────────────────

pub(crate) fn out(bytes: &[u8]) {
    crate::shell_state::write_out_bytes(bytes);
}

pub(crate) fn fail(message: &str, status: i32) -> i32 {
    crate::executor::shell_stderrln(message);
    status
}

/// The bytes of operand `path` (`-`: stdin), or the diagnostic.
pub(crate) fn read_operand(tool: &str, path: &str) -> Result<Vec<u8>, String> {
    if path == "-" {
        return Ok(crate::executor::shell_stdin());
    }
    let resolved = crate::cmd_fs::resolve_shell_path(path);
    crate::cmd_fs::read_path_bytes_exact(&resolved).map_err(|why| format!("{tool}: {path}: {why}"))
}

/// Every operand concatenated, or stdin without operands.
pub(crate) fn read_inputs(tool: &str, files: &[String]) -> Result<Vec<u8>, String> {
    if files.is_empty() {
        return Ok(crate::executor::shell_stdin());
    }
    let mut all = Vec::new();
    for f in files {
        all.extend(read_operand(tool, f)?);
    }
    Ok(all)
}

pub fn cmd_true(_: &[String]) -> i32 {
    0
}

pub fn cmd_false(_: &[String]) -> i32 {
    1
}

pub fn cmd_basename(args: &[String]) -> i32 {
    match args {
        [path] => out(basename(path, None).as_bytes()),
        [path, suffix] => out(basename(path, Some(suffix)).as_bytes()),
        _ => return fail("Usage: basename PATH [SUFFIX]", USAGE),
    }
    out(b"\n");
    0
}

pub fn cmd_dirname(args: &[String]) -> i32 {
    if args.is_empty() {
        return fail("Usage: dirname PATH...", USAGE);
    }
    for path in args {
        out(dirname(path).as_bytes());
        out(b"\n");
    }
    0
}

pub fn cmd_printf(args: &[String]) -> i32 {
    let Some((format, rest)) = args.split_first() else {
        return fail("Usage: printf FORMAT [ARG...]", USAGE);
    };
    match printf(format, rest) {
        Ok(bytes) => {
            out(&bytes);
            0
        }
        Err(why) => fail(&why, 1),
    }
}

pub fn cmd_seq(args: &[String]) -> i32 {
    match seq(args) {
        Ok(bytes) => {
            out(&bytes);
            0
        }
        Err(why) if why.starts_with("Usage") => fail(&why, USAGE),
        Err(why) => fail(&why, 1),
    }
}

pub fn cmd_cut(args: &[String]) -> i32 {
    let (mode, files) = match parse_cut(args) {
        Ok(parsed) => parsed,
        Err(why) => return fail(&why, USAGE),
    };
    match read_inputs("cut", &files) {
        Ok(input) => {
            out(&cut(&input, &mode));
            0
        }
        Err(why) => fail(&why, 1),
    }
}

pub fn cmd_tr(args: &[String]) -> i32 {
    let usage = "Usage: tr [-d] [-s] SET1 [SET2]";
    let (mut delete, mut squeeze) = (false, false);
    let mut sets = Vec::new();
    for a in args {
        match a.as_str() {
            "-d" => delete = true,
            "-s" => squeeze = true,
            "-ds" | "-sd" => (delete, squeeze) = (true, true),
            _ if a.starts_with('-') && a.len() > 1 && sets.is_empty() => return fail(usage, USAGE),
            _ => sets.push(a.as_str()),
        }
    }
    let valid = matches!(
        (delete, squeeze, sets.len()),
        (false, false, 2) | (true, false, 1) | (false, true, 1 | 2) | (true, true, 2)
    );
    if !valid {
        return fail(usage, USAGE);
    }
    let expanded: Result<Vec<Vec<u8>>, String> = sets.iter().map(|s| expand_set(s)).collect();
    let expanded = match expanded {
        Ok(sets) => sets,
        Err(why) => return fail(&why, USAGE),
    };
    let set2: &[u8] = expanded.get(1).map_or(&[], Vec::as_slice);
    let input = crate::executor::shell_stdin();
    out(&tr(&input, delete, squeeze, &expanded[0], set2));
    0
}

pub fn cmd_hexdump(args: &[String]) -> i32 {
    let files: Vec<String> = args.iter().filter(|a| *a != "-C").cloned().collect();
    if files.iter().any(|f| f.starts_with('-') && f != "-") {
        return fail("Usage: hexdump [-C] [FILE...]", USAGE);
    }
    match read_inputs("hexdump", &files) {
        Ok(input) => {
            out(hexdump(&input).as_bytes());
            0
        }
        Err(why) => fail(&why, 1),
    }
}

pub fn cmd_diff(args: &[String]) -> i32 {
    let files: Vec<&String> = args.iter().filter(|a| *a != "-u").collect();
    let [a, b] = files[..] else {
        return fail("Usage: diff [-u] FILE1 FILE2", 2);
    };
    if a == "-" && b == "-" {
        return fail("diff: only one operand may be '-'", 2);
    }
    let (left, right) = match (read_operand("diff", a), read_operand("diff", b)) {
        (Ok(l), Ok(r)) => (l, r),
        (Err(why), _) | (_, Err(why)) => return fail(&why, 2),
    };
    match diff(a, &left, b, &right) {
        Ok(None) => 0,
        Ok(Some(bytes)) => {
            out(&bytes);
            1
        }
        Err(why) => fail(&why, 2),
    }
}

/// `which NAME...`: `NAME: shell builtin` for a catalog name, else the program the
/// shell would launch (`/bin/NAME`, then the shell's `PATH` directories).
pub fn cmd_which(args: &[String]) -> i32 {
    if args.is_empty() {
        return fail("Usage: which NAME...", USAGE);
    }
    let mut status = 0;
    for name in args {
        if !name.contains('/') && crate::oneshot::class_of(name).is_some() {
            out(format!("{name}: shell builtin\n").as_bytes());
            continue;
        }
        let is_file = |p: &str| matches!(crate::cmd_fs::stat_file_vfs(p), Some((_, false)));
        let path_var = crate::shell_state::get_var("PATH");
        let path = crate::pkg::resolve_in(name, path_var.as_deref(), is_file);
        if is_file(&path) {
            out(path.as_bytes());
            out(b"\n");
        } else {
            status = 1;
        }
    }
    status
}

/// The `stat` report of one entry; `perm` is the stored `chmod` bits (`None`:
/// the kind's default). A link shows `0777`, as it has no bits of its own.
pub fn stat_text(path: &str, size: u64, kind: u8, mtime_ns: u64, perm: Option<u16>) -> String {
    use wire::ipc::vfs_stat_kind::{DIR, SYMLINK};
    let is_dir = kind == DIR;
    let (name, access) = match kind {
        DIR => ("directory", None),
        SYMLINK => ("symbolic link", Some(String::from("0777/lrwxrwxrwx"))),
        _ => ("regular file", None),
    };
    let access = access.unwrap_or_else(|| {
        let bits = perm.unwrap_or(crate::cmd_files::default_perm(is_dir));
        format!("{bits:04o}/{}", crate::cmd_files::mode_string(is_dir, bits))
    });
    format!(
        "  File: {path}\n  Size: {size:<12}Type: {name}\nAccess: ({access})\nModify: {}\n",
        crate::mtime::stat_time(mtime_ns)
    )
}

pub fn cmd_stat(args: &[String]) -> i32 {
    if args.is_empty() {
        return fail("Usage: stat PATH...", USAGE);
    }
    let mut status = 0;
    for path in args {
        let resolved = crate::cmd_fs::resolve_shell_path(path);
        match crate::cmd_fs::stat_ex_vfs(&resolved) {
            Some((size, kind, mtime)) => {
                let perm = crate::commands::vfs_perm(&resolved);
                out(stat_text(&resolved, size, kind, mtime, perm).as_bytes());
            }
            None => {
                status = fail(
                    &format!("stat: cannot stat '{path}': No such file or directory"),
                    1,
                );
            }
        }
    }
    status
}

#[cfg(test)]
mod tests;
