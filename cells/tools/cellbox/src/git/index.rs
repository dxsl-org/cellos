//! The index (`.git/index`): DIRC version 2, or 3 when an entry carries extended flags.
//! Version 4 and required extensions (split index, sparse) are refused; optional
//! extensions (`TREE`, `UNTR`, ...) are skipped on read and dropped on write, as git
//! rebuilds them.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::object::{sha1, Oid};
use super::Stat;

const NS: u64 = 1_000_000_000;

/// One index entry. Stat fields a host git wrote are kept and written back as read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub ctime: (u32, u32),
    pub mtime: (u32, u32),
    pub dev: u32,
    pub ino: u32,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
    pub oid: Oid,
    /// Assume-valid (0x8000) and stage (0x3000) bits.
    pub flags: u16,
    pub ext_flags: u16,
    pub path: String,
}

/// Seconds and nanoseconds of a time in ns, as the index stores them.
pub fn split_ns(ns: u64) -> (u32, u32) {
    ((ns / NS) as u32, (ns % NS) as u32)
}

impl Entry {
    pub fn new(path: &str, oid: Oid, mode: u32, stat: Option<&Stat>) -> Entry {
        let mut entry = Entry {
            ctime: (0, 0),
            mtime: (0, 0),
            dev: 0,
            ino: 0,
            mode,
            uid: 0,
            gid: 0,
            size: 0,
            oid,
            flags: 0,
            ext_flags: 0,
            path: String::from(path),
        };
        if let Some(stat) = stat {
            entry.set_stat(stat);
        }
        entry
    }

    /// Record `stat` as the state the content was hashed in.
    pub fn set_stat(&mut self, stat: &Stat) {
        self.mtime = split_ns(stat.mtime_ns);
        self.ctime = self.mtime;
        self.size = stat.size as u32;
        self.dev = 0;
        self.ino = 0;
        self.uid = 0;
        self.gid = 0;
    }

    pub fn stage(&self) -> u16 {
        (self.flags >> 12) & 3
    }

    /// Create an unmerged index entry at merge `stage` (`1..=3`) with zeroed stat fields.
    pub fn staged(path: &str, oid: Oid, mode: u32, stage: u16) -> Entry {
        let mut entry = Entry::new(path, oid, mode, None);
        entry.flags = (stage & 3) << 12;
        entry
    }
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

pub fn parse(data: &[u8]) -> Result<Vec<Entry>, String> {
    let corrupt = || String::from("fatal: index file corrupt");
    if data.len() < 32 || &data[..4] != b"DIRC" {
        return Err(corrupt());
    }
    let body = data.len() - 20;
    if sha1(&data[..body])[..] != data[body..] {
        return Err(corrupt());
    }
    let version = be32(&data[4..]);
    if version == 4 {
        return Err(String::from(
            "fatal: index version 4 is not supported; on the host run: git update-index --index-version 2",
        ));
    }
    if !(2..=3).contains(&version) {
        return Err(corrupt());
    }
    let count = be32(&data[8..]) as usize;
    let mut out = Vec::with_capacity(count.min(4096));
    let mut at = 12;
    for _ in 0..count {
        let fixed = data.get(at..at + 62).ok_or_else(corrupt)?;
        let word = |i: usize| be32(&fixed[i * 4..]);
        let flags = u16::from_be_bytes([fixed[60], fixed[61]]);
        let mut name_at = at + 62;
        let mut ext_flags = 0;
        if flags & 0x4000 != 0 {
            if version < 3 {
                return Err(corrupt());
            }
            let ext = data.get(name_at..name_at + 2).ok_or_else(corrupt)?;
            ext_flags = u16::from_be_bytes([ext[0], ext[1]]);
            name_at += 2;
        }
        let len = usize::from(flags & 0x0FFF);
        let name_len = if len < 0x0FFF {
            len
        } else {
            data.get(name_at..body)
                .and_then(|rest| rest.iter().position(|&b| b == 0))
                .ok_or_else(corrupt)?
        };
        let name = data.get(name_at..name_at + name_len).ok_or_else(corrupt)?;
        let path = core::str::from_utf8(name)
            .map_err(|_| String::from("fatal: non-UTF-8 path in the index"))?;
        out.push(Entry {
            ctime: (word(0), word(1)),
            mtime: (word(2), word(3)),
            dev: word(4),
            ino: word(5),
            mode: word(6),
            uid: word(7),
            gid: word(8),
            size: word(9),
            oid: Oid::from_bytes(&fixed[40..60]).ok_or_else(corrupt)?,
            flags: flags & 0xB000,
            ext_flags,
            path: String::from(path),
        });
        at += (name_at - at + name_len + 8) & !7;
    }
    while at < body {
        let head = data.get(at..at + 8).ok_or_else(corrupt)?;
        if head[0].is_ascii_lowercase() {
            return Err(format!(
                "fatal: index extension '{}' is not supported",
                String::from_utf8_lossy(&head[..4])
            ));
        }
        at += 8 + be32(&head[4..]) as usize;
    }
    Ok(out)
}

pub fn encode(entries: &[Entry]) -> Vec<u8> {
    let version: u32 = if entries.iter().any(|e| e.ext_flags != 0) {
        3
    } else {
        2
    };
    let mut out = Vec::new();
    out.extend_from_slice(b"DIRC");
    out.extend_from_slice(&version.to_be_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    for e in entries {
        let start = out.len();
        for value in [
            e.ctime.0, e.ctime.1, e.mtime.0, e.mtime.1, e.dev, e.ino, e.mode, e.uid, e.gid, e.size,
        ] {
            out.extend_from_slice(&value.to_be_bytes());
        }
        out.extend_from_slice(&e.oid.0);
        let extended = if e.ext_flags != 0 { 0x4000 } else { 0 };
        let flags = (e.flags & 0xB000) | extended | e.path.len().min(0x0FFF) as u16;
        out.extend_from_slice(&flags.to_be_bytes());
        if e.ext_flags != 0 {
            out.extend_from_slice(&e.ext_flags.to_be_bytes());
        }
        out.extend_from_slice(e.path.as_bytes());
        let padded = (out.len() - start + 8) & !7;
        out.resize(start + padded, 0);
    }
    let sum = sha1(&out);
    out.extend_from_slice(&sum);
    out
}
