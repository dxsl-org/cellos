//! `df` and `du` (B4): volume capacity from the VFS `StatFs` request and the
//! apparent size of a tree from `ListDir` + `Stat`.
//!
//! The formatting is pure and host-tested (`cmd_disk/tests.rs`); the `cmd_*`
//! adapters only talk to the VFS. `du` counts apparent bytes rounded up to
//! 1 KiB per file: the VFS does not report allocated blocks.

extern crate alloc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Invalid options or operands.
const USAGE: i32 = 2;
/// Directory levels `du` descends below an operand.
pub const DU_MAX_DEPTH: usize = 16;
/// Entries `du` visits per operand before it gives up with status 1.
pub const DU_MAX_ENTRIES: usize = 4096;

/// Where `df` looks when given no operand. `/` and `/tmp` share one RamFS, so
/// only `/tmp` is listed; each secondary disk under `/mnt/disk` is added.
pub const DF_MOUNTS: &[&str] = &["/tmp", "/data", "/srv", "/mnt/sd"];

// ── formatting ───────────────────────────────────────────────────────────────

/// `bytes` with a binary suffix, one decimal below 10 (`ls -h`/`df -h` style):
/// `512`, `1.5K`, `20M`, `3.0G`.
pub fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["K", "M", "G", "T", "P"];
    if bytes < 1024 {
        return format!("{bytes}");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        // Round up like coreutils: never report less than is used.
        let tenths = libm_ceil(value * 10.0);
        if tenths < 100.0 {
            return format!(
                "{}.{}{}",
                (tenths as u64) / 10,
                (tenths as u64) % 10,
                UNITS[unit]
            );
        }
        return format!("10{}", UNITS[unit]);
    }
    format!("{}{}", libm_ceil(value) as u64, UNITS[unit])
}

/// `f64::ceil` without `std`.
fn libm_ceil(value: f64) -> f64 {
    let truncated = value as u64 as f64;
    if truncated < value {
        truncated + 1.0
    } else {
        truncated
    }
}

/// KiB, rounded up.
pub fn kib(bytes: u64) -> u64 {
    bytes.div_ceil(1024)
}

/// One volume as `df` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Volume {
    pub mount: String,
    pub total: u64,
    pub free: u64,
}

impl Volume {
    /// From a `StatFs` answer.
    pub fn new(mount: &str, block_size: u32, total_blocks: u64, free_blocks: u64) -> Self {
        let unit = u64::from(block_size);
        Self {
            mount: String::from(mount),
            total: total_blocks.saturating_mul(unit),
            free: free_blocks.min(total_blocks).saturating_mul(unit),
        }
    }

    fn used(&self) -> u64 {
        self.total - self.free
    }

    /// Used share in whole percent, rounded up; `-` for an empty volume.
    fn percent(&self) -> String {
        if self.total == 0 {
            return String::from("-");
        }
        format!("{}%", (self.used() * 100).div_ceil(self.total))
    }
}

/// The `df` table: a header and one row per volume.
pub fn df_table(volumes: &[Volume], human_sizes: bool) -> String {
    let size = |bytes: u64| {
        if human_sizes {
            human(bytes)
        } else {
            format!("{}", kib(bytes))
        }
    };
    let mut out = format!(
        "{:<20} {:>10} {:>10} {:>10} {:>5}\n",
        "Mounted on",
        if human_sizes { "Size" } else { "1K-blocks" },
        "Used",
        "Available",
        "Use%"
    );
    for v in volumes {
        out.push_str(&format!(
            "{:<20} {:>10} {:>10} {:>10} {:>5}\n",
            v.mount,
            size(v.total),
            size(v.used()),
            size(v.free),
            v.percent()
        ));
    }
    out
}

/// One `du` line: size (KiB, or human) and the path.
pub fn du_line(bytes: u64, path: &str, human_sizes: bool) -> String {
    if human_sizes {
        format!("{}\t{}\n", human(bytes), path)
    } else {
        format!("{}\t{}\n", kib(bytes), path)
    }
}

/// `du` options.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct DuOptions {
    /// `-s`: only the total of each operand.
    pub summarize: bool,
    /// `-a`: files too, not only directories.
    pub all: bool,
    /// `-h`: human sizes.
    pub human: bool,
}

/// Parse `du [-a] [-s] [-h] [PATH...]`; no operand means `.`.
pub fn parse_du(args: &[String]) -> Result<(DuOptions, Vec<String>), String> {
    let mut options = DuOptions::default();
    let mut paths = Vec::new();
    for arg in args {
        match arg.strip_prefix('-') {
            Some(flags) if !flags.is_empty() => {
                for flag in flags.chars() {
                    match flag {
                        's' => options.summarize = true,
                        'a' => options.all = true,
                        'h' => options.human = true,
                        'k' => {}
                        _ => return Err(String::from("Usage: du [-a] [-s] [-h] [PATH...]")),
                    }
                }
            }
            _ => paths.push(arg.clone()),
        }
    }
    if options.summarize && options.all {
        return Err(String::from(
            "du: cannot both summarize and show all entries",
        ));
    }
    if paths.is_empty() {
        paths.push(String::from("."));
    }
    Ok((options, paths))
}

/// What `du` walks: listing and size of a resolved path.
pub trait Tree {
    /// `(size, is_dir)` of `path`, `None` when it does not exist.
    fn stat(&mut self, path: &str) -> Option<(u64, bool)>;
    /// `(name, is_dir)` of each entry of directory `path`; `None` on failure.
    fn list(&mut self, path: &str) -> Option<Vec<(String, bool)>>;
}

/// Why a `du` walk was cut short.
#[derive(Debug, PartialEq, Eq)]
pub enum DuError {
    Missing,
    TooDeep(String),
    TooMany,
    Unreadable(String),
}

/// Walk `root` (resolved) and return the lines `du` prints for it (children
/// before their directory, like coreutils), labelled with `label` in place of
/// the resolved prefix, and the total in bytes. Errors stop the operand.
pub fn du_walk(
    tree: &mut dyn Tree,
    root: &str,
    label: &str,
    options: &DuOptions,
) -> Result<(String, u64), DuError> {
    let (size, is_dir) = tree.stat(root).ok_or(DuError::Missing)?;
    let mut out = String::new();
    if !is_dir {
        let bytes = kib(size) * 1024;
        out.push_str(&du_line(bytes, label, options.human));
        return Ok((out, bytes));
    }
    let mut visited = 0usize;
    let total = du_dir(tree, root, label, 0, options, &mut out, &mut visited)?;
    Ok((out, total))
}

fn join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

fn du_dir(
    tree: &mut dyn Tree,
    path: &str,
    label: &str,
    depth: usize,
    options: &DuOptions,
    out: &mut String,
    visited: &mut usize,
) -> Result<u64, DuError> {
    if depth > DU_MAX_DEPTH {
        return Err(DuError::TooDeep(String::from(label)));
    }
    let entries = tree
        .list(path)
        .ok_or_else(|| DuError::Unreadable(String::from(label)))?;
    let mut total = 0u64;
    for (name, is_dir) in entries {
        *visited += 1;
        if *visited > DU_MAX_ENTRIES {
            return Err(DuError::TooMany);
        }
        let child = join(path, &name);
        let child_label = join(label, &name);
        if is_dir {
            total += du_dir(tree, &child, &child_label, depth + 1, options, out, visited)?;
        } else {
            let bytes = kib(tree.stat(&child).map_or(0, |(size, _)| size)) * 1024;
            if options.all && !options.summarize {
                out.push_str(&du_line(bytes, &child_label, options.human));
            }
            total += bytes;
        }
    }
    if !options.summarize || depth == 0 {
        out.push_str(&du_line(total, label, options.human));
    }
    Ok(total)
}

// ── adapters (the shell's I/O) ───────────────────────────────────────────────

fn out(bytes: &[u8]) {
    crate::shell_state::write_out_bytes(bytes);
}

fn fail(message: &str, status: i32) -> i32 {
    crate::executor::shell_stderrln(message);
    status
}

/// The VFS seen by `du`.
struct VfsTree;

impl Tree for VfsTree {
    fn stat(&mut self, path: &str) -> Option<(u64, bool)> {
        crate::cmd_fs::stat_file_vfs(path).map(|(size, dir)| (size as u64, dir))
    }
    fn list(&mut self, path: &str) -> Option<Vec<(String, bool)>> {
        crate::cmd_fs::vfs_list_dir_details(path)
    }
}

pub fn cmd_du(args: &[String]) -> i32 {
    let (options, paths) = match parse_du(args) {
        Ok(parsed) => parsed,
        Err(why) => return fail(&why, USAGE),
    };
    let mut status = 0;
    for path in &paths {
        let resolved = crate::cmd_fs::resolve_shell_path(path);
        let label = path.trim_end_matches('/');
        let label = if label.is_empty() { "/" } else { label };
        match du_walk(&mut VfsTree, &resolved, label, &options) {
            Ok((lines, _)) => out(lines.as_bytes()),
            Err(error) => {
                status = 1;
                let why = match error {
                    DuError::Missing => {
                        format!("du: cannot access '{path}': No such file or directory")
                    }
                    DuError::TooDeep(at) => {
                        format!("du: '{at}': deeper than {DU_MAX_DEPTH} levels; stopped")
                    }
                    DuError::TooMany => {
                        format!("du: '{path}': more than {DU_MAX_ENTRIES} entries; stopped")
                    }
                    DuError::Unreadable(at) => format!("du: cannot read directory '{at}'"),
                };
                fail(&why, 1);
            }
        }
    }
    status
}

pub fn cmd_df(args: &[String]) -> i32 {
    let mut human_sizes = false;
    let mut operands = Vec::new();
    for arg in args {
        match arg.as_str() {
            "-h" => human_sizes = true,
            "-k" => {}
            _ if arg.starts_with('-') && arg.len() > 1 => {
                return fail("Usage: df [-h] [PATH...]", USAGE)
            }
            _ => operands.push(arg.clone()),
        }
    }
    let mut vfs = ostd::clients::VfsClient::new();
    let mut volumes = Vec::new();
    let mut status = 0;
    if operands.is_empty() {
        let mut mounts: Vec<String> = DF_MOUNTS.iter().map(|m| String::from(*m)).collect();
        if let Some(disks) = crate::cmd_fs::vfs_list_dir_details("/mnt/disk") {
            mounts.extend(
                disks
                    .into_iter()
                    .filter(|(_, dir)| *dir)
                    .map(|(name, _)| format!("/mnt/disk/{name}")),
            );
        }
        // A mount that is absent on this machine (or not readable by this
        // shell) is simply not listed.
        for mount in mounts {
            if let Ok((size, total, free)) = vfs.statfs(&mount) {
                volumes.push(Volume::new(&mount, size, total, free));
            }
        }
    } else {
        for path in &operands {
            let resolved = crate::cmd_fs::resolve_shell_path(path);
            // A missing path would otherwise answer for the mount above it (`/`).
            if crate::cmd_fs::stat_file_vfs(&resolved).is_none() {
                status = fail(&format!("df: {path}: No such file or directory"), 1);
                continue;
            }
            match vfs.statfs(&resolved) {
                Ok((size, total, free)) => volumes.push(Volume::new(&resolved, size, total, free)),
                Err(ostd::ViError::NotSupported) => {
                    status = fail(&format!("df: {path}: no fixed capacity on this mount"), 1);
                }
                Err(_) => {
                    status = fail(&format!("df: {path}: No such file or directory"), 1);
                }
            }
        }
    }
    if !volumes.is_empty() {
        out(df_table(&volumes, human_sizes).as_bytes());
    }
    status
}

#[cfg(test)]
mod tests;
