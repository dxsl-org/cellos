//! Text and data filters of the P3 command batch: `sha256sum`, `md5sum`, `cmp`, `nl`,
//! `rev`, `tac`, `paste`, `fold`, `column`, `comm`, `join`, `od`, `strings`, `yes`,
//! `split`.
//!
//! As in [`crate::cmd_text`], each tool is a pure function over bytes (host-tested in
//! `cmd_util/tests.rs`) plus a thin `cmd_*` adapter. Statuses: 0 success, 1 operational
//! failure (`cmp`: the inputs differ; `*sum -c`: a checksum did not match), 2 usage.

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cmd_text::{fail, lines, out, read_inputs, read_operand, USAGE};

// ── checksums ────────────────────────────────────────────────────────────────

/// MD5 (RFC 1321). Only for `md5sum` compatibility: not a security digest.
pub fn md5(data: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let mut state = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    let mut tail = Vec::with_capacity(128);
    let whole = data.len() - data.len() % 64;
    tail.extend_from_slice(&data[whole..]);
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&(data.len() as u64).wrapping_mul(8).to_le_bytes());
    for block in data[..whole].chunks(64).chain(tail.chunks(64)) {
        let mut m = [0u32; 16];
        for (i, word) in block.chunks(4).enumerate() {
            m[i] = u32::from_le_bytes([word[0], word[1], word[2], word[3]]);
        }
        let [mut a, mut b, mut c, mut d] = state;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let sum = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(sum.rotate_left(S[i]));
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d]) {
            *s = s.wrapping_add(v);
        }
    }
    let mut digest = [0u8; 16];
    for (i, word) in state.iter().enumerate() {
        digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    digest
}

/// Lowercase hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// One `HEX  NAME` line of a `*sum -c` list: the expected digest and the file name
/// (` *NAME`, binary mode, is accepted too). `None` for a malformed line.
pub fn parse_check_line(line: &str, hex_len: usize) -> Option<(&str, &str)> {
    let digest = line.get(..hex_len)?;
    if !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rest = &line[hex_len..];
    let name = rest
        .strip_prefix("  ")
        .or_else(|| rest.strip_prefix(" *"))?;
    (!name.is_empty()).then_some((digest, name))
}

fn cmd_sum(tool: &str, args: &[String], digest: fn(&[u8]) -> String, hex_len: usize) -> i32 {
    let mut check = false;
    let mut files = Vec::new();
    for a in args {
        match a.as_str() {
            "-c" | "--check" => check = true,
            "-b" | "-t" | "--binary" | "--text" => {}
            _ if a.starts_with('-') && a.len() > 1 => {
                return fail(&format!("Usage: {tool} [-c] [FILE...]"), USAGE)
            }
            _ => files.push(a.clone()),
        }
    }
    if files.is_empty() {
        files.push(String::from("-"));
    }
    let mut status = 0;
    if !check {
        for f in &files {
            match read_operand(tool, f) {
                Ok(data) => out(format!("{}  {f}\n", digest(&data)).as_bytes()),
                Err(why) => status = fail(&why, 1),
            }
        }
        return status;
    }
    let mut bad = 0usize;
    for list in &files {
        let text = match read_operand(tool, list) {
            Ok(data) => data,
            Err(why) => {
                status = fail(&why, 1);
                continue;
            }
        };
        for line in lines(&text) {
            let line = String::from_utf8_lossy(line);
            let Some((want, name)) = parse_check_line(&line, hex_len) else {
                status = fail(&format!("{tool}: {list}: improperly formatted line"), 1);
                continue;
            };
            let verdict = match read_operand(tool, name) {
                Ok(data) if digest(&data).eq_ignore_ascii_case(want) => "OK",
                Ok(_) => "FAILED",
                Err(_) => "FAILED open or read",
            };
            if verdict != "OK" {
                bad += 1;
            }
            out(format!("{name}: {verdict}\n").as_bytes());
        }
    }
    if bad > 0 {
        let plural = if bad == 1 { "" } else { "s" };
        crate::executor::shell_stderrln(&format!(
            "{tool}: WARNING: {bad} computed checksum{plural} did NOT match"
        ));
        status = 1;
    }
    status
}

pub fn cmd_sha256sum(args: &[String]) -> i32 {
    cmd_sum("sha256sum", args, |d| hex(&ostd::session::sha256(d)), 64)
}

pub fn cmd_md5sum(args: &[String]) -> i32 {
    cmd_sum("md5sum", args, |d| hex(&md5(d)), 32)
}

// ── cmp ──────────────────────────────────────────────────────────────────────

/// Where `a` and `b` first differ: `Ok(None)` equal, `Ok(Some((byte, line)))` a
/// differing byte (1-based), `Err((shorter_is_a, bytes, lines))` one is a prefix of the
/// other (the shorter's length in bytes and the line count reached).
#[allow(clippy::type_complexity)]
pub fn cmp_bytes(a: &[u8], b: &[u8]) -> Result<Option<(usize, usize)>, (bool, usize, usize)> {
    let mut line = 1;
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        if x != y {
            return Ok(Some((i + 1, line)));
        }
        if *x == b'\n' {
            line += 1;
        }
    }
    if a.len() == b.len() {
        return Ok(None);
    }
    let short = a.len().min(b.len());
    let full_lines = a[..short].iter().filter(|&&c| c == b'\n').count();
    let ends_in_newline = short > 0 && a[short - 1] == b'\n';
    Err((
        a.len() < b.len(),
        short,
        full_lines + usize::from(!ends_in_newline),
    ))
}

pub fn cmd_cmp(args: &[String]) -> i32 {
    let mut silent = false;
    let mut names = Vec::new();
    for a in args {
        match a.as_str() {
            "-s" | "--quiet" | "--silent" => silent = true,
            _ if a.starts_with('-') && a.len() > 1 => {
                return fail("Usage: cmp [-s] FILE1 [FILE2]", USAGE)
            }
            _ => names.push(a.as_str()),
        }
    }
    let (na, nb) = match names.as_slice() {
        [a] => (*a, "-"),
        [a, b] => (*a, *b),
        _ => return fail("Usage: cmp [-s] FILE1 [FILE2]", USAGE),
    };
    let (a, b) = match (read_operand("cmp", na), read_operand("cmp", nb)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(why), _) | (_, Err(why)) => return fail(&why, USAGE),
    };
    match cmp_bytes(&a, &b) {
        Ok(None) => 0,
        Ok(Some((byte, line))) => {
            if !silent {
                out(format!("{na} {nb} differ: byte {byte}, line {line}\n").as_bytes());
            }
            1
        }
        Err((a_short, bytes, line)) => {
            if !silent {
                let name = if a_short { na } else { nb };
                if bytes == 0 {
                    crate::executor::shell_stderrln(&format!("cmp: EOF on {name} which is empty"));
                } else {
                    crate::executor::shell_stderrln(&format!(
                        "cmp: EOF on {name} after byte {bytes}, line {line}"
                    ));
                }
            }
            1
        }
    }
}

// ── nl / rev / tac ───────────────────────────────────────────────────────────

/// `nl` options: which lines get a number (`a` all, `t` non-empty, `n` none), width,
/// separator, first number and increment.
pub struct NlOptions {
    pub style: u8,
    pub width: usize,
    pub sep: String,
    pub start: i64,
    pub incr: i64,
}

impl Default for NlOptions {
    fn default() -> Self {
        Self {
            style: b't',
            width: 6,
            sep: String::from("\t"),
            start: 1,
            incr: 1,
        }
    }
}

pub fn nl(text: &[u8], o: &NlOptions) -> Vec<u8> {
    let mut outb = Vec::new();
    let mut n = o.start;
    for line in lines(text) {
        let numbered = match o.style {
            b'a' => true,
            b'n' => false,
            _ => !line.is_empty(),
        };
        if numbered {
            outb.extend(format!("{n:>w$}{}", o.sep, w = o.width).bytes());
            n += o.incr;
        } else {
            outb.extend(core::iter::repeat_n(b' ', o.width + o.sep.len()));
        }
        outb.extend_from_slice(line);
        outb.push(b'\n');
    }
    outb
}

fn parse_nl(args: &[String]) -> Result<(NlOptions, Vec<String>), String> {
    let usage = || String::from("Usage: nl [-b a|t|n] [-w N] [-s SEP] [-v N] [-i N] [FILE...]");
    let mut o = NlOptions::default();
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.as_str() {
            f @ ("-b" | "-w" | "-s" | "-v" | "-i") => (f, None),
            f if f.len() > 2 && f.starts_with('-') && "bwsvi".contains(&f[1..2]) => {
                (&f[..2], Some(&f[2..]))
            }
            f if f.starts_with('-') && f.len() > 1 => return Err(usage()),
            _ => {
                files.push(a.clone());
                continue;
            }
        };
        let value = match inline {
            Some(v) => v,
            None => it.next().map(String::as_str).ok_or_else(usage)?,
        };
        match flag {
            "-b" if matches!(value, "a" | "t" | "n") => o.style = value.as_bytes()[0],
            "-w" => {
                o.width = value
                    .parse()
                    .ok()
                    .filter(|&w| w > 0 && w < 64)
                    .ok_or_else(usage)?
            }
            "-s" => o.sep = String::from(value),
            "-v" => o.start = value.parse().map_err(|_| usage())?,
            "-i" => o.incr = value.parse().map_err(|_| usage())?,
            _ => return Err(usage()),
        }
    }
    Ok((o, files))
}

pub fn cmd_nl(args: &[String]) -> i32 {
    let (o, files) = match parse_nl(args) {
        Ok(parsed) => parsed,
        Err(why) => return fail(&why, USAGE),
    };
    match read_inputs("nl", &files) {
        Ok(input) => {
            out(&nl(&input, &o));
            0
        }
        Err(why) => fail(&why, 1),
    }
}

/// Each line with its characters reversed (UTF-8 aware; invalid bytes are kept as bytes).
pub fn rev(text: &[u8]) -> Vec<u8> {
    let mut outb = Vec::with_capacity(text.len());
    for line in lines(text) {
        match core::str::from_utf8(line) {
            Ok(s) => outb.extend(s.chars().rev().collect::<String>().bytes()),
            Err(_) => outb.extend(line.iter().rev()),
        }
        outb.push(b'\n');
    }
    outb
}

/// The lines of `text`, last first.
pub fn tac(text: &[u8]) -> Vec<u8> {
    let all: Vec<&[u8]> = lines(text).collect();
    let mut outb = Vec::with_capacity(text.len() + 1);
    for line in all.iter().rev() {
        outb.extend_from_slice(line);
        outb.push(b'\n');
    }
    outb
}

fn filter_files(tool: &str, args: &[String], f: fn(&[u8]) -> Vec<u8>) -> i32 {
    if let Some(bad) = args.iter().find(|a| a.starts_with('-') && a.len() > 1) {
        return fail(&format!("{tool}: unknown option '{bad}'"), USAGE);
    }
    match read_inputs(tool, args) {
        Ok(input) => {
            out(&f(&input));
            0
        }
        Err(why) => fail(&why, 1),
    }
}

pub fn cmd_rev(args: &[String]) -> i32 {
    filter_files("rev", args, rev)
}

pub fn cmd_tac(args: &[String]) -> i32 {
    filter_files("tac", args, tac)
}

// ── paste ────────────────────────────────────────────────────────────────────

/// The `-d` list with `\t`, `\n`, `\\` and `\0` (no delimiter) decoded.
pub fn paste_delims(list: &str) -> Vec<Option<char>> {
    let mut outd = Vec::new();
    let mut chars = list.chars();
    while let Some(c) = chars.next() {
        outd.push(match c {
            '\\' => match chars.next() {
                Some('t') => Some('\t'),
                Some('n') => Some('\n'),
                Some('0') => None,
                Some(other) => Some(other),
                None => Some('\\'),
            },
            c => Some(c),
        });
    }
    if outd.is_empty() {
        outd.push(None);
    }
    outd
}

/// `paste`: the inputs' lines side by side (or each input on one line with `serial`),
/// joined by the delimiters in turn.
pub fn paste(inputs: &[Vec<u8>], delims: &[Option<char>], serial: bool) -> Vec<u8> {
    let cols: Vec<Vec<&[u8]>> = inputs.iter().map(|t| lines(t).collect()).collect();
    let mut outb = Vec::new();
    let push_delim = |outb: &mut Vec<u8>, i: usize| {
        if let Some(c) = delims[i % delims.len()] {
            let mut buf = [0u8; 4];
            outb.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        }
    };
    if serial {
        for col in &cols {
            for (i, line) in col.iter().enumerate() {
                if i > 0 {
                    push_delim(&mut outb, i - 1);
                }
                outb.extend_from_slice(line);
            }
            outb.push(b'\n');
        }
        return outb;
    }
    let rows = cols.iter().map(Vec::len).max().unwrap_or(0);
    for r in 0..rows {
        for (i, col) in cols.iter().enumerate() {
            if i > 0 {
                push_delim(&mut outb, i - 1);
            }
            if let Some(line) = col.get(r) {
                outb.extend_from_slice(line);
            }
        }
        outb.push(b'\n');
    }
    outb
}

pub fn cmd_paste(args: &[String]) -> i32 {
    let usage = "Usage: paste [-s] [-d LIST] FILE...";
    let mut serial = false;
    let mut delims = String::from("\\t");
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-s" => serial = true,
            "-d" => match it.next() {
                Some(d) => delims = d.clone(),
                None => return fail(usage, USAGE),
            },
            d if d.starts_with("-d") => delims = String::from(&d[2..]),
            // `-sd,`: `-s` clustered with `-d` and its list.
            c if c.starts_with("-s") && c.len() > 2 => {
                serial = true;
                match c[2..].strip_prefix('d') {
                    Some("") => match it.next() {
                        Some(d) => delims = d.clone(),
                        None => return fail(usage, USAGE),
                    },
                    Some(list) => delims = String::from(list),
                    None => return fail(usage, USAGE),
                }
            }
            "-" => files.push(a.clone()),
            f if f.starts_with('-') => return fail(usage, USAGE),
            _ => files.push(a.clone()),
        }
    }
    if files.is_empty() {
        files.push(String::from("-"));
    }
    let mut inputs = Vec::new();
    let mut stdin_used = false;
    for f in &files {
        // Several `-` operands share one stdin; only the first reads it.
        if f == "-" && stdin_used {
            inputs.push(Vec::new());
            continue;
        }
        stdin_used |= f == "-";
        match read_operand("paste", f) {
            Ok(data) => inputs.push(data),
            Err(why) => return fail(&why, 1),
        }
    }
    out(&paste(&inputs, &paste_delims(&delims), serial));
    0
}

// ── fold ─────────────────────────────────────────────────────────────────────

/// Wrap each line at `width` characters; with `spaces`, break after the last blank
/// that fits when there is one.
pub fn fold(text: &[u8], width: usize, spaces: bool) -> Vec<u8> {
    let width = width.max(1);
    let mut outb = Vec::with_capacity(text.len());
    for line in lines(text) {
        let s = String::from_utf8_lossy(line);
        let mut rest: Vec<char> = s.chars().collect();
        while rest.len() > width {
            let mut cut = width;
            if spaces {
                if let Some(at) = rest[..width].iter().rposition(|c| *c == ' ' || *c == '\t') {
                    cut = at + 1;
                }
            }
            outb.extend(rest[..cut].iter().collect::<String>().bytes());
            outb.push(b'\n');
            rest.drain(..cut);
        }
        outb.extend(rest.iter().collect::<String>().bytes());
        outb.push(b'\n');
    }
    outb
}

pub fn cmd_fold(args: &[String]) -> i32 {
    let usage = "Usage: fold [-s] [-w WIDTH] [FILE...]";
    let mut width = 80usize;
    let mut spaces = false;
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let value = match a.as_str() {
            "-s" => {
                spaces = true;
                continue;
            }
            "-b" => continue,
            "-w" => it.next().map(String::as_str),
            w if w.starts_with("-w") => Some(&w[2..]),
            "-sw" => {
                spaces = true;
                it.next().map(String::as_str)
            }
            w if w.len() > 1
                && w.starts_with('-')
                && w[1..].bytes().all(|b| b.is_ascii_digit()) =>
            {
                Some(&w[1..])
            }
            f if f.starts_with('-') && f.len() > 1 => return fail(usage, USAGE),
            _ => {
                files.push(a.clone());
                continue;
            }
        };
        match value
            .and_then(|v| v.parse().ok())
            .filter(|&w: &usize| w > 0)
        {
            Some(w) => width = w,
            None => return fail(usage, USAGE),
        }
    }
    match read_inputs("fold", &files) {
        Ok(input) => {
            out(&fold(&input, width, spaces));
            0
        }
        Err(why) => fail(&why, 1),
    }
}

// ── column ───────────────────────────────────────────────────────────────────

/// `column -t`: split each line on any of `seps` (whitespace runs when `None`) and pad
/// every column but the last to its widest cell, joined by `out_sep`.
pub fn column_table(text: &[u8], seps: Option<&str>, out_sep: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(text);
    let rows: Vec<Vec<&str>> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| match seps {
            None => l.split_whitespace().collect(),
            Some(s) => l.split(|c| s.contains(c)).collect(),
        })
        .collect();
    let ncols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = alloc::vec![0usize; ncols];
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let mut outs = String::new();
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            outs.push_str(cell);
            if i + 1 < row.len() {
                let pad = widths[i] - cell.chars().count();
                outs.extend(core::iter::repeat_n(' ', pad));
                outs.push_str(out_sep);
            }
        }
        outs.push('\n');
    }
    outs.into_bytes()
}

/// `column` without `-t`: the lines filled into columns, top to bottom, within `width`.
pub fn column_fill(text: &[u8], width: usize) -> Vec<u8> {
    let text = String::from_utf8_lossy(text);
    let items: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
    if items.is_empty() {
        return Vec::new();
    }
    let cell = items.iter().map(|s| s.chars().count()).max().unwrap_or(0) + 2;
    let ncols = (width / cell).max(1);
    let nrows = items.len().div_ceil(ncols);
    let mut outs = String::new();
    for r in 0..nrows {
        let mut c = 0;
        while let Some(item) = items.get(c * nrows + r) {
            let next_exists = items.get((c + 1) * nrows + r).is_some();
            outs.push_str(item);
            if next_exists {
                outs.extend(core::iter::repeat_n(' ', cell - item.chars().count()));
            }
            c += 1;
        }
        outs.push('\n');
    }
    outs.into_bytes()
}

pub fn cmd_column(args: &[String]) -> i32 {
    let usage = "Usage: column [-t] [-s SEPS] [-o SEP] [-c WIDTH] [FILE...]";
    let mut table = false;
    let mut seps: Option<String> = None;
    let mut out_sep = String::from("  ");
    let mut width = 80usize;
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-t" => table = true,
            "-s" | "-o" | "-c" => {
                let Some(v) = it.next() else {
                    return fail(usage, USAGE);
                };
                match a.as_str() {
                    "-s" => seps = Some(v.clone()),
                    "-o" => out_sep = v.clone(),
                    _ => match v.parse() {
                        Ok(w) => width = w,
                        Err(_) => return fail(usage, USAGE),
                    },
                }
            }
            "-ts" => {
                table = true;
                match it.next() {
                    Some(v) => seps = Some(v.clone()),
                    None => return fail(usage, USAGE),
                }
            }
            f if f.starts_with('-') && f.len() > 1 => return fail(usage, USAGE),
            _ => files.push(a.clone()),
        }
    }
    match read_inputs("column", &files) {
        Ok(input) if table => {
            out(&column_table(&input, seps.as_deref(), &out_sep));
            0
        }
        Ok(input) => {
            out(&column_fill(&input, width));
            0
        }
        Err(why) => fail(&why, 1),
    }
}

// ── comm / join ──────────────────────────────────────────────────────────────

/// `comm` of two sorted texts: lines only in `a` (column 1), only in `b` (2), in both
/// (3); `show[i]` keeps column `i + 1`. Each shown column is indented by one tab per
/// shown column before it.
pub fn comm(a: &[u8], b: &[u8], show: [bool; 3]) -> Vec<u8> {
    let la: Vec<&[u8]> = lines(a).collect();
    let lb: Vec<&[u8]> = lines(b).collect();
    let indent = |col: usize| show[..col].iter().filter(|s| **s).count();
    let mut outb = Vec::new();
    let mut emit = |col: usize, line: &[u8]| {
        if show[col] {
            outb.extend(core::iter::repeat_n(b'\t', indent(col)));
            outb.extend_from_slice(line);
            outb.push(b'\n');
        }
    };
    let (mut i, mut j) = (0, 0);
    while i < la.len() || j < lb.len() {
        match (la.get(i), lb.get(j)) {
            (Some(x), Some(y)) if x == y => {
                emit(2, x);
                i += 1;
                j += 1;
            }
            (Some(x), Some(y)) if x < y => {
                emit(0, x);
                i += 1;
            }
            (Some(_), Some(y)) | (None, Some(y)) => {
                emit(1, y);
                j += 1;
            }
            (Some(x), None) => {
                emit(0, x);
                i += 1;
            }
            (None, None) => break,
        }
    }
    outb
}

pub fn cmd_comm(args: &[String]) -> i32 {
    let usage = "Usage: comm [-123] FILE1 FILE2";
    let mut show = [true; 3];
    let mut files = Vec::new();
    for a in args {
        if a.len() > 1 && a.starts_with('-') {
            for c in a[1..].chars() {
                match c {
                    '1' => show[0] = false,
                    '2' => show[1] = false,
                    '3' => show[2] = false,
                    _ => return fail(usage, USAGE),
                }
            }
        } else {
            files.push(a.as_str());
        }
    }
    let [fa, fb] = files.as_slice() else {
        return fail(usage, USAGE);
    };
    match (read_operand("comm", fa), read_operand("comm", fb)) {
        (Ok(a), Ok(b)) => {
            out(&comm(&a, &b, show));
            0
        }
        (Err(why), _) | (_, Err(why)) => fail(&why, 1),
    }
}

/// `join` options: field separator (`None`: blank runs in, one space out), the 1-based
/// join field of each file, which unpaired lines to print (`-a`) and whether to print
/// only those (`-v`).
#[derive(Default)]
pub struct JoinOptions {
    pub sep: Option<char>,
    pub field: [usize; 2],
    pub unpaired: [bool; 2],
    pub only_unpaired: bool,
}

fn join_fields(line: &str, sep: Option<char>) -> Vec<&str> {
    match sep {
        None => line.split_whitespace().collect(),
        Some(c) => line.split(c).collect(),
    }
}

/// `join` of two texts sorted on their join fields (a merge join, as POSIX requires).
pub fn join(a: &[u8], b: &[u8], o: &JoinOptions) -> Vec<u8> {
    let ta = String::from_utf8_lossy(a);
    let tb = String::from_utf8_lossy(b);
    let ra: Vec<Vec<&str>> = ta.lines().map(|l| join_fields(l, o.sep)).collect();
    let rb: Vec<Vec<&str>> = tb.lines().map(|l| join_fields(l, o.sep)).collect();
    let fa = o.field[0].max(1) - 1;
    let fb = o.field[1].max(1) - 1;
    let key = |row: &Vec<&str>, f: usize| row.get(f).copied().unwrap_or("").to_string();
    let osep = o.sep.map_or(String::from(" "), |c| c.to_string());
    let mut outs = String::new();
    let mut line =
        |key: &str, left: Option<(&Vec<&str>, usize)>, right: Option<(&Vec<&str>, usize)>| {
            let mut parts = alloc::vec![key];
            for (row, skip) in [left, right].into_iter().flatten() {
                parts.extend(
                    row.iter()
                        .enumerate()
                        .filter(|(i, _)| *i != skip)
                        .map(|(_, f)| *f),
                );
            }
            outs.push_str(&parts.join(&osep));
            outs.push('\n');
        };
    let show_pairs = !o.only_unpaired;
    let (mut i, mut j) = (0, 0);
    while i < ra.len() && j < rb.len() {
        let (ka, kb) = (key(&ra[i], fa), key(&rb[j], fb));
        if ka < kb {
            if o.unpaired[0] {
                line(&ka, Some((&ra[i], fa)), None);
            }
            i += 1;
        } else if ka > kb {
            if o.unpaired[1] {
                line(&kb, None, Some((&rb[j], fb)));
            }
            j += 1;
        } else {
            let i_end = (i..ra.len())
                .find(|&x| key(&ra[x], fa) != ka)
                .unwrap_or(ra.len());
            let j_end = (j..rb.len())
                .find(|&y| key(&rb[y], fb) != kb)
                .unwrap_or(rb.len());
            if show_pairs {
                for left in &ra[i..i_end] {
                    for right in &rb[j..j_end] {
                        line(&ka, Some((left, fa)), Some((right, fb)));
                    }
                }
            }
            i = i_end;
            j = j_end;
        }
    }
    if o.unpaired[0] {
        for row in &ra[i..] {
            line(&key(row, fa), Some((row, fa)), None);
        }
    }
    if o.unpaired[1] {
        for row in &rb[j..] {
            line(&key(row, fb), None, Some((row, fb)));
        }
    }
    outs.into_bytes()
}

fn parse_join(args: &[String]) -> Result<(JoinOptions, [String; 2]), &'static str> {
    const U: &str = "Usage: join [-t CHAR] [-1 FIELD] [-2 FIELD] [-a 1|2] [-v 1|2] FILE1 FILE2";
    let mut o = JoinOptions {
        field: [1, 1],
        ..JoinOptions::default()
    };
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if !(a.starts_with('-') && a.len() > 1) {
            files.push(a.clone());
            continue;
        }
        let (flag, inline) = a.split_at(2);
        let value = if inline.is_empty() {
            it.next().map(String::as_str).ok_or(U)?
        } else {
            inline
        };
        let side = || match value {
            "1" => Ok(0),
            "2" => Ok(1),
            _ => Err(U),
        };
        match flag {
            "-t" => {
                let mut chars = value.chars();
                o.sep = Some(chars.next().ok_or(U)?);
                if chars.next().is_some() {
                    return Err(U);
                }
            }
            "-1" => o.field[0] = value.parse().map_err(|_| U)?,
            "-2" => o.field[1] = value.parse().map_err(|_| U)?,
            "-j" => o.field = [value.parse().map_err(|_| U)?; 2],
            "-a" => o.unpaired[side()?] = true,
            "-v" => {
                o.unpaired[side()?] = true;
                o.only_unpaired = true;
            }
            _ => return Err(U),
        }
    }
    let [a, b]: [String; 2] = files.try_into().map_err(|_| U)?;
    Ok((o, [a, b]))
}

pub fn cmd_join(args: &[String]) -> i32 {
    let (o, [fa, fb]) = match parse_join(args) {
        Ok(parsed) => parsed,
        Err(why) => return fail(why, USAGE),
    };
    match (read_operand("join", &fa), read_operand("join", &fb)) {
        (Ok(a), Ok(b)) => {
            out(&join(&a, &b, &o));
            0
        }
        (Err(why), _) | (_, Err(why)) => fail(&why, 1),
    }
}

// ── od ───────────────────────────────────────────────────────────────────────

/// One `od` output type: `o`ctal, he`x`, `d`ecimal, `u`nsigned or `c`haracter, of
/// `size` bytes per field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OdType {
    pub kind: u8,
    pub size: usize,
}

/// `od -t` type spec (`x1`, `o2`, `d4`, `u8`, `c`, `x` = `x4`...).
pub fn parse_od_type(spec: &str) -> Option<OdType> {
    let kind = *spec.as_bytes().first()?;
    if kind == b'c' {
        return (spec.len() == 1).then_some(OdType { kind, size: 1 });
    }
    if !b"oxdu".contains(&kind) {
        return None;
    }
    let size = match &spec[1..] {
        "" => 4,
        "C" => 1,
        "S" => 2,
        "I" => 4,
        "L" => 8,
        n => n.parse().ok()?,
    };
    matches!(size, 1 | 2 | 4 | 8).then_some(OdType { kind, size })
}

fn od_field_width(t: OdType) -> usize {
    let bits = t.size as u32 * 8;
    match t.kind {
        b'x' => t.size * 2,
        b'o' => (bits as usize).div_ceil(3),
        b'u' => format!("{}", u64::MAX >> (64 - bits)).len(),
        b'd' => format!("{}", i64::MIN >> (64 - bits)).len(),
        _ => 3,
    }
}

fn od_char(b: u8) -> String {
    match b {
        0 => String::from("\\0"),
        7 => String::from("\\a"),
        8 => String::from("\\b"),
        b'\t' => String::from("\\t"),
        b'\n' => String::from("\\n"),
        11 => String::from("\\v"),
        12 => String::from("\\f"),
        b'\r' => String::from("\\r"),
        0x20..=0x7e => (b as char).to_string(),
        _ => format!("{b:03o}"),
    }
}

/// `od` of `data`: 16 bytes per line in type `t`, addresses in `radix` (`o`, `x`, `d`
/// or `n` for none), repeated lines collapsed to `*` unless `verbose`.
pub fn od(data: &[u8], t: OdType, radix: u8, verbose: bool) -> String {
    let addr = |n: usize| match radix {
        b'x' => format!("{n:06x}"),
        b'd' => format!("{n:07}"),
        b'n' => String::new(),
        _ => format!("{n:07o}"),
    };
    let width = od_field_width(t);
    let mut outs = String::new();
    let mut prev: Option<&[u8]> = None;
    let mut starred = false;
    for (row, chunk) in data.chunks(16).enumerate() {
        if !verbose && chunk.len() == 16 && prev == Some(chunk) {
            if !starred {
                outs.push_str("*\n");
                starred = true;
            }
            continue;
        }
        prev = Some(chunk);
        starred = false;
        outs.push_str(&addr(row * 16));
        for field in chunk.chunks(t.size) {
            let mut word = [0u8; 8];
            word[..field.len()].copy_from_slice(field);
            let v = u64::from_le_bytes(word);
            let cell = match t.kind {
                b'c' => od_char(field[0]),
                b'x' => format!("{v:0width$x}"),
                b'o' => format!("{v:0width$o}"),
                b'u' => format!("{v}"),
                _ => {
                    let shift = 64 - t.size as u32 * 8;
                    format!("{}", ((v << shift) as i64) >> shift)
                }
            };
            outs.push(' ');
            outs.extend(core::iter::repeat_n(' ', width.saturating_sub(cell.len())));
            outs.push_str(&cell);
        }
        outs.push('\n');
    }
    if radix != b'n' {
        outs.push_str(&addr(data.len()));
        outs.push('\n');
    }
    outs
}

pub fn cmd_od(args: &[String]) -> i32 {
    let usage = "Usage: od [-A o|x|d|n] [-t TYPE] [-b|-c|-x|-d|-o] [-v] [FILE...]";
    let mut t = OdType {
        kind: b'o',
        size: 2,
    };
    let mut radix = b'o';
    let mut verbose = false;
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-b" => {
                t = OdType {
                    kind: b'o',
                    size: 1,
                }
            }
            "-c" => {
                t = OdType {
                    kind: b'c',
                    size: 1,
                }
            }
            "-x" => {
                t = OdType {
                    kind: b'x',
                    size: 2,
                }
            }
            "-d" => {
                t = OdType {
                    kind: b'u',
                    size: 2,
                }
            }
            "-o" => {
                t = OdType {
                    kind: b'o',
                    size: 2,
                }
            }
            "-v" => verbose = true,
            "-t" | "-A" => {
                let Some(v) = it.next() else {
                    return fail(usage, USAGE);
                };
                if a == "-t" {
                    match parse_od_type(v) {
                        Some(parsed) => t = parsed,
                        None => return fail(&format!("od: invalid type '{v}'"), USAGE),
                    }
                } else if matches!(v.as_str(), "o" | "x" | "d" | "n") {
                    radix = v.as_bytes()[0];
                } else {
                    return fail(usage, USAGE);
                }
            }
            f if f.starts_with("-t") => match parse_od_type(&f[2..]) {
                Some(parsed) => t = parsed,
                None => return fail(&format!("od: invalid type '{}'", &f[2..]), USAGE),
            },
            f if f.starts_with("-A") && matches!(&f[2..], "o" | "x" | "d" | "n") => {
                radix = f.as_bytes()[2];
            }
            f if f.starts_with('-') && f.len() > 1 => return fail(usage, USAGE),
            _ => files.push(a.clone()),
        }
    }
    match read_inputs("od", &files) {
        Ok(input) => {
            out(od(&input, t, radix, verbose).as_bytes());
            0
        }
        Err(why) => fail(&why, 1),
    }
}

// ── strings ──────────────────────────────────────────────────────────────────

/// Runs of at least `min` printable ASCII bytes (and tabs), one per line.
pub fn strings(data: &[u8], min: usize) -> Vec<u8> {
    let mut outb = Vec::new();
    for run in data.split(|&b| !(b == b'\t' || (0x20..0x7f).contains(&b))) {
        if run.len() >= min.max(1) {
            outb.extend_from_slice(run);
            outb.push(b'\n');
        }
    }
    outb
}

pub fn cmd_strings(args: &[String]) -> i32 {
    let usage = "Usage: strings [-n MIN] [FILE...]";
    let mut min = 4usize;
    let mut files = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let value = match a.as_str() {
            "-n" => it.next().map(String::as_str),
            "-a" => continue,
            n if n.starts_with("-n") => Some(&n[2..]),
            n if n.len() > 1
                && n.starts_with('-')
                && n[1..].bytes().all(|b| b.is_ascii_digit()) =>
            {
                Some(&n[1..])
            }
            f if f.starts_with('-') && f.len() > 1 => return fail(usage, USAGE),
            _ => {
                files.push(a.clone());
                continue;
            }
        };
        match value
            .and_then(|v| v.parse().ok())
            .filter(|&n: &usize| n > 0)
        {
            Some(n) => min = n,
            None => return fail(usage, USAGE),
        }
    }
    match read_inputs("strings", &files) {
        Ok(input) => {
            out(&strings(&input, min));
            0
        }
        Err(why) => fail(&why, 1),
    }
}

// ── yes ──────────────────────────────────────────────────────────────────────

/// Most bytes `yes` writes into a pipe or redirect: builtin stages run to completion
/// before their consumer, so an unbounded `yes` would exhaust the heap.
pub const YES_CAPTURE_MAX: usize = 64 * 1024;

/// The line `yes` repeats: its operands joined by spaces, else `y`.
pub fn yes_line(args: &[String]) -> String {
    let mut line = if args.is_empty() {
        String::from("y")
    } else {
        args.join(" ")
    };
    line.push('\n');
    line
}

/// `yes [STRING...]`: at an interactive terminal repeats until Ctrl-C (status 130);
/// into a pipe or redirect it stops after [`YES_CAPTURE_MAX`] bytes (status 0).
pub fn cmd_yes(args: &[String]) -> i32 {
    let line = yes_line(args);
    let mut block = String::new();
    while block.len() < 4096 {
        block.push_str(&line);
    }
    if crate::executor::interactive_terminal() {
        let latch = crate::executor::job_latch();
        loop {
            if latch.poll_now() {
                crate::executor::shell_console("^C\n");
                return crate::typed::INTERRUPTED_STATUS;
            }
            crate::executor::shell_console(&block);
        }
    }
    let mut written = 0;
    while written + block.len() <= YES_CAPTURE_MAX {
        out(block.as_bytes());
        written += block.len();
    }
    0
}

// ── split ────────────────────────────────────────────────────────────────────

/// How `split` cuts its input: every `n` lines or every `n` bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitBy {
    Lines(usize),
    Bytes(usize),
}

/// The pieces of `data` (each line keeps its newline).
pub fn split_pieces(data: &[u8], by: SplitBy) -> Vec<&[u8]> {
    match by {
        SplitBy::Bytes(n) => data.chunks(n.max(1)).collect(),
        SplitBy::Lines(n) => {
            let mut pieces = Vec::new();
            let mut start = 0;
            let mut count = 0;
            for (i, &b) in data.iter().enumerate() {
                if b == b'\n' {
                    count += 1;
                    if count == n.max(1) {
                        pieces.push(&data[start..=i]);
                        start = i + 1;
                        count = 0;
                    }
                }
            }
            if start < data.len() {
                pieces.push(&data[start..]);
            }
            pieces
        }
    }
}

/// Suffix number `i` of `len` letters (`aa`, `ab`…) or digits; `None` past the last.
pub fn split_suffix(i: usize, len: usize, numeric: bool) -> Option<String> {
    let base = if numeric { 10 } else { 26 };
    let mut rest = i;
    let mut digits = alloc::vec![0u8; len];
    for d in digits.iter_mut().rev() {
        *d = (rest % base) as u8;
        rest /= base;
    }
    if rest > 0 {
        return None;
    }
    Some(
        digits
            .iter()
            .map(|&d| {
                if numeric {
                    (b'0' + d) as char
                } else {
                    (b'a' + d) as char
                }
            })
            .collect(),
    )
}

/// `-b` size: a count with an optional `K`/`M` (1024-based) suffix.
pub fn parse_size(s: &str) -> Option<usize> {
    let (num, mult) = match s.as_bytes().last()? {
        b'k' | b'K' => (&s[..s.len() - 1], 1024),
        b'm' | b'M' => (&s[..s.len() - 1], 1024 * 1024),
        _ => (s, 1),
    };
    num.parse::<usize>()
        .ok()?
        .checked_mul(mult)
        .filter(|&n| n > 0)
}

pub fn cmd_split(args: &[String]) -> i32 {
    let usage = "Usage: split [-l LINES | -b SIZE] [-d] [-a LEN] [FILE [PREFIX]]";
    let mut by = SplitBy::Lines(1000);
    let mut numeric = false;
    let mut suffix_len = 2usize;
    let mut operands = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-d" => numeric = true,
            "-l" | "-b" | "-a" => {
                let Some(v) = it.next() else {
                    return fail(usage, USAGE);
                };
                let parsed = match a.as_str() {
                    "-l" => v
                        .parse()
                        .ok()
                        .filter(|&n| n > 0)
                        .map(|n| by = SplitBy::Lines(n)),
                    "-b" => parse_size(v).map(|n| by = SplitBy::Bytes(n)),
                    _ => v
                        .parse()
                        .ok()
                        .filter(|&n| (1..=8).contains(&n))
                        .map(|n| suffix_len = n),
                };
                if parsed.is_none() {
                    return fail(usage, USAGE);
                }
            }
            "-" => operands.push(a.clone()),
            f if f.starts_with('-') => return fail(usage, USAGE),
            _ => operands.push(a.clone()),
        }
    }
    let (input, prefix) = match operands.as_slice() {
        [] => ("-", "x"),
        [f] => (f.as_str(), "x"),
        [f, p] => (f.as_str(), p.as_str()),
        _ => return fail(usage, USAGE),
    };
    let data = match read_operand("split", input) {
        Ok(data) => data,
        Err(why) => return fail(&why, 1),
    };
    for (i, piece) in split_pieces(&data, by).iter().enumerate() {
        let Some(suffix) = split_suffix(i, suffix_len, numeric) else {
            return fail("split: output file suffixes exhausted", 1);
        };
        let name = format!("{prefix}{suffix}");
        if !crate::cmd_fs::vfs_write_chunked(&name, piece, false) {
            return fail(&format!("split: cannot write '{name}'"), 1);
        }
    }
    0
}

#[cfg(test)]
mod tests;
