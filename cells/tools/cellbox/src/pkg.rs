//! `pkg`: install user programs into the sandbox `/data/bin/` (design:
//! `.agents/260712-1000-cell-package-distribution/pkg-v0-sandbox.md`).
//!
//! The cell store `/bin` stays read-only: a package never replaces or shadows a system
//! program. `/data/bin/` is a kernel sandbox prefix (`catalog::SANDBOX_PREFIXES`), so a
//! Cell started from there gets an empty ceiling: no network, no device, no VFS
//! mutation, no telemetry. The kernel spawn gate (signature posture, manifest ∩ edge)
//! stays the only enforcement point; the checks here only refuse early what could never
//! run there and say why.
//!
//! Command lookup (`external_path`) tries `/bin/NAME` first, then the directories of the
//! shell variable `PATH` (default `/data/bin`), and builtins are dispatched before
//! either. `PATH` only orders lookup: the kernel launch profile alone decides what a
//! path may run and with which rights.
//!
//! Exit status: 0 success, 1 failure, 2 usage.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use abi::manifest::{
    CellManifest, MANIFEST_FLAG_BLOCK_IO, MANIFEST_FLAG_GPIO, MANIFEST_FLAG_HYPERVISOR,
    MANIFEST_FLAG_NETWORK, MANIFEST_FLAG_SPAWN, MANIFEST_FLAG_UART,
};

/// Where packages live.
pub const PKG_DIR: &str = "/data/bin";
/// Largest package accepted: the whole image is held in the shell heap while copied.
pub const PKG_MAX: usize = 2 * 1024 * 1024;
const PREV_SUFFIX: &str = ".prev";
const NAME_MAX: usize = 32;

pub const USAGE: &str =
    "usage: pkg install FILE [NAME] | pkg remove NAME | pkg list | pkg info NAME|FILE";
const USAGE_STATUS: i32 = 2;
const FAILED: i32 = 1;

/// ELF `e_machine` of the running kernel's architecture.
#[cfg(target_arch = "riscv64")]
const EM_HOST: u16 = 243;
#[cfg(target_arch = "aarch64")]
const EM_HOST: u16 = 183;
#[cfg(target_arch = "x86_64")]
const EM_HOST: u16 = 62;

/// A package name: lower-case ASCII letters, digits, `.`, `_`, `-`; starts with a letter
/// or digit, at most 32 bytes, never a `.prev` backup name.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= NAME_MAX
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
        && !name.ends_with(PREV_SUFFIX)
}

/// The package name for `pkg install FILE` without NAME: the file's last component.
pub fn default_name(source: &str) -> &str {
    source
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(source)
}

pub fn package_path(name: &str) -> String {
    format!("{PKG_DIR}/{name}")
}

/// What a candidate image declares, read from its section headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Inspected {
    /// `MANIFEST_FLAG_*` the image requests.
    pub flags: u16,
    pub signed: bool,
}

/// Why an image is refused before it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reject {
    NotElf,
    WrongMachine(u16),
    Malformed,
    NoManifest,
    BadManifest,
    /// The manifest asks for a capability; the kernel refuses such an image outside `/bin`.
    Privileged,
    TooLarge,
}

impl Reject {
    pub const fn reason(self) -> &'static str {
        match self {
            Self::NotElf => "not a 64-bit little-endian ELF",
            Self::WrongMachine(_) => "built for another architecture",
            Self::Malformed => "malformed ELF section table",
            Self::NoManifest => "no __ViCell_manifest section (not a Cell)",
            Self::BadManifest => "invalid __ViCell_manifest",
            Self::Privileged => {
                "manifest requests capabilities; the kernel only runs that from /bin (not installable)"
            }
            Self::TooLarge => "larger than the 2 MiB package limit",
        }
    }
}

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(at..at.checked_add(2)?)?.try_into().ok()?,
    ))
}
fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}
fn u64_at(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        b.get(at..at.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// One section header: `(name offset, file offset, size)`.
type Section = (u32, usize, usize);

/// Every section header, and the index of the section-name table.
fn sections(elf: &[u8]) -> Option<(Vec<Section>, usize)> {
    let shoff = usize::try_from(u64_at(elf, 0x28)?).ok()?;
    let shentsize = usize::from(u16_at(elf, 0x3A)?);
    let shnum = usize::from(u16_at(elf, 0x3C)?);
    let shstrndx = usize::from(u16_at(elf, 0x3E)?);
    if shentsize < 0x40 || shnum == 0 || shstrndx >= shnum {
        return None;
    }
    let mut out = Vec::with_capacity(shnum);
    for i in 0..shnum {
        let at = shoff.checked_add(i.checked_mul(shentsize)?)?;
        let name = u32_at(elf, at)?;
        let offset = usize::try_from(u64_at(elf, at.checked_add(0x18)?)?).ok()?;
        let size = usize::try_from(u64_at(elf, at.checked_add(0x20)?)?).ok()?;
        out.push((name, offset, size));
    }
    Some((out, shstrndx))
}

fn section<'a>(elf: &'a [u8], wanted: &[u8]) -> Result<Option<&'a [u8]>, Reject> {
    let (table, strndx) = sections(elf).ok_or(Reject::Malformed)?;
    let (_, str_off, str_size) = table[strndx];
    let strtab = elf
        .get(str_off..str_off.checked_add(str_size).ok_or(Reject::Malformed)?)
        .ok_or(Reject::Malformed)?;
    for &(name, offset, size) in &table {
        let Some(rest) = strtab.get(name as usize..) else {
            continue;
        };
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        if &rest[..end] == wanted {
            let end = offset.checked_add(size).ok_or(Reject::Malformed)?;
            return elf.get(offset..end).map(Some).ok_or(Reject::Malformed);
        }
    }
    Ok(None)
}

/// Structural check of a candidate image for this architecture.
pub fn inspect(elf: &[u8]) -> Result<Inspected, Reject> {
    if elf.len() > PKG_MAX {
        return Err(Reject::TooLarge);
    }
    if elf.len() < 0x40 || &elf[..4] != b"\x7fELF" || elf[4] != 2 || elf[5] != 1 {
        return Err(Reject::NotElf);
    }
    let machine = u16_at(elf, 0x12).ok_or(Reject::NotElf)?;
    if machine != EM_HOST {
        return Err(Reject::WrongMachine(machine));
    }
    let manifest = section(elf, b"__ViCell_manifest")?.ok_or(Reject::NoManifest)?;
    let manifest = CellManifest::from_bytes(manifest).ok_or(Reject::BadManifest)?;
    if manifest.declares_any_privilege() {
        return Err(Reject::Privileged);
    }
    let signed = section(elf, b"__ViCell_sig")?.is_some_and(|sig| !sig.is_empty());
    Ok(Inspected {
        flags: manifest.flags,
        signed,
    })
}

/// Search directories used when the shell has no `PATH` variable (after `/bin`).
pub const DEFAULT_SEARCH: &str = PKG_DIR;
/// Most `PATH` entries consulted; later ones are ignored.
pub const SEARCH_MAX: usize = 16;

/// The directories a `PATH` value names, in order, after the fixed `/bin`: absolute
/// entries only (`""`, `.` and relative entries never make the cwd a search
/// directory), trailing `/` removed, `/bin` and repeats dropped, at most [`SEARCH_MAX`].
pub fn search_dirs(path_var: &str) -> Vec<&str> {
    let mut dirs: Vec<&str> = Vec::new();
    for entry in path_var.split(':').take(SEARCH_MAX) {
        let dir = entry.trim_end_matches('/');
        if !entry.starts_with('/') || dir.is_empty() || dir == "/bin" || dirs.contains(&dir) {
            continue;
        }
        dirs.push(dir);
    }
    dirs
}

/// Program path of an external command word: an absolute path as given; a name the
/// system has (`/bin/NAME`) or one that is not a valid package name resolves to `/bin`;
/// otherwise the first `DIR/NAME` that exists for `DIR` in `path_var` ([`search_dirs`],
/// `None` = [`DEFAULT_SEARCH`]); otherwise `/bin/NAME`, so the launch reports the usual
/// unknown command. `/bin` always comes first: no `PATH` shadows a system program.
pub fn resolve_in(prog: &str, path_var: Option<&str>, exists: impl Fn(&str) -> bool) -> String {
    if prog.starts_with('/') {
        return String::from(prog);
    }
    let system = format!("/bin/{prog}");
    if !valid_name(prog) || exists(&system) {
        return system;
    }
    search_dirs(path_var.unwrap_or(DEFAULT_SEARCH))
        .into_iter()
        .map(|dir| format!("{dir}/{prog}"))
        .find(|candidate| exists(candidate))
        .unwrap_or(system)
}

/// The search order `env` shows: `/bin` and the effective directories.
pub fn effective_path(path_var: Option<&str>) -> String {
    let mut shown = String::from("/bin");
    for dir in search_dirs(path_var.unwrap_or(DEFAULT_SEARCH)) {
        shown.push(':');
        shown.push_str(dir);
    }
    shown
}

#[derive(Debug, PartialEq, Eq)]
enum Invocation<'a> {
    Install { source: &'a str, name: &'a str },
    Remove(&'a str),
    List,
    Info(&'a str),
}

fn parse<'a>(args: &'a [String]) -> Option<Invocation<'a>> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    Some(match words.as_slice() {
        ["install", source] => Invocation::Install {
            source,
            name: default_name(source),
        },
        ["install", source, name] => Invocation::Install { source, name },
        ["remove" | "rm", name] => Invocation::Remove(name),
        ["list" | "ls"] => Invocation::List,
        ["info", target] => Invocation::Info(target),
        _ => return None,
    })
}

/// Human names of the manifest's capability flags.
fn capability_names(flags: u16) -> String {
    let named = [
        (MANIFEST_FLAG_BLOCK_IO, "block-io"),
        (MANIFEST_FLAG_NETWORK, "network"),
        (MANIFEST_FLAG_SPAWN, "spawn"),
        (MANIFEST_FLAG_GPIO, "gpio"),
        (MANIFEST_FLAG_UART, "uart"),
        (MANIFEST_FLAG_HYPERVISOR, "hypervisor"),
    ];
    let list: Vec<&str> = named
        .iter()
        .filter(|(bit, _)| flags & bit != 0)
        .map(|(_, n)| *n)
        .collect();
    if list.is_empty() && flags != 0 {
        return format!("flags {flags:#06x}");
    }
    if list.is_empty() {
        String::from("none")
    } else {
        list.join(",")
    }
}

/// `pkg …` (in process: the shell holds the `/data` write right, a package never does).
pub fn cmd_pkg(args: &[String]) -> i32 {
    use crate::executor::{shell_println, shell_stderrln};
    let Some(invocation) = parse(args) else {
        shell_stderrln(USAGE);
        return USAGE_STATUS;
    };
    match invocation {
        Invocation::Install { source, name } => install(source, name),
        Invocation::Remove(name) => remove(name),
        Invocation::List => match crate::cmd_fs::vfs_list_dir_details(PKG_DIR) {
            Some(entries) => {
                for (name, is_dir) in entries {
                    if !is_dir && valid_name(&name) {
                        shell_println(&name);
                    }
                }
                0
            }
            // No directory yet: nothing installed.
            None => 0,
        },
        Invocation::Info(target) => {
            let path = if target.contains('/') {
                crate::cmd_fs::resolve_shell_path(target)
            } else {
                package_path(target)
            };
            let bytes = match crate::cmd_fs::read_file_vfs_owned(&path, PKG_MAX) {
                Ok(bytes) => bytes,
                Err(_) => {
                    shell_stderrln(&format!("pkg: {target}: cannot read"));
                    return FAILED;
                }
            };
            match inspect(&bytes) {
                Ok(found) => {
                    shell_println(&format!("path: {path}"));
                    shell_println(&format!("size: {}", bytes.len()));
                    shell_println(&format!(
                        "signed: {}",
                        if found.signed {
                            "yes"
                        } else {
                            "no (runs only on a dev kernel)"
                        }
                    ));
                    shell_println(&format!("requests: {}", capability_names(found.flags)));
                    shell_println("sandbox: no network, no device, no file writes");
                    0
                }
                Err(why) => {
                    shell_stderrln(&format!("pkg: {target}: {}", why.reason()));
                    FAILED
                }
            }
        }
    }
}

fn install(source: &str, name: &str) -> i32 {
    use crate::cmd_fs::{
        read_file_vfs_owned, resolve_shell_path, stat_file_vfs, vfs_write_chunked,
    };
    use crate::executor::{shell_println, shell_stderrln};
    if !valid_name(name) {
        shell_stderrln(&format!(
            "pkg: invalid name '{name}' (a-z 0-9 . _ -, at most {NAME_MAX} bytes, not *.prev)"
        ));
        return USAGE_STATUS;
    }
    // A builtin or a system program of that name always wins the lookup: the package
    // could never run under it.
    if crate::oneshot::class_of(name).is_some() || stat_file_vfs(&format!("/bin/{name}")).is_some()
    {
        shell_stderrln(&format!(
            "pkg: '{name}' is a system command; install under another NAME"
        ));
        return FAILED;
    }
    let source = resolve_shell_path(source);
    let bytes = match read_file_vfs_owned(&source, PKG_MAX) {
        Ok(bytes) => bytes,
        Err(_) => {
            shell_stderrln(&format!(
                "pkg: {source}: cannot read (missing, a directory or over 2 MiB)"
            ));
            return FAILED;
        }
    };
    let found = match inspect(&bytes) {
        Ok(found) => found,
        Err(why) => {
            shell_stderrln(&format!("pkg: {source}: {}", why.reason()));
            return FAILED;
        }
    };
    let _ = crate::cmd_fs::make_dir(PKG_DIR);
    let target = package_path(name);
    let previous = format!("{target}{PREV_SUFFIX}");
    if stat_file_vfs(&target).is_some() {
        match read_file_vfs_owned(&target, PKG_MAX) {
            Ok(old) if vfs_write_chunked(&previous, &old, false) => {}
            _ => {
                shell_stderrln(&format!(
                    "pkg: cannot keep {target} as {previous}; nothing changed"
                ));
                return FAILED;
            }
        }
    }
    let written = vfs_write_chunked(&target, &bytes, false)
        && stat_file_vfs(&target) == Some((bytes.len(), false));
    if !written {
        let _ = crate::cmd_fs::unlink(&target);
        shell_stderrln(&format!(
            "pkg: writing {target} failed; a previous version (if any) is at {previous}"
        ));
        return FAILED;
    }
    shell_println(&format!(
        "installed {name} -> {target} ({} bytes, {}, requests: {})",
        bytes.len(),
        if found.signed { "signed" } else { "unsigned" },
        capability_names(found.flags)
    ));
    0
}

fn remove(name: &str) -> i32 {
    use crate::executor::{shell_println, shell_stderrln};
    if !valid_name(name) {
        shell_stderrln(&format!("pkg: invalid name '{name}'"));
        return USAGE_STATUS;
    }
    let target = package_path(name);
    if crate::cmd_fs::stat_file_vfs(&target).is_none() {
        shell_stderrln(&format!("pkg: {name}: not installed"));
        return FAILED;
    }
    if !crate::cmd_fs::unlink(&target) {
        shell_stderrln(&format!("pkg: cannot remove {target}"));
        return FAILED;
    }
    let _ = crate::cmd_fs::unlink(&format!("{target}{PREV_SUFFIX}"));
    shell_println(&format!("removed {name}"));
    0
}

#[cfg(test)]
mod tests;
