//! File and script tools of the P3 command batch: `realpath`, `mktemp`, `expr`, `patch`,
//! `file`, `tree`.
//!
//! As in [`crate::cmd_text`], each tool is pure logic (host-tested in `cmd_tools/tests.rs`)
//! plus a thin `cmd_*` adapter over the VFS. Statuses: 0 success, 1 operational failure,
//! 2 usage (`expr`: 1 means a null or zero result, 2 an invalid expression).

extern crate alloc;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::cmd_text::{fail, lines, out, read_operand, USAGE};

// ── realpath ─────────────────────────────────────────────────────────────────

/// Symbolic links followed while resolving one path, as Linux `MAXSYMLINKS`.
pub const MAX_LINK_HOPS: usize = 40;

/// The absolute form of `path` (relative to `cwd`) with `.`/`..` folded and every
/// symbolic link component replaced by its target. `read_link` answers the stored
/// target of an absolute path, `None` when it is not a link.
pub fn canonicalize(
    cwd: &str,
    path: &str,
    read_link: &mut dyn FnMut(&str) -> Option<String>,
) -> Result<String, &'static str> {
    let mut queue: VecDeque<String> = VecDeque::new();
    let push_all = |queue: &mut VecDeque<String>, text: &str, front: bool| {
        let parts: Vec<String> = text
            .split('/')
            .filter(|c| !c.is_empty())
            .map(String::from)
            .collect();
        if front {
            for part in parts.into_iter().rev() {
                queue.push_front(part);
            }
        } else {
            queue.extend(parts);
        }
    };
    if !path.starts_with('/') {
        push_all(&mut queue, cwd, false);
    }
    push_all(&mut queue, path, false);
    let mut resolved = String::from("/");
    let mut hops = 0;
    while let Some(part) = queue.pop_front() {
        match part.as_str() {
            "." => {}
            ".." => pop_component(&mut resolved),
            name => {
                let candidate = join(&resolved, name);
                match read_link(&candidate) {
                    Some(target) => {
                        hops += 1;
                        if hops > MAX_LINK_HOPS {
                            return Err("Too many levels of symbolic links");
                        }
                        if target.starts_with('/') {
                            resolved = String::from("/");
                        }
                        push_all(&mut queue, &target, true);
                    }
                    None => resolved = candidate,
                }
            }
        }
    }
    Ok(resolved)
}

fn join(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn pop_component(path: &mut String) {
    let cut = path.rfind('/').unwrap_or(0);
    path.truncate(cut.max(1));
}

/// Parent directory of an absolute path (`/` for `/` and top-level entries).
fn parent_of(path: &str) -> &str {
    match path.rfind('/') {
        Some(0) | None => "/",
        Some(i) => &path[..i],
    }
}

pub fn cmd_realpath(args: &[String]) -> i32 {
    let usage = "Usage: realpath [-e|-m] [-s] PATH...";
    let (mut must_exist, mut missing_ok, mut no_links) = (false, false, false);
    let mut paths = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-e" => must_exist = true,
            "-m" => missing_ok = true,
            "-s" => no_links = true,
            "-q" => {}
            a if a.starts_with('-') && a.len() > 1 => return fail(usage, USAGE),
            _ => paths.push(arg),
        }
    }
    if paths.is_empty() {
        return fail(usage, USAGE);
    }
    let cwd = crate::cmd_cwd::get_shell_cwd().unwrap_or_else(|_| String::from("/"));
    let mut vfs = ostd::clients::VfsClient::new();
    let mut status = 0;
    for path in paths {
        let resolved = if no_links {
            Ok(crate::cmd_fs::resolve_path_from(&cwd, path))
        } else {
            canonicalize(&cwd, path, &mut |p| vfs.read_link(p).ok())
        };
        let resolved = match resolved {
            Ok(resolved) => resolved,
            Err(why) => {
                status = fail(&format!("realpath: {path}: {why}"), 1);
                continue;
            }
        };
        let exists = |p: &str| crate::cmd_fs::stat_file_vfs(p).is_some();
        let ok = missing_ok
            || if must_exist {
                exists(&resolved)
            } else {
                matches!(
                    crate::cmd_fs::stat_file_vfs(parent_of(&resolved)),
                    Some((_, true))
                )
            };
        if ok {
            out(resolved.as_bytes());
            out(b"\n");
        } else {
            status = fail(&format!("realpath: {path}: No such file or directory"), 1);
        }
    }
    status
}

// ── mktemp ───────────────────────────────────────────────────────────────────

const TEMP_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

/// `template` with its trailing run of `X` (at least 3) replaced by characters drawn
/// from `random`; `None` when the template has fewer than 3 trailing `X` or `random`
/// is too short.
pub fn fill_template(template: &str, random: &[u8]) -> Option<String> {
    let xs = template.bytes().rev().take_while(|&b| b == b'X').count();
    if xs < 3 || random.len() < xs {
        return None;
    }
    let mut name = String::from(&template[..template.len() - xs]);
    for &byte in &random[..xs] {
        name.push(TEMP_ALPHABET[usize::from(byte) % TEMP_ALPHABET.len()] as char);
    }
    Some(name)
}

pub fn cmd_mktemp(args: &[String]) -> i32 {
    let usage = "Usage: mktemp [-d] [-q] [-u] [-p DIR | -t] [TEMPLATE]";
    let (mut dir, mut quiet, mut dry, mut in_tmp) = (false, false, false, false);
    let mut base: Option<String> = None;
    let mut template: Option<&String> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-d" => dir = true,
            "-q" => quiet = true,
            "-u" => dry = true,
            "-t" => in_tmp = true,
            "-p" => match it.next() {
                Some(d) => base = Some(d.clone()),
                None => return fail(usage, USAGE),
            },
            a if a.starts_with("-p") && a.len() > 2 => base = Some(String::from(&a[2..])),
            a if a.starts_with('-') && a.len() > 1 => return fail(usage, USAGE),
            _ if template.is_some() => return fail(usage, USAGE),
            _ => template = Some(arg),
        }
    }
    let tmpdir = || {
        crate::shell_state::get_var("TMPDIR")
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| String::from("/tmp"))
    };
    let name = template.map_or("tmp.XXXXXXXXXX", String::as_str);
    if template.is_some_and(|t| t.contains('/')) && (in_tmp || base.is_some()) {
        return fail("mktemp: template must not contain '/' with -p or -t", 1);
    }
    let prefix = match base {
        Some(base) => Some(base),
        None if in_tmp || template.is_none() => Some(tmpdir()),
        None => None,
    };
    let pattern = match prefix {
        Some(prefix) => format!("{}/{name}", prefix.trim_end_matches('/')),
        None => String::from(name),
    };
    for _ in 0..16 {
        let mut random = [0u8; 64];
        if ostd::syscall::sys_get_random(&mut random) == 0 {
            return fail("mktemp: no random bytes available", 1);
        }
        let Some(path) = fill_template(&pattern, &random) else {
            return fail(&format!("mktemp: too few X's in template '{name}'"), 1);
        };
        let resolved = crate::cmd_fs::resolve_shell_path(&path);
        if crate::cmd_fs::stat_file_vfs(&resolved).is_some() {
            continue;
        }
        let made = dry
            || if dir {
                crate::cmd_fs::make_dir(&resolved)
            } else {
                crate::cmd_fs::write_file(&resolved, &[])
            };
        if !made {
            if quiet {
                return 1;
            }
            return fail(&format!("mktemp: failed to create '{path}'"), 1);
        }
        out(path.as_bytes());
        out(b"\n");
        return 0;
    }
    fail("mktemp: every name tried already exists", 1)
}

// ── expr ─────────────────────────────────────────────────────────────────────

/// Why an `expr` expression has no value; every case is status 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExprError(pub String);

fn expr_err(message: &str) -> ExprError {
    ExprError(String::from(message))
}

/// GNU `expr`'s null test: the empty string or an integer zero (`0`, `-0`, `00`).
pub fn expr_null(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value);
    value.is_empty() || (!digits.is_empty() && digits.bytes().all(|b| b == b'0'))
}

fn expr_int(value: &str) -> Option<i64> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok()
}

struct ExprParser<'a> {
    tokens: &'a [String],
    pos: usize,
}

impl ExprParser<'_> {
    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(String::as_str)
    }

    fn eat(&mut self, ops: &[&str]) -> Option<String> {
        let tok = String::from(self.peek()?);
        if ops.contains(&tok.as_str()) {
            self.pos += 1;
            return Some(tok);
        }
        None
    }

    fn next_arg(&mut self) -> Result<String, ExprError> {
        let tok = self
            .tokens
            .get(self.pos)
            .ok_or_else(|| expr_err("syntax error: missing argument"))?;
        self.pos += 1;
        Ok(tok.clone())
    }

    fn or(&mut self) -> Result<String, ExprError> {
        let mut left = self.and()?;
        while self.eat(&["|"]).is_some() {
            let right = self.and()?;
            if expr_null(&left) {
                left = if expr_null(&right) {
                    String::from("0")
                } else {
                    right
                };
            }
        }
        Ok(left)
    }

    fn and(&mut self) -> Result<String, ExprError> {
        let mut left = self.compare()?;
        while self.eat(&["&"]).is_some() {
            let right = self.compare()?;
            if expr_null(&left) || expr_null(&right) {
                left = String::from("0");
            }
        }
        Ok(left)
    }

    fn compare(&mut self) -> Result<String, ExprError> {
        let mut left = self.sum()?;
        while let Some(op) = self.eat(&["<", "<=", "=", "==", "!=", ">=", ">"]) {
            let right = self.sum()?;
            let order = match (expr_int(&left), expr_int(&right)) {
                (Some(a), Some(b)) => a.cmp(&b),
                _ => left.as_bytes().cmp(right.as_bytes()),
            };
            let holds = match op.as_str() {
                "<" => order.is_lt(),
                "<=" => order.is_le(),
                "=" | "==" => order.is_eq(),
                "!=" => order.is_ne(),
                ">=" => order.is_ge(),
                _ => order.is_gt(),
            };
            left = String::from(if holds { "1" } else { "0" });
        }
        Ok(left)
    }

    fn arith(op: &str, left: &str, right: &str) -> Result<String, ExprError> {
        let (Some(a), Some(b)) = (expr_int(left), expr_int(right)) else {
            return Err(expr_err("non-integer argument"));
        };
        let value = match op {
            "+" => a.checked_add(b),
            "-" => a.checked_sub(b),
            "*" => a.checked_mul(b),
            _ if b == 0 => return Err(expr_err("division by zero")),
            "/" => a.checked_div(b),
            _ => a.checked_rem(b),
        };
        value
            .map(|v| v.to_string())
            .ok_or_else(|| expr_err("integer result out of range"))
    }

    fn sum(&mut self) -> Result<String, ExprError> {
        let mut left = self.product()?;
        while let Some(op) = self.eat(&["+", "-"]) {
            let right = self.product()?;
            left = Self::arith(&op, &left, &right)?;
        }
        Ok(left)
    }

    fn product(&mut self) -> Result<String, ExprError> {
        let mut left = self.matching()?;
        while let Some(op) = self.eat(&["*", "/", "%"]) {
            let right = self.matching()?;
            left = Self::arith(&op, &left, &right)?;
        }
        Ok(left)
    }

    fn regex_match(text: &str, pattern: &str) -> Result<String, ExprError> {
        use text_engine::matcher::{bre_prefix_match, PrefixMatch};
        match bre_prefix_match(pattern, text) {
            Ok(PrefixMatch::Length(n)) => Ok(n.to_string()),
            Ok(PrefixMatch::Group(group)) => Ok(group),
            Err(error) => Err(ExprError(String::from(error.message()))),
        }
    }

    fn matching(&mut self) -> Result<String, ExprError> {
        let mut left = self.primary()?;
        while self.eat(&[":"]).is_some() {
            let right = self.primary()?;
            left = Self::regex_match(&left, &right)?;
        }
        Ok(left)
    }

    fn primary(&mut self) -> Result<String, ExprError> {
        let tok = self.next_arg()?;
        match tok.as_str() {
            "(" => {
                let value = self.or()?;
                if self.eat(&[")"]).is_none() {
                    return Err(expr_err("syntax error: expecting ')'"));
                }
                Ok(value)
            }
            ")" => Err(expr_err("syntax error: unexpected ')'")),
            "+" => self.next_arg(),
            "length" => Ok(self.next_arg()?.chars().count().to_string()),
            "match" => {
                let text = self.next_arg()?;
                let pattern = self.next_arg()?;
                Self::regex_match(&text, &pattern)
            }
            "index" => {
                let text = self.next_arg()?;
                let set = self.next_arg()?;
                let at = text.chars().position(|c| set.contains(c));
                Ok(at.map_or(0, |i| i + 1).to_string())
            }
            "substr" => {
                let text = self.next_arg()?;
                let pos = expr_int(&self.next_arg()?);
                let len = expr_int(&self.next_arg()?);
                Ok(match (pos, len) {
                    (Some(p), Some(l)) if p >= 1 && l >= 1 => {
                        text.chars().skip(p as usize - 1).take(l as usize).collect()
                    }
                    _ => String::new(),
                })
            }
            _ => Ok(tok),
        }
    }
}

/// Evaluate an `expr` argument list (each operator and operand is one argument).
pub fn expr_eval(args: &[String]) -> Result<String, ExprError> {
    if args.is_empty() {
        return Err(expr_err("missing operand"));
    }
    let mut parser = ExprParser {
        tokens: args,
        pos: 0,
    };
    let value = parser.or()?;
    if let Some(extra) = parser.peek() {
        return Err(ExprError(format!(
            "syntax error: unexpected argument '{extra}'"
        )));
    }
    Ok(value)
}

pub fn cmd_expr(args: &[String]) -> i32 {
    match expr_eval(args) {
        Ok(value) => {
            out(value.as_bytes());
            out(b"\n");
            i32::from(expr_null(&value))
        }
        Err(ExprError(why)) => fail(&format!("expr: {why}"), 2),
    }
}

// ── patch ────────────────────────────────────────────────────────────────────

/// One `@@` hunk of a unified diff. `lines` are `(b' '|b'-'|b'+', text)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: usize,
    pub new_start: usize,
    pub lines: Vec<(u8, Vec<u8>)>,
    /// The old (new) side's last line has no final newline (`\ No newline…`).
    pub old_no_eol: bool,
    pub new_no_eol: bool,
}

impl Hunk {
    fn reversed(&self) -> Self {
        Self {
            old_start: self.new_start,
            new_start: self.old_start,
            lines: self
                .lines
                .iter()
                .map(|(kind, text)| {
                    let kind = match kind {
                        b'-' => b'+',
                        b'+' => b'-',
                        k => *k,
                    };
                    (kind, text.clone())
                })
                .collect(),
            old_no_eol: self.new_no_eol,
            new_no_eol: self.old_no_eol,
        }
    }

    fn side(&self, kind: u8) -> Vec<&[u8]> {
        self.lines
            .iter()
            .filter(|(k, _)| *k == b' ' || *k == kind)
            .map(|(_, text)| text.as_slice())
            .collect()
    }
}

/// The hunks for one file: the `---` and `+++` names (timestamps dropped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilePatch {
    pub old: String,
    pub new: String,
    pub hunks: Vec<Hunk>,
}

fn header_name(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    let name = text.split('\t').next().unwrap_or("");
    String::from(name.trim_end())
}

fn parse_range(text: &str) -> Option<(usize, usize)> {
    let (start, len) = match text.split_once(',') {
        Some((s, l)) => (s.parse().ok()?, l.parse().ok()?),
        None => (text.parse().ok()?, 1),
    };
    Some((start, len))
}

fn parse_hunk_header(line: &[u8]) -> Option<(usize, usize, usize, usize)> {
    let text = core::str::from_utf8(line).ok()?;
    let rest = text.strip_prefix("@@ -")?;
    let (old, rest) = rest.split_once(" +")?;
    let (new, _) = rest.split_once(" @@")?;
    let (os, ol) = parse_range(old)?;
    let (ns, nl) = parse_range(new)?;
    Some((os, ol, ns, nl))
}

/// Every file section of a unified diff (`diff -u`, `git diff`); text outside the
/// sections (`diff --git`, `index`, commentary) is skipped.
pub fn parse_patch(text: &[u8]) -> Result<Vec<FilePatch>, String> {
    let all: Vec<&[u8]> = lines(text).collect();
    let mut files = Vec::new();
    let mut i = 0;
    while i < all.len() {
        let line = all[i];
        if !(line.starts_with(b"--- ") && all.get(i + 1).is_some_and(|n| n.starts_with(b"+++ "))) {
            i += 1;
            continue;
        }
        let mut file = FilePatch {
            old: header_name(&line[4..]),
            new: header_name(&all[i + 1][4..]),
            hunks: Vec::new(),
        };
        i += 2;
        while let Some((os, ol, ns, nl)) = all.get(i).and_then(|l| parse_hunk_header(l)) {
            i += 1;
            let mut hunk = Hunk {
                old_start: os,
                new_start: ns,
                lines: Vec::new(),
                old_no_eol: false,
                new_no_eol: false,
            };
            let (mut old_left, mut new_left) = (ol, nl);
            while old_left > 0 || new_left > 0 {
                let Some(&body) = all.get(i) else {
                    return Err(format!("patch: hunk at line {} ends early", i + 1));
                };
                // An empty line is a context line whose leading space was stripped.
                let (kind, text) = match body.first() {
                    None => (b' ', &body[..0]),
                    Some(&k @ (b' ' | b'-' | b'+')) => (k, &body[1..]),
                    Some(b'\\') => {
                        mark_no_eol(&mut hunk);
                        i += 1;
                        continue;
                    }
                    Some(_) => return Err(format!("patch: malformed hunk line {}", i + 1)),
                };
                let (old_used, new_used) = match kind {
                    b' ' => (1, 1),
                    b'-' => (1, 0),
                    _ => (0, 1),
                };
                if old_used > old_left || new_used > new_left {
                    return Err(format!("patch: hunk line {} exceeds its counts", i + 1));
                }
                old_left -= old_used;
                new_left -= new_used;
                hunk.lines.push((kind, text.to_vec()));
                i += 1;
            }
            // A `\ No newline at end of file` marker after the hunk's last line.
            if all.get(i).is_some_and(|l| l.starts_with(b"\\")) {
                mark_no_eol(&mut hunk);
                i += 1;
            }
            file.hunks.push(hunk);
        }
        files.push(file);
    }
    if files.is_empty() {
        return Err(String::from("patch: no unified diff found in the input"));
    }
    Ok(files)
}

/// A `\ No newline at end of file` marker: the side(s) of the line before it end
/// without a newline.
fn mark_no_eol(hunk: &mut Hunk) {
    match hunk.lines.last().map(|(kind, _)| *kind) {
        Some(b'-') => hunk.old_no_eol = true,
        Some(b'+') => hunk.new_no_eol = true,
        Some(_) => {
            hunk.old_no_eol = true;
            hunk.new_no_eol = true;
        }
        None => {}
    }
}

/// Apply `hunks` to `orig`. A hunk whose old lines are not at its stated line is
/// searched for nearby (any offset, never before the previous hunk); context must
/// match exactly. `Err(n)`: hunk `n` (1-based) found no place.
pub fn apply_hunks(orig: &[u8], hunks: &[Hunk], reverse: bool) -> Result<Vec<u8>, usize> {
    let src: Vec<&[u8]> = lines(orig).collect();
    let mut eol = orig.is_empty() || orig.ends_with(b"\n");
    let mut result: Vec<&[u8]> = Vec::new();
    let mut owned: Vec<Hunk> = Vec::new();
    for hunk in hunks {
        owned.push(if reverse {
            hunk.reversed()
        } else {
            hunk.clone()
        });
    }
    let mut cursor = 0usize;
    let mut offset = 0isize;
    for (index, hunk) in owned.iter().enumerate() {
        let old = hunk.side(b'-');
        let new = hunk.side(b'+');
        let stated = if old.is_empty() {
            hunk.old_start
        } else {
            hunk.old_start.saturating_sub(1)
        };
        let expected = (stated as isize + offset).max(cursor as isize) as usize;
        let fits = |at: usize| at + old.len() <= src.len() && src[at..at + old.len()] == old[..];
        let mut place = None;
        for distance in 0..=src.len().max(expected) {
            if expected + distance <= src.len() && fits(expected + distance) {
                place = Some(expected + distance);
                break;
            }
            if distance <= expected && expected - distance >= cursor && fits(expected - distance) {
                place = Some(expected - distance);
                break;
            }
        }
        let Some(at) = place else {
            return Err(index + 1);
        };
        offset = at as isize - stated as isize;
        result.extend_from_slice(&src[cursor..at]);
        result.extend(new.iter().copied());
        cursor = at + old.len();
        if cursor == src.len() {
            eol = !hunk.new_no_eol;
        }
    }
    result.extend_from_slice(&src[cursor..]);
    let mut out = Vec::new();
    for (i, line) in result.iter().enumerate() {
        out.extend_from_slice(line);
        if i + 1 < result.len() || eol {
            out.push(b'\n');
        }
    }
    Ok(out)
}

/// `name` with its first `strip` components removed (`-pN`); `None` strip keeps only
/// the base name (POSIX without `-p`). `None` when too few components remain.
pub fn strip_components(name: &str, strip: Option<usize>) -> Option<String> {
    if name == "/dev/null" {
        return Some(String::from(name));
    }
    match strip {
        None => name.rsplit('/').next().map(String::from),
        Some(0) => Some(String::from(name)),
        Some(n) => {
            let parts: Vec<&str> = name.split('/').collect();
            (parts.len() > n).then(|| parts[n..].join("/"))
        }
    }
}

pub fn cmd_patch(args: &[String]) -> i32 {
    let usage = "Usage: patch [-pN] [-R] [--dry-run] [-i PATCHFILE] [FILE]";
    let (mut strip, mut reverse, mut dry) = (None, false, false);
    let mut input: Option<String> = None;
    let mut target: Option<&String> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-R" | "--reverse" => reverse = true,
            "--dry-run" => dry = true,
            "-p" | "-i" => {
                let Some(value) = it.next() else {
                    return fail(usage, USAGE);
                };
                if arg == "-i" {
                    input = Some(value.clone());
                } else {
                    match value.parse() {
                        Ok(n) => strip = Some(n),
                        Err(_) => return fail(usage, USAGE),
                    }
                }
            }
            a if a.starts_with("-p") => match a[2..].parse() {
                Ok(n) => strip = Some(n),
                Err(_) => return fail(usage, USAGE),
            },
            a if a.starts_with("-i") => input = Some(String::from(&a[2..])),
            a if a.starts_with('-') && a.len() > 1 => return fail(usage, USAGE),
            _ if target.is_some() => return fail(usage, USAGE),
            _ => target = Some(arg),
        }
    }
    let text = match read_operand("patch", input.as_deref().unwrap_or("-")) {
        Ok(text) => text,
        Err(why) => return fail(&why, 2),
    };
    let files = match parse_patch(&text) {
        Ok(files) => files,
        Err(why) => return fail(&why, 2),
    };
    let exists = |p: &str| crate::cmd_fs::stat_file_vfs(&crate::cmd_fs::resolve_shell_path(p));
    let mut status = 0;
    for file in &files {
        let (old, new) = if reverse {
            (&file.new, &file.old)
        } else {
            (&file.old, &file.new)
        };
        // `git diff` names (`a/…`, `b/…`) mean `-p1` when no `-p` was given, as GNU patch.
        let strip = strip.or_else(|| {
            (file.old.starts_with("a/") || file.old == "/dev/null")
                .then_some(())
                .and((file.new.starts_with("b/") || file.new == "/dev/null").then_some(1))
        });
        let old = strip_components(old, strip);
        let new = strip_components(new, strip);
        let creates = old.as_deref() == Some("/dev/null");
        let deletes = new.as_deref() == Some("/dev/null");
        let name = match target {
            Some(t) => t.clone(),
            None if deletes => old.unwrap_or_default(),
            None if creates => new.unwrap_or_default(),
            None => match (new, old) {
                (Some(n), _) if exists(&n).is_some() => n,
                (_, Some(o)) if exists(&o).is_some() => o,
                (Some(n), _) => n,
                (None, Some(o)) => o,
                (None, None) => String::new(),
            },
        };
        if name.is_empty() {
            status = fail("patch: cannot tell which file to patch (try -p)", 1);
            continue;
        }
        let orig = if creates && target.is_none() {
            if exists(&name).is_some_and(|(size, _)| size > 0) {
                status = fail(&format!("patch: {name}: file already exists"), 1);
                continue;
            }
            Vec::new()
        } else {
            match read_operand("patch", &name) {
                Ok(bytes) => bytes,
                Err(why) => {
                    status = fail(&format!("{why} (can't find file to patch)"), 1);
                    continue;
                }
            }
        };
        let patched = match apply_hunks(&orig, &file.hunks, reverse) {
            Ok(patched) => patched,
            Err(hunk) => {
                status = fail(&format!("patch: {name}: hunk #{hunk} FAILED"), 1);
                continue;
            }
        };
        out(format!(
            "{} file {name}\n",
            if dry { "checking" } else { "patching" }
        )
        .as_bytes());
        if dry {
            continue;
        }
        let resolved = crate::cmd_fs::resolve_shell_path(&name);
        let written = if deletes && patched.is_empty() {
            crate::cmd_fs::unlink(&resolved)
        } else {
            make_parents(&resolved);
            crate::cmd_fs::vfs_write_chunked(&resolved, &patched, false)
        };
        if !written {
            status = fail(&format!("patch: {name}: cannot write"), 1);
        }
    }
    status
}

/// Create the missing directories above the absolute `path` (a new file's parents).
fn make_parents(path: &str) {
    let parent = parent_of(path);
    if parent == "/" || crate::cmd_fs::stat_file_vfs(parent).is_some() {
        return;
    }
    make_parents(parent);
    let _ = crate::cmd_fs::make_dir(parent);
}

// ── file ─────────────────────────────────────────────────────────────────────

/// Bytes `file` reads from the start of each file.
const FILE_HEAD: usize = 1024;

fn elf_description(head: &[u8]) -> String {
    let class = match head.get(4) {
        Some(1) => "32-bit",
        Some(2) => "64-bit",
        _ => return String::from("ELF, invalid class"),
    };
    let big = head.get(5) == Some(&2);
    let half = |at: usize| {
        head.get(at..at + 2).map(|b| {
            if big {
                u16::from_be_bytes([b[0], b[1]])
            } else {
                u16::from_le_bytes([b[0], b[1]])
            }
        })
    };
    let kind = match half(16) {
        Some(1) => "relocatable",
        Some(2) => "executable",
        Some(3) => "shared object",
        Some(4) => "core file",
        _ => "unknown type",
    };
    let machine = match half(18) {
        Some(0x03) => "Intel 80386",
        Some(0x28) => "ARM",
        Some(0x3e) => "x86-64",
        Some(0xb7) => "ARM aarch64",
        Some(0xf3) => "RISC-V",
        Some(other) => return format!("ELF {class} {} {kind}, machine {other:#x}", order(big)),
        None => "unknown machine",
    };
    format!("ELF {class} {} {kind}, {machine}", order(big))
}

fn order(big: bool) -> &'static str {
    if big {
        "MSB"
    } else {
        "LSB"
    }
}

/// What `file` says about content starting with `head` (`size` is the whole length).
pub fn describe_content(head: &[u8], size: usize) -> String {
    if size == 0 {
        return String::from("empty");
    }
    if head.starts_with(b"\x7fELF") {
        return elf_description(head);
    }
    if head.starts_with(&[0x1f, 0x8b]) {
        return String::from("gzip compressed data");
    }
    if head.get(257..262) == Some(b"ustar") {
        return String::from("POSIX tar archive");
    }
    let magic: [(&[u8], &str); 5] = [
        (b"PK\x03\x04", "Zip archive data"),
        (b"\x89PNG\r\n\x1a\n", "PNG image data"),
        (b"%PDF-", "PDF document"),
        (b"\xff\xd8\xff", "JPEG image data"),
        (b"\0asm", "WebAssembly (wasm) binary module"),
    ];
    if let Some((_, what)) = magic.iter().find(|(m, _)| head.starts_with(m)) {
        return String::from(*what);
    }
    // A cut in the middle of a UTF-8 sequence at the end of `head` is still text.
    let text = match core::str::from_utf8(head) {
        Ok(text) => Some(text),
        Err(e) if e.error_len().is_none() => core::str::from_utf8(&head[..e.valid_up_to()]).ok(),
        Err(_) => None,
    };
    let Some(text) = text.filter(|t| !t.contains('\0')) else {
        return String::from("data");
    };
    // `head`, not `text`: a sequence cut at the end still makes the content UTF-8.
    let mut what = String::from(if head.is_ascii() {
        "ASCII text"
    } else {
        "Unicode text, UTF-8 text"
    });
    if let Some(line) = text.strip_prefix("#!") {
        let interp = line.lines().next().unwrap_or("").trim();
        let mut words = interp.split_whitespace();
        let first = words.next().unwrap_or("");
        let program = if first.ends_with("/env") {
            words.next().unwrap_or(first)
        } else {
            first
        };
        what = format!("{program} script, {what} executable");
    }
    if text.contains("\r\n") {
        what.push_str(", with CRLF line terminators");
    }
    what
}

/// The first [`FILE_HEAD`] bytes of the absolute `path`: a ranged VFS read, else the
/// first bytes of a kernel BootFS file, else the whole-file reader cut down.
fn read_head(path: &str) -> Result<Vec<u8>, &'static str> {
    let (dir, name) = (parent_of(path), path.rsplit('/').next().unwrap_or(""));
    let mut vfs = ostd::clients::VfsClient::new();
    if let Ok(handle) = vfs.open_root_dir(dir) {
        let opened = vfs.open_file_at(handle, name);
        let _ = vfs.close_dir(handle);
        if let Ok(file) = opened {
            let mut head = alloc::vec![0u8; FILE_HEAD];
            let mut filled = 0;
            let mut failed = false;
            while filled < FILE_HEAD {
                match vfs.read_chunk(file, filled as u64, &mut head[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(_) => {
                        failed = true;
                        break;
                    }
                }
            }
            let _ = vfs.close_file(file);
            if !failed {
                head.truncate(filled);
                return Ok(head);
            }
        }
    }
    // A boot-image file (`/bin`): its first bytes from BootFS, at any size.
    if crate::cmd_fs::bootfs_fallback_allowed(path) {
        if let Ok(fd) = ostd::syscall::sys_open(path) {
            let mut head = alloc::vec![0u8; FILE_HEAD];
            let mut filled = 0;
            while filled < FILE_HEAD {
                match ostd::syscall::sys_read(fd, &mut head[filled..]) {
                    Ok(n) if n > 0 => filled += n,
                    _ => break,
                }
            }
            ostd::syscall::sys_close(fd);
            head.truncate(filled);
            return Ok(head);
        }
    }
    crate::cmd_fs::read_path_bytes_exact(path).map(|mut bytes| {
        bytes.truncate(FILE_HEAD);
        bytes
    })
}

pub fn cmd_file(args: &[String]) -> i32 {
    let paths: Vec<&String> = args.iter().filter(|a| a.as_str() != "-b").collect();
    let brief = paths.len() < args.len();
    if paths.is_empty() || paths.iter().any(|p| p.starts_with('-') && p.len() > 1) {
        return fail("Usage: file [-b] FILE...", USAGE);
    }
    let mut vfs = ostd::clients::VfsClient::new();
    let mut status = 0;
    for path in paths {
        let resolved = crate::cmd_fs::resolve_shell_path(path);
        let what = if let Ok(target) = vfs.read_link(&resolved) {
            format!("symbolic link to {target}")
        } else {
            match crate::cmd_fs::stat_file_vfs(&resolved) {
                Some((_, true)) => String::from("directory"),
                Some((size, false)) => match read_head(&resolved) {
                    Ok(head) => describe_content(&head, size),
                    Err(why) => format!("cannot open ({why})"),
                },
                None => match read_head(&resolved) {
                    Ok(head) => describe_content(&head, head.len()),
                    Err(_) => {
                        status = 1;
                        String::from("cannot open (No such file or directory)")
                    }
                },
            }
        };
        if brief {
            out(format!("{what}\n").as_bytes());
        } else {
            out(format!("{path}: {what}\n").as_bytes());
        }
    }
    status
}

// ── tree ─────────────────────────────────────────────────────────────────────

/// Directory depth `tree` descends at most (the `find` bound).
pub const TREE_MAX_DEPTH: usize = 16;

/// Answers the `(name, is_dir)` entries of a directory, `None` when it cannot be read.
pub type DirLister<'a> = dyn FnMut(&str) -> Option<Vec<(String, bool)>> + 'a;

#[derive(Debug, Clone, Copy, Default)]
pub struct TreeOptions {
    pub all: bool,
    pub dirs_only: bool,
    /// `-L`: levels shown below the root (`None`: [`TREE_MAX_DEPTH`]).
    pub level: Option<usize>,
}

/// Counts of a rendered tree.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TreeCounts {
    pub dirs: usize,
    pub files: usize,
}

/// Render the tree under `root` (absolute) in `tree`'s box drawing. `list` answers the
/// `(name, is_dir)` entries of a directory, `None` when it cannot be read.
pub fn render_tree(
    root: &str,
    options: &TreeOptions,
    list: &mut DirLister<'_>,
    out: &mut String,
) -> TreeCounts {
    let mut counts = TreeCounts::default();
    let limit = options.level.unwrap_or(TREE_MAX_DEPTH).min(TREE_MAX_DEPTH);
    walk_tree(root, "", 1, limit, options, list, out, &mut counts);
    counts
}

#[allow(clippy::too_many_arguments)]
fn walk_tree(
    dir: &str,
    indent: &str,
    depth: usize,
    limit: usize,
    options: &TreeOptions,
    list: &mut DirLister<'_>,
    out: &mut String,
    counts: &mut TreeCounts,
) {
    if depth > limit {
        return;
    }
    let Some(mut entries) = list(dir) else {
        return;
    };
    entries.retain(|(name, is_dir)| {
        (options.all || !name.starts_with('.')) && (!options.dirs_only || *is_dir)
    });
    entries.sort();
    let last = entries.len().saturating_sub(1);
    for (i, (name, is_dir)) in entries.iter().enumerate() {
        let (branch, more) = if i == last {
            ("\u{2514}\u{2500}\u{2500} ", "    ")
        } else {
            ("\u{251c}\u{2500}\u{2500} ", "\u{2502}   ")
        };
        out.push_str(indent);
        out.push_str(branch);
        out.push_str(name);
        out.push('\n');
        if *is_dir {
            counts.dirs += 1;
            let child = join(dir, name);
            let indent = format!("{indent}{more}");
            walk_tree(
                &child,
                &indent,
                depth + 1,
                limit,
                options,
                list,
                out,
                counts,
            );
        } else {
            counts.files += 1;
        }
    }
}

/// `tree`'s closing line: `2 directories, 1 file`.
pub fn tree_summary(counts: TreeCounts, dirs_only: bool) -> String {
    let plural =
        |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
    let dirs = plural(counts.dirs, "directory", "directories");
    if dirs_only {
        dirs
    } else {
        format!("{dirs}, {}", plural(counts.files, "file", "files"))
    }
}

pub fn cmd_tree(args: &[String]) -> i32 {
    let usage = "Usage: tree [-a] [-d] [-L LEVEL] [DIR...]";
    let mut options = TreeOptions::default();
    let mut roots = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "-a" => options.all = true,
            "-d" => options.dirs_only = true,
            "-L" => match it.next().and_then(|v| v.parse().ok()).filter(|&n| n > 0) {
                Some(n) => options.level = Some(n),
                None => return fail(usage, USAGE),
            },
            a if a.starts_with('-') && a.len() > 1 => return fail(usage, USAGE),
            _ => roots.push(arg.clone()),
        }
    }
    if roots.is_empty() {
        roots.push(String::from("."));
    }
    let mut total = TreeCounts::default();
    let mut status = 0;
    for root in &roots {
        let resolved = crate::cmd_fs::resolve_shell_path(root);
        if !matches!(crate::cmd_fs::stat_file_vfs(&resolved), Some((_, true))) && resolved != "/" {
            status = fail(&format!("tree: {root}: not a directory"), 1);
            continue;
        }
        let mut text = format!("{root}\n");
        let counts = render_tree(
            &resolved,
            &options,
            &mut |dir| crate::cmd_fs::vfs_list_dir_details(dir),
            &mut text,
        );
        total.dirs += counts.dirs;
        total.files += counts.files;
        out(text.as_bytes());
    }
    out(format!("\n{}\n", tree_summary(total, options.dirs_only)).as_bytes());
    status
}

#[cfg(test)]
mod tests;
