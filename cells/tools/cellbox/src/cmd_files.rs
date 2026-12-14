//! File tools (B4): `ln -s`, `readlink`, `chmod`, `tar`, `gzip`/`gunzip`/`zcat`.
//!
//! Links are the VFS's stored-only symbolic links (ABI §36): `ln -s` stores the target
//! text, `readlink` prints it, and nothing here follows one. Only CellosFS mounts (`/srv`,
//! `/data`) keep links; elsewhere `ln -s` reports "not supported". Hard links do not exist.
//!
//! `chmod` stores the permission bits (`0o777`) through the VFS `SetMode` request (ABI
//! record 40) where the backend keeps them (CellosFS mounts, RamFS `/tmp`); elsewhere it
//! reports "not supported". The bits are advisory labels for tools that read them (`ls -l`,
//! `stat`, SFTP): authority stays capabilities and VFS path policy, nothing checks them.
//! An entry never `chmod`ed shows as `0644` (file) / `0755` (directory). setuid, setgid
//! and sticky are accepted and dropped. Links are never followed: one is refused.
//!
//! `tar` reads and writes POSIX ustar archives (`c`, `x`, `t`, `v`, `f`, `-C`, `z`).
//! Members are files, directories and symbolic links; the whole archive is held in
//! memory, bounded by [`TAR_MAX`]. Extraction refuses absolute and `..` names. `z`
//! gzips a created archive; a gzip archive is recognised on read with or without `z`.
//!
//! `gzip`, `gunzip` and `zcat` use [`crate::deflate`], bounded by [`GZ_MAX`] both ways.
//!
//! The archive format and the argument parsing are pure functions, host-tested in
//! `cmd_files/tests.rs`; the `cmd_*` adapters do the VFS I/O.

extern crate alloc;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Invalid options or operands.
const USAGE: i32 = 2;
/// Largest archive `tar` builds or reads (it is held in memory).
pub const TAR_MAX: usize = 2 * 1024 * 1024;
/// Deepest directory `tar c` descends into.
const TAR_MAX_DEPTH: usize = 16;
/// Most members one archive may hold.
pub const TAR_MAX_MEMBERS: usize = 4096;
const BLOCK: usize = 512;
/// Largest input or output of `gzip`/`gunzip`/`zcat` (held in memory).
pub const GZ_MAX: usize = 2 * 1024 * 1024;

// ── tar: the ustar format ────────────────────────────────────────────────────

/// What one archive member is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    File(Vec<u8>),
    Dir,
    /// A symbolic link and its stored target.
    Link(String),
}

/// One archive member: a relative `/`-separated name and its content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub kind: Kind,
}

fn put_octal(field: &mut [u8], value: u64) {
    // `width - 1` octal digits, zero-padded, then NUL.
    let digits = field.len() - 1;
    let text = format!("{:0width$o}", value, width = digits);
    field[..digits].copy_from_slice(&text.as_bytes()[text.len() - digits..]);
    field[digits] = 0;
}

fn checksum(header: &[u8; BLOCK]) -> u64 {
    header
        .iter()
        .enumerate()
        .map(|(i, b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u64::from(*b)
            }
        })
        .sum()
}

/// Split `name` into ustar `(prefix, name)`: the name part at most 100 bytes, the prefix
/// at most 155, cut at a `/`.
fn split_name(name: &str) -> Option<(&str, &str)> {
    if name.len() <= 100 {
        return Some(("", name));
    }
    let bytes = name.as_bytes();
    (0..bytes.len())
        .rev()
        .filter(|&i| bytes[i] == b'/')
        .find(|&i| i <= 155 && bytes.len() - i - 1 <= 100 && i > 0 && i + 1 < bytes.len())
        .map(|i| (&name[..i], &name[i + 1..]))
}

fn header(name: &str, kind: &Kind) -> Result<[u8; BLOCK], String> {
    let (prefix, short) =
        split_name(name).ok_or_else(|| format!("tar: {name}: name too long for ustar"))?;
    let mut h = [0u8; BLOCK];
    h[..short.len()].copy_from_slice(short.as_bytes());
    let (mode, size, flag) = match kind {
        Kind::File(data) => (0o644, data.len() as u64, b'0'),
        Kind::Dir => (0o755, 0, b'5'),
        Kind::Link(target) => {
            if target.len() > 100 {
                return Err(format!("tar: {name}: link target too long for ustar"));
            }
            h[157..157 + target.len()].copy_from_slice(target.as_bytes());
            (0o777, 0, b'2')
        }
    };
    put_octal(&mut h[100..108], mode);
    put_octal(&mut h[108..116], 0);
    put_octal(&mut h[116..124], 0);
    put_octal(&mut h[124..136], size);
    put_octal(&mut h[136..148], 0);
    h[156] = flag;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[265..271].copy_from_slice(b"cellos");
    h[297..303].copy_from_slice(b"cellos");
    h[345..345 + prefix.len()].copy_from_slice(prefix.as_bytes());
    let sum = checksum(&h);
    let text = format!("{:06o}", sum);
    h[148..154].copy_from_slice(text.as_bytes());
    h[154] = 0;
    h[155] = b' ';
    Ok(h)
}

/// Encode `members` as a ustar archive (two zero blocks at the end).
///
/// # Errors
/// A name or link target that ustar cannot hold, or an archive larger than [`TAR_MAX`].
pub fn tar_pack(members: &[Member]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for member in members {
        let mut name = member.name.clone();
        if member.kind == Kind::Dir && !name.ends_with('/') {
            name.push('/');
        }
        out.extend_from_slice(&header(&name, &member.kind)?);
        if let Kind::File(data) = &member.kind {
            out.extend_from_slice(data);
            out.resize(out.len().div_ceil(BLOCK) * BLOCK, 0);
        }
        if out.len() > TAR_MAX {
            return Err(format!("tar: archive larger than {} bytes", TAR_MAX));
        }
    }
    out.resize(out.len() + 2 * BLOCK, 0);
    Ok(out)
}

fn field_str(field: &[u8]) -> Result<&str, String> {
    let end = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    core::str::from_utf8(&field[..end]).map_err(|_| String::from("tar: member name is not UTF-8"))
}

fn parse_octal(field: &[u8]) -> Option<u64> {
    let text = field_str(field)
        .ok()?
        .trim_matches(|c| c == ' ' || c == '\0');
    if text.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(text, 8).ok()
}

/// The `path=` record of a pax extended header, if any.
fn pax_path(data: &[u8]) -> Option<String> {
    let mut rest = data;
    while !rest.is_empty() {
        let space = rest.iter().position(|b| *b == b' ')?;
        let len: usize = core::str::from_utf8(&rest[..space]).ok()?.parse().ok()?;
        if len <= space || len > rest.len() {
            return None;
        }
        let record = &rest[space + 1..len];
        let record = record.strip_suffix(b"\n").unwrap_or(record);
        if let Some(value) = record.strip_prefix(b"path=") {
            return core::str::from_utf8(value).ok().map(String::from);
        }
        rest = &rest[len..];
    }
    None
}

/// Decode a ustar archive (also the GNU and pax long-name forms other tars write).
///
/// # Errors
/// A bad checksum, a truncated member, a member type other than file, directory or
/// symbolic link, or more than [`TAR_MAX_MEMBERS`] members.
pub fn tar_unpack(bytes: &[u8]) -> Result<Vec<Member>, String> {
    let mut members = Vec::new();
    let mut at = 0;
    let mut long_name: Option<String> = None;
    while at + BLOCK <= bytes.len() {
        let block: &[u8; BLOCK] = bytes[at..at + BLOCK].try_into().expect("one block");
        if block.iter().all(|b| *b == 0) {
            return Ok(members);
        }
        let stored = parse_octal(&block[148..156]).ok_or("tar: bad header checksum")?;
        if stored != checksum(block) {
            return Err(String::from("tar: bad header checksum"));
        }
        let size = parse_octal(&block[124..136]).ok_or("tar: bad member size")? as usize;
        let data_at = at + BLOCK;
        let end = data_at
            .checked_add(size)
            .filter(|end| *end <= bytes.len())
            .ok_or("tar: archive is truncated")?;
        let data = &bytes[data_at..end];
        at = data_at + size.div_ceil(BLOCK) * BLOCK;
        let flag = block[156];
        match flag {
            b'x' => {
                long_name = pax_path(data);
                continue;
            }
            b'g' => continue,
            b'L' => {
                long_name = Some(field_str(data)?.to_string());
                continue;
            }
            _ => {}
        }
        let name = match long_name.take() {
            Some(name) => name,
            None => {
                let short = field_str(&block[..100])?;
                let prefix = if &block[257..262] == b"ustar" {
                    field_str(&block[345..500])?
                } else {
                    ""
                };
                if prefix.is_empty() {
                    String::from(short)
                } else {
                    format!("{prefix}/{short}")
                }
            }
        };
        let kind = match flag {
            b'0' | 0 | b'7' if !name.ends_with('/') => Kind::File(data.to_vec()),
            b'0' | 0 | b'5' => Kind::Dir,
            b'2' => Kind::Link(field_str(&block[157..257])?.to_string()),
            other => {
                return Err(format!(
                    "tar: {name}: unsupported member type '{}'",
                    other as char
                ))
            }
        };
        members.push(Member {
            name: String::from(name.trim_end_matches('/')),
            kind,
        });
        if members.len() > TAR_MAX_MEMBERS {
            return Err(format!("tar: more than {TAR_MAX_MEMBERS} members"));
        }
    }
    Err(String::from("tar: archive is truncated"))
}

/// The relative path a member extracts to: leading `/` and `./` removed; `None` for a
/// name that is empty or climbs out with `..`.
pub fn safe_member_path(name: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in name.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            other => parts.push(other),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// One `tv` listing line.
pub fn list_line(member: &Member, verbose: bool) -> String {
    let display = match &member.kind {
        Kind::Dir => format!("{}/", member.name),
        _ => member.name.clone(),
    };
    if !verbose {
        return display;
    }
    match &member.kind {
        Kind::File(data) => format!("-rw-r--r-- {:>9} {display}", data.len()),
        Kind::Dir => format!("drwxr-xr-x {:>9} {display}", 0),
        Kind::Link(target) => format!("lrwxrwxrwx {:>9} {display} -> {target}", 0),
    }
}

// ── tar: arguments ───────────────────────────────────────────────────────────

/// What `tar` was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TarMode {
    Create,
    Extract,
    List,
}

/// A parsed `tar` command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TarPlan {
    pub mode: TarMode,
    pub verbose: bool,
    /// `z`: gzip the archive on create (reads detect gzip by itself).
    pub gzip: bool,
    /// The archive path; `-` is stdin/stdout.
    pub file: String,
    /// `-C DIR`: where members are read from or extracted to.
    pub dir: Option<String>,
    pub operands: Vec<String>,
}

const TAR_USAGE: &str = "Usage: tar -c|-x|-t [-v] [-z] -f ARCHIVE [-C DIR] [PATH...]";

/// Parse `tar` arguments: a bundled first word with or without `-` (`cvf`, `-xf`), or
/// separate flags; `f` and `C` take the next word.
///
/// # Errors
/// The usage text, or why compression is refused.
pub fn parse_tar(args: &[String]) -> Result<TarPlan, String> {
    let mut mode = None;
    let mut verbose = false;
    let mut gzip = false;
    let mut file = None;
    let mut dir = None;
    let mut operands = Vec::new();
    let mut words = args.iter().peekable();
    let mut first = true;
    while let Some(word) = words.next() {
        let flags = match word.strip_prefix('-') {
            Some(rest) if !rest.is_empty() && !rest.starts_with('-') => Some(rest),
            _ if first && !word.is_empty() && !word.contains('/') => Some(word.as_str()),
            _ => None,
        };
        first = false;
        let Some(flags) = flags else {
            operands.push(word.clone());
            continue;
        };
        for flag in flags.chars() {
            let set = |mode: &mut Option<TarMode>, m| match mode.replace(m) {
                Some(old) if old != m => Err(String::from(TAR_USAGE)),
                _ => Ok(()),
            };
            match flag {
                'c' => set(&mut mode, TarMode::Create)?,
                'x' => set(&mut mode, TarMode::Extract)?,
                't' => set(&mut mode, TarMode::List)?,
                'v' => verbose = true,
                'f' => file = Some(words.next().ok_or(TAR_USAGE)?.clone()),
                'C' => dir = Some(words.next().ok_or(TAR_USAGE)?.clone()),
                'z' => gzip = true,
                'j' | 'J' => {
                    return Err(String::from("tar: only gzip (z) compression is supported"))
                }
                _ => return Err(String::from(TAR_USAGE)),
            }
        }
    }
    let mode = mode.ok_or(TAR_USAGE)?;
    let file = file.ok_or(TAR_USAGE)?;
    if mode == TarMode::Create && operands.is_empty() {
        return Err(String::from("tar: refusing to create an empty archive"));
    }
    Ok(TarPlan {
        mode,
        verbose,
        gzip,
        file,
        dir,
        operands,
    })
}

// ── gzip ─────────────────────────────────────────────────────────────────────

/// A parsed `gzip` / `gunzip` / `zcat` command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GzPlan {
    pub decompress: bool,
    /// `-c`: write to stdout, keep the input.
    pub stdout: bool,
    /// `-k`: keep the input file.
    pub keep: bool,
    /// `-f`: overwrite an existing output file.
    pub force: bool,
    /// No operand (or `-`) means stdin to stdout.
    pub files: Vec<String>,
}

const GZ_USAGE: &str = "Usage: gzip [-d] [-c] [-k] [-f] [FILE...]";

/// Parse the arguments of `prog` (`gzip`, `gunzip` or `zcat`).
///
/// # Errors
/// The usage text for an unknown option.
pub fn parse_gzip(prog: &str, args: &[String]) -> Result<GzPlan, String> {
    let mut plan = GzPlan {
        decompress: prog != "gzip",
        stdout: prog == "zcat",
        keep: false,
        force: false,
        files: Vec::new(),
    };
    let mut options = true;
    for arg in args {
        match arg.strip_prefix('-') {
            Some("-") if options => options = false,
            Some(flags) if options && !flags.is_empty() => {
                for flag in flags.chars() {
                    match flag {
                        'd' => plan.decompress = true,
                        'c' => plan.stdout = true,
                        'k' => plan.keep = true,
                        'f' => plan.force = true,
                        // Levels and verbosity are accepted; there is one level.
                        '1'..='9' | 'n' | 'N' | 'q' => {}
                        _ => return Err(String::from(GZ_USAGE)),
                    }
                }
            }
            _ => plan.files.push(arg.clone()),
        }
    }
    if plan.files.iter().all(|f| f == "-") {
        plan.stdout = true;
    }
    Ok(plan)
}

/// The output name for `file`: `file.gz`, or the name without `.gz` / `.tgz` (→ `.tar`).
///
/// # Errors
/// Decompressing a name without a known suffix.
pub fn gz_output_name(file: &str, decompress: bool) -> Result<String, String> {
    if !decompress {
        return Ok(format!("{file}.gz"));
    }
    if let Some(stem) = file
        .strip_suffix(".gz")
        .filter(|s| !s.is_empty() && !s.ends_with('/'))
    {
        return Ok(String::from(stem));
    }
    if let Some(stem) = file
        .strip_suffix(".tgz")
        .filter(|s| !s.is_empty() && !s.ends_with('/'))
    {
        return Ok(format!("{stem}.tar"));
    }
    Err(format!("gzip: {file}: unknown suffix -- ignored"))
}

// ── chmod ────────────────────────────────────────────────────────────────────

/// Whether `mode` is a valid `chmod` mode: octal (`755`, `0644`) or symbolic clauses
/// (`u+x`, `go-w`, `a=rX,u+s`).
pub fn valid_mode(mode: &str) -> bool {
    if !mode.is_empty() && mode.len() <= 4 && mode.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return true;
    }
    !mode.is_empty()
        && mode.split(',').all(|clause| {
            let ops = clause.trim_start_matches(['u', 'g', 'o', 'a']);
            let mut chars = ops.chars().peekable();
            if chars.peek().is_none() {
                return false;
            }
            while let Some(op) = chars.next() {
                if !matches!(op, '+' | '-' | '=') {
                    return false;
                }
                while chars
                    .peek()
                    .is_some_and(|c| matches!(c, 'r' | 'w' | 'x' | 'X' | 's' | 't'))
                {
                    chars.next();
                }
            }
            true
        })
}

/// The permission bits `chmod MODE` gives an entry whose bits are `current`.
/// Octal modes are absolute; symbolic clauses (`[ugoa]*([-+=][rwxXst]*)+`, no
/// `ugo` meaning `a`, no umask) apply in order. `X` adds execute for a directory
/// or an entry already executable by someone. `None` for an invalid mode.
pub fn apply_mode(mode: &str, current: u16, is_dir: bool) -> Option<u16> {
    if !valid_mode(mode) {
        return None;
    }
    if mode.bytes().all(|b| b.is_ascii_digit()) {
        return u16::from_str_radix(mode, 8).ok().map(|bits| bits & 0o777);
    }
    let mut bits = current & 0o777;
    for clause in mode.split(',') {
        let ops = clause.trim_start_matches(['u', 'g', 'o', 'a']);
        let mut who = 0u16;
        for c in clause[..clause.len() - ops.len()].chars() {
            who |= match c {
                'u' => 0o700,
                'g' => 0o070,
                'o' => 0o007,
                _ => 0o777,
            };
        }
        if who == 0 {
            who = 0o777;
        }
        let mut chars = ops.chars().peekable();
        while let Some(op) = chars.next() {
            let mut perm = 0u16;
            while let Some(&c) = chars.peek() {
                if !matches!(c, 'r' | 'w' | 'x' | 'X' | 's' | 't') {
                    break;
                }
                perm |= match c {
                    'r' => 0o444,
                    'w' => 0o222,
                    'x' => 0o111,
                    'X' if is_dir || bits & 0o111 != 0 => 0o111,
                    _ => 0,
                };
                chars.next();
            }
            let perm = perm & who;
            match op {
                '+' => bits |= perm,
                '-' => bits &= !perm,
                _ => bits = (bits & !who) | perm,
            }
        }
    }
    Some(bits)
}

/// `-rwxr-xr-x` for an entry of the given kind and permission bits.
pub fn mode_string(is_dir: bool, perm: u16) -> String {
    let mut out = String::with_capacity(10);
    out.push(if is_dir { 'd' } else { '-' });
    for shift in [6, 3, 0] {
        let bits = (perm >> shift) & 7;
        out.push(if bits & 4 != 0 { 'r' } else { '-' });
        out.push(if bits & 2 != 0 { 'w' } else { '-' });
        out.push(if bits & 1 != 0 { 'x' } else { '-' });
    }
    out
}

/// The bits shown for an entry with no stored mode.
pub const fn default_perm(is_dir: bool) -> u16 {
    if is_dir {
        0o755
    } else {
        0o644
    }
}

// ── ln ───────────────────────────────────────────────────────────────────────

/// A parsed `ln` command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LnPlan {
    pub force: bool,
    pub targets: Vec<String>,
    /// The last operand: the link name, or a directory for several targets.
    pub link: Option<String>,
}

/// Parse `ln -s [-f] [-n] TARGET [LINK]` / `ln -s TARGET... DIR`.
///
/// # Errors
/// The usage text, or the refusal of hard links (no `-s`).
pub fn parse_ln(args: &[String]) -> Result<LnPlan, String> {
    let mut symbolic = false;
    let mut force = false;
    let mut operands = Vec::new();
    let mut options_done = false;
    for arg in args {
        if !options_done && arg == "--" {
            options_done = true;
        } else if !options_done && arg.len() > 1 && arg.starts_with('-') {
            for flag in arg[1..].chars() {
                match flag {
                    's' => symbolic = true,
                    'f' => force = true,
                    'n' | 'v' => {}
                    _ => return Err(String::from("Usage: ln -s [-f] TARGET [LINK]")),
                }
            }
        } else {
            operands.push(arg.clone());
        }
    }
    if !symbolic {
        return Err(String::from(
            "ln: hard links are not supported; use ln -s TARGET LINK",
        ));
    }
    if operands.is_empty() {
        return Err(String::from("Usage: ln -s [-f] TARGET [LINK]"));
    }
    let link = (operands.len() > 1).then(|| operands.pop().expect("two operands"));
    Ok(LnPlan {
        force,
        targets: operands,
        link,
    })
}

/// The last component of a link target, the name `ln -s TARGET DIR` gives the link.
pub fn link_name_in(target: &str) -> &str {
    let trimmed = target.trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed)
}

// ── adapters (the shell's I/O) ───────────────────────────────────────────────

mod io {
    use super::*;
    use crate::cmd_fs::{resolve_shell_path, stat_file_vfs};
    use ostd::ViError;

    fn fail(message: &str, status: i32) -> i32 {
        crate::executor::shell_stderrln(message);
        status
    }

    fn join(dir: &str, name: &str) -> String {
        if dir.ends_with('/') {
            format!("{dir}{name}")
        } else {
            format!("{dir}/{name}")
        }
    }

    fn why(error: ViError) -> &'static str {
        match error {
            ViError::NotSupported => "not supported on this mount",
            ViError::PermissionDenied => "Permission denied",
            ViError::OutOfMemory => "quota exceeded",
            _ => "Input/output error",
        }
    }

    pub fn cmd_ln(args: &[String]) -> i32 {
        let plan = match parse_ln(args) {
            Ok(plan) => plan,
            Err(usage) => return fail(&usage, if usage.starts_with("ln:") { 1 } else { USAGE }),
        };
        let link_dir = plan
            .link
            .as_deref()
            .map(resolve_shell_path)
            .filter(|path| stat_file_vfs(path).is_some_and(|(_, dir)| dir));
        if plan.targets.len() > 1 && link_dir.is_none() {
            let last = plan.link.as_deref().unwrap_or("");
            return fail(&format!("ln: target '{last}' is not a directory"), 1);
        }
        let cwd = resolve_shell_path(".");
        let mut vfs = ostd::clients::VfsClient::new();
        let mut status = 0;
        for target in &plan.targets {
            let link = match (&link_dir, &plan.link) {
                (Some(dir), _) => join(dir, link_name_in(target)),
                (None, Some(link)) => resolve_shell_path(link),
                (None, None) => join(&cwd, link_name_in(target)),
            };
            if plan.force && stat_file_vfs(&link).is_some_and(|(_, dir)| !dir) {
                let _ = vfs.unlink(&link);
            }
            if let Err(error) = vfs.symlink(&link, target) {
                let reason = if error == ViError::IO && stat_file_vfs(&link).is_some() {
                    "File exists"
                } else {
                    why(error)
                };
                status = fail(
                    &format!("ln: failed to create symbolic link '{link}': {reason}"),
                    1,
                );
            }
        }
        status
    }

    pub fn cmd_readlink(args: &[String]) -> i32 {
        let paths: Vec<&String> = args.iter().filter(|a| a.as_str() != "-n").collect();
        if paths.is_empty() || paths.iter().any(|p| p.starts_with('-')) {
            return fail("Usage: readlink PATH...", USAGE);
        }
        let mut vfs = ostd::clients::VfsClient::new();
        let mut status = 0;
        for path in paths {
            match vfs.read_link(&resolve_shell_path(path)) {
                Ok(target) => crate::executor::shell_println(&target),
                // GNU readlink prints nothing for a path that is not a link.
                Err(_) => status = 1,
            }
        }
        status
    }

    /// Entries `chmod -R` descends through at most, so a huge tree cannot pin the shell.
    const CHMOD_TREE_MAX: usize = 4096;

    pub fn cmd_chmod(args: &[String]) -> i32 {
        let mut recursive = false;
        let mut verbose = false;
        let mut quiet = false;
        let mut words = Vec::new();
        let mut options_done = false;
        for arg in args {
            match arg.as_str() {
                "--" if !options_done => options_done = true,
                "-R" if !options_done => recursive = true,
                "-v" if !options_done => verbose = true,
                "-f" if !options_done => quiet = true,
                _ => words.push(arg),
            }
        }
        let Some((mode, files)) = words.split_first() else {
            return fail("Usage: chmod [-Rvf] MODE FILE...", USAGE);
        };
        if !valid_mode(mode) {
            return fail(&format!("chmod: invalid mode: '{mode}'"), 1);
        }
        if files.is_empty() {
            return fail("Usage: chmod [-Rvf] MODE FILE...", USAGE);
        }
        let mut vfs = ostd::clients::VfsClient::new();
        let mut status = 0;
        let mut budget = CHMOD_TREE_MAX;
        for file in files {
            let path = resolve_shell_path(file);
            let Some((_, kind, _)) = crate::cmd_fs::stat_ex_vfs(&path) else {
                status = fail(
                    &format!("chmod: cannot access '{file}': No such file or directory"),
                    1,
                );
                continue;
            };
            if kind == wire::ipc::vfs_stat_kind::SYMLINK {
                status = fail(
                    &format!("chmod: '{file}': links are not followed; nothing changed"),
                    1,
                );
                continue;
            }
            let is_dir = kind == wire::ipc::vfs_stat_kind::DIR;
            if !chmod_one(&mut vfs, mode, &path, file, is_dir, verbose, quiet) {
                status = 1;
            }
            if recursive
                && is_dir
                && !chmod_tree(&mut vfs, mode, &path, verbose, quiet, &mut budget)
            {
                status = 1;
            }
        }
        status
    }

    /// Apply `mode` to `path` (shown as `shown`); false after reporting a failure.
    fn chmod_one(
        vfs: &mut ostd::clients::VfsClient,
        mode: &str,
        path: &str,
        shown: &str,
        is_dir: bool,
        verbose: bool,
        quiet: bool,
    ) -> bool {
        // A backend that keeps no modes answers `None` here and refuses `SetMode`.
        let current = vfs
            .get_mode(path)
            .ok()
            .flatten()
            .unwrap_or(default_perm(is_dir));
        let Some(bits) = apply_mode(mode, current, is_dir) else {
            return false;
        };
        match vfs.set_mode(path, bits) {
            Ok(()) => {
                if verbose {
                    crate::executor::shell_println(&format!(
                        "mode of '{shown}' changed to {bits:04o} ({})",
                        &mode_string(is_dir, bits)[1..]
                    ));
                }
                true
            }
            Err(error) => {
                if !quiet {
                    fail(
                        &format!("chmod: changing permissions of '{shown}': {}", why(error)),
                        1,
                    );
                }
                false
            }
        }
    }

    /// `chmod -R` below the directory `dir`; links are skipped, as GNU does.
    fn chmod_tree(
        vfs: &mut ostd::clients::VfsClient,
        mode: &str,
        dir: &str,
        verbose: bool,
        quiet: bool,
        budget: &mut usize,
    ) -> bool {
        let Some(children) = crate::cmd_fs::vfs_list_dir_details(dir) else {
            if !quiet {
                fail(&format!("chmod: cannot read directory '{dir}'"), 1);
            }
            return false;
        };
        let mut ok = true;
        for (name, is_dir) in children {
            if *budget == 0 {
                if !quiet {
                    fail(&format!("chmod: stopped after {CHMOD_TREE_MAX} entries"), 1);
                }
                return false;
            }
            *budget -= 1;
            let child = join(dir, &name);
            if !is_dir
                && crate::cmd_fs::stat_ex_vfs(&child)
                    .is_some_and(|(_, kind, _)| kind == wire::ipc::vfs_stat_kind::SYMLINK)
            {
                continue;
            }
            ok &= chmod_one(vfs, mode, &child, &child, is_dir, verbose, quiet);
            if is_dir {
                ok &= chmod_tree(vfs, mode, &child, verbose, quiet, budget);
            }
        }
        ok
    }

    /// Collect `path` (resolved) as members named under `name`.
    fn collect(
        vfs: &mut ostd::clients::VfsClient,
        path: &str,
        name: &str,
        depth: usize,
        out: &mut Vec<Member>,
        size: &mut usize,
    ) -> Result<(), String> {
        if out.len() >= TAR_MAX_MEMBERS {
            return Err(format!("tar: more than {TAR_MAX_MEMBERS} members"));
        }
        let (len, is_dir) = stat_file_vfs(path)
            .ok_or_else(|| format!("tar: {name}: Cannot stat: No such file or directory"))?;
        if is_dir {
            if depth > TAR_MAX_DEPTH {
                return Err(format!("tar: {name}: deeper than {TAR_MAX_DEPTH} levels"));
            }
            out.push(Member {
                name: String::from(name),
                kind: Kind::Dir,
            });
            let mut entries = crate::cmd_fs::vfs_list_dir_details(path)
                .ok_or_else(|| format!("tar: {name}: Cannot read directory"))?;
            entries.sort();
            for (child, _) in entries {
                collect(
                    vfs,
                    &join(path, &child),
                    &join(name, &child),
                    depth + 1,
                    out,
                    size,
                )?;
            }
            return Ok(());
        }
        let kind = if let Ok(target) = vfs.read_link(path) {
            Kind::Link(target)
        } else {
            *size += len + BLOCK;
            if *size > TAR_MAX {
                return Err(format!("tar: archive larger than {TAR_MAX} bytes"));
            }
            let data = if len == 0 {
                Vec::new()
            } else {
                crate::cmd_fs::read_file_vfs_owned(path, TAR_MAX)
                    .map_err(|_| format!("tar: {name}: Read error"))?
            };
            Kind::File(data)
        };
        out.push(Member {
            name: String::from(name),
            kind,
        });
        Ok(())
    }

    /// The archive bytes, gunzipped when they are gzip data.
    fn read_archive(file: &str) -> Result<Vec<u8>, String> {
        let raw = read_archive_raw(file)?;
        if crate::deflate::is_gzip(&raw) {
            return crate::deflate::gunzip(&raw, TAR_MAX)
                .map_err(|why| format!("tar: {file}: {why}"));
        }
        Ok(raw)
    }

    fn read_archive_raw(file: &str) -> Result<Vec<u8>, String> {
        if file == "-" {
            return Ok(crate::executor::shell_stdin());
        }
        let path = resolve_shell_path(file);
        match stat_file_vfs(&path) {
            None => Err(format!(
                "tar: {file}: Cannot open: No such file or directory"
            )),
            Some((_, true)) => Err(format!("tar: {file}: Is a directory")),
            Some((len, _)) if len > TAR_MAX => {
                Err(format!("tar: {file}: larger than {TAR_MAX} bytes"))
            }
            Some((0, _)) => Ok(Vec::new()),
            Some(_) => crate::cmd_fs::read_file_vfs_owned(&path, TAR_MAX)
                .map_err(|_| format!("tar: {file}: Read error")),
        }
    }

    fn ensure_dir(path: &str) -> bool {
        match stat_file_vfs(path) {
            Some((_, dir)) => dir,
            None => crate::cmd_fs::make_dir(path),
        }
    }

    fn extract(members: &[Member], base: &str, verbose: bool) -> i32 {
        let mut vfs = ostd::clients::VfsClient::new();
        let mut status = 0;
        for member in members {
            let Some(rel) = safe_member_path(&member.name) else {
                status = fail(&format!("tar: {}: unsafe name; skipped", member.name), 1);
                continue;
            };
            let dest = join(base, &rel);
            // Parent directories an archive did not list first.
            let mut parent = String::from(base.trim_end_matches('/'));
            let parts: Vec<&str> = rel.split('/').collect();
            let mut parents_ok = true;
            for part in &parts[..parts.len() - 1] {
                parent = join(&parent, part);
                if !ensure_dir(&parent) {
                    parents_ok = false;
                    break;
                }
            }
            let ok = parents_ok
                && match &member.kind {
                    Kind::Dir => ensure_dir(&dest),
                    Kind::File(data) => crate::cmd_fs::vfs_write_chunked(&dest, data, false),
                    Kind::Link(target) => {
                        if stat_file_vfs(&dest).is_some_and(|(_, dir)| !dir) {
                            let _ = vfs.unlink(&dest);
                        }
                        vfs.symlink(&dest, target).is_ok()
                    }
                };
            if !ok {
                status = fail(&format!("tar: {rel}: Cannot create"), 1);
            } else if verbose {
                crate::executor::shell_println(&rel);
            }
        }
        status
    }

    pub fn cmd_tar(args: &[String]) -> i32 {
        let plan = match parse_tar(args) {
            Ok(plan) => plan,
            Err(why) => return fail(&why, USAGE),
        };
        let base = resolve_shell_path(plan.dir.as_deref().unwrap_or("."));
        match plan.mode {
            TarMode::Create => {
                let mut vfs = ostd::clients::VfsClient::new();
                let mut members = Vec::new();
                let mut size = 0;
                for operand in &plan.operands {
                    let Some(name) = safe_member_path(operand) else {
                        return fail(&format!("tar: {operand}: unsafe name"), USAGE);
                    };
                    let path = if operand.starts_with('/') {
                        String::from(operand.as_str())
                    } else {
                        join(&base, operand)
                    };
                    if let Err(why) = collect(&mut vfs, &path, &name, 0, &mut members, &mut size) {
                        return fail(&why, 1);
                    }
                }
                let archive = match tar_pack(&members) {
                    Ok(archive) if plan.gzip => crate::deflate::gzip(&archive, None),
                    Ok(archive) => archive,
                    Err(why) => return fail(&why, 1),
                };
                if plan.verbose {
                    for member in &members {
                        crate::executor::shell_stderrln(&list_line(member, false));
                    }
                }
                if plan.file == "-" {
                    crate::shell_state::write_out_bytes(&archive);
                    0
                } else if crate::cmd_fs::vfs_write_chunked(
                    &resolve_shell_path(&plan.file),
                    &archive,
                    false,
                ) {
                    0
                } else {
                    fail(&format!("tar: {}: Cannot write", plan.file), 1)
                }
            }
            TarMode::List | TarMode::Extract => {
                let members = match read_archive(&plan.file).and_then(|b| tar_unpack(&b)) {
                    Ok(members) => members,
                    Err(why) => return fail(&why, 1),
                };
                if plan.mode == TarMode::Extract {
                    return extract(&members, &base, plan.verbose);
                }
                for member in &members {
                    crate::executor::shell_println(&list_line(member, plan.verbose));
                }
                0
            }
        }
    }

    /// Read one gzip input (`-` = stdin), bounded by [`GZ_MAX`].
    fn read_input(file: &str) -> Result<Vec<u8>, String> {
        if file == "-" {
            let data = crate::executor::shell_stdin();
            if data.len() > GZ_MAX {
                return Err(format!("gzip: stdin: larger than {GZ_MAX} bytes"));
            }
            return Ok(data);
        }
        let path = resolve_shell_path(file);
        match stat_file_vfs(&path) {
            None => Err(format!("gzip: {file}: No such file or directory")),
            Some((_, true)) => Err(format!("gzip: {file} is a directory -- ignored")),
            Some((len, _)) if len > GZ_MAX => {
                Err(format!("gzip: {file}: larger than {GZ_MAX} bytes"))
            }
            Some((0, _)) => Ok(Vec::new()),
            Some(_) => crate::cmd_fs::read_file_vfs_owned(&path, GZ_MAX)
                .map_err(|_| format!("gzip: {file}: Read error")),
        }
    }

    fn base_name(file: &str) -> &str {
        file.rsplit('/').next().unwrap_or(file)
    }

    /// `gzip`, `gunzip` and `zcat` (`prog` selects the defaults).
    pub fn cmd_gzip_as(prog: &str, args: &[String]) -> i32 {
        let plan = match parse_gzip(prog, args) {
            Ok(plan) => plan,
            Err(usage) => return fail(&usage, USAGE),
        };
        let files = if plan.files.is_empty() {
            alloc::vec![String::from("-")]
        } else {
            plan.files.clone()
        };
        let mut vfs = ostd::clients::VfsClient::new();
        let mut status = 0;
        for file in &files {
            let to_stdout = plan.stdout || file == "-";
            let target = if to_stdout {
                None
            } else {
                match gz_output_name(file, plan.decompress) {
                    Ok(name) => Some(resolve_shell_path(&name)),
                    Err(why) => {
                        status = fail(&why, 1);
                        continue;
                    }
                }
            };
            if let Some(out) = &target {
                if !plan.force && stat_file_vfs(out).is_some() {
                    status = fail(
                        &format!("gzip: {out} already exists; use -f to overwrite"),
                        1,
                    );
                    continue;
                }
            }
            let input = match read_input(file) {
                Ok(input) => input,
                Err(why) => {
                    status = fail(&why, 1);
                    continue;
                }
            };
            let output = if plan.decompress {
                match crate::deflate::gunzip(&input, GZ_MAX) {
                    Ok(data) => data,
                    Err(why) => {
                        status = fail(&format!("gzip: {file}: {why}"), 1);
                        continue;
                    }
                }
            } else {
                let name = (file != "-").then(|| base_name(file));
                crate::deflate::gzip(&input, name)
            };
            match target {
                None => crate::shell_state::write_out_bytes(&output),
                Some(out) => {
                    if !crate::cmd_fs::vfs_write_chunked(&out, &output, false) {
                        status = fail(&format!("gzip: {out}: Cannot write"), 1);
                        continue;
                    }
                    if !plan.keep {
                        let _ = vfs.unlink(&resolve_shell_path(file));
                    }
                }
            }
        }
        status
    }

    pub fn cmd_gzip(args: &[String]) -> i32 {
        cmd_gzip_as("gzip", args)
    }

    pub fn cmd_gunzip(args: &[String]) -> i32 {
        cmd_gzip_as("gunzip", args)
    }

    pub fn cmd_zcat(args: &[String]) -> i32 {
        cmd_gzip_as("zcat", args)
    }
}

pub use io::{cmd_chmod, cmd_gunzip, cmd_gzip, cmd_ln, cmd_readlink, cmd_tar, cmd_zcat};

#[cfg(test)]
mod tests;
