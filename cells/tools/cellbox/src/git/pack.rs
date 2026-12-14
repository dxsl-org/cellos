//! Reading the packs a host git wrote (`.git/objects/pack/*.{idx,pack}`, index version
//! 2): base objects and both delta forms. Cellos git never writes packs.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::object::{Kind, Oid, OBJECT_MAX};
use super::Host;
use crate::deflate;

/// Largest pack index read.
const IDX_MAX: usize = 8 * 1024 * 1024;
const IDX_MAGIC: [u8; 4] = [0xFF, 0x74, 0x4F, 0x63];

/// What a pack entry holds before deltas are applied.
#[derive(Debug, PartialEq, Eq)]
pub enum Head {
    Base(Kind),
    /// A delta against the entry at this offset of the same pack.
    Ofs(u64),
    /// A delta against the object with this name.
    Ref(Oid),
}

/// One pack: its sorted object names and their offsets.
pub struct Pack {
    path: String,
    oids: Vec<Oid>,
    offsets: Vec<u64>,
    len: u64,
}

fn be32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

impl Pack {
    pub fn load(host: &mut dyn Host, idx: &str, pack: &str) -> Result<Pack, String> {
        let bad = || format!("fatal: {idx}: not a version 2 pack index");
        let data = host.read(idx, IDX_MAX)?.ok_or_else(bad)?;
        if data.len() < 8 + 1024 + 40 || data[..4] != IDX_MAGIC || be32(&data[4..]) != 2 {
            return Err(bad());
        }
        let count = be32(&data[8 + 255 * 4..]) as usize;
        let names_at = 8 + 1024;
        let offsets_at = names_at + 24 * count;
        let large_at = offsets_at + 4 * count;
        if data.len() < large_at + 40 {
            return Err(bad());
        }
        let mut oids = Vec::with_capacity(count);
        let mut offsets = Vec::with_capacity(count);
        for i in 0..count {
            oids.push(Oid::from_bytes(&data[names_at + 20 * i..]).ok_or_else(bad)?);
            let small = be32(&data[offsets_at + 4 * i..]);
            let offset = if small & 0x8000_0000 == 0 {
                u64::from(small)
            } else {
                let at = large_at + 8 * (small & 0x7FFF_FFFF) as usize;
                let bytes = data.get(at..at + 8).ok_or_else(bad)?;
                u64::from_be_bytes([
                    bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
                ])
            };
            offsets.push(offset);
        }
        let len = host
            .stat(pack)
            .ok_or_else(|| format!("fatal: {pack}: missing"))?
            .size;
        Ok(Pack {
            path: String::from(pack),
            oids,
            offsets,
            len,
        })
    }

    /// The offset of `oid` in this pack.
    pub fn find(&self, oid: &Oid) -> Option<u64> {
        self.oids.binary_search(oid).ok().map(|i| self.offsets[i])
    }

    pub fn oids(&self) -> &[Oid] {
        &self.oids
    }

    /// The entry at `offset`: its head and its inflated data (a delta for `Ofs`/`Ref`).
    pub fn entry(&self, host: &mut dyn Host, offset: u64) -> Result<(Head, Vec<u8>), String> {
        let corrupt = || format!("fatal: {}: corrupt entry at offset {offset}", self.path);
        if offset.saturating_add(2) > self.len {
            return Err(corrupt());
        }
        let head = host.read_at(&self.path, offset, (self.len - offset).min(32) as usize)?;
        let mut i = 0;
        let mut c = *head.first().ok_or_else(corrupt)?;
        let code = (c >> 4) & 7;
        let mut size = u64::from(c & 15);
        let mut shift = 4;
        while c & 0x80 != 0 {
            i += 1;
            c = *head.get(i).ok_or_else(corrupt)?;
            if shift > 57 {
                return Err(corrupt());
            }
            size |= u64::from(c & 0x7F) << shift;
            shift += 7;
        }
        i += 1;
        let kind = match code {
            6 => {
                let mut c = *head.get(i).ok_or_else(corrupt)?;
                i += 1;
                let mut back = u64::from(c & 0x7F);
                while c & 0x80 != 0 {
                    c = *head.get(i).ok_or_else(corrupt)?;
                    i += 1;
                    if back > u64::MAX >> 8 {
                        return Err(corrupt());
                    }
                    back = ((back + 1) << 7) | u64::from(c & 0x7F);
                }
                Head::Ofs(
                    offset
                        .checked_sub(back)
                        .filter(|_| back != 0)
                        .ok_or_else(corrupt)?,
                )
            }
            7 => {
                let oid = head
                    .get(i..i + 20)
                    .and_then(Oid::from_bytes)
                    .ok_or_else(corrupt)?;
                i += 20;
                Head::Ref(oid)
            }
            code => Head::Base(Kind::from_pack(code).ok_or_else(corrupt)?),
        };
        let size = usize::try_from(size)
            .ok()
            .filter(|&size| size <= OBJECT_MAX)
            .ok_or_else(|| {
                format!(
                    "fatal: {}: object at offset {offset} is larger than {OBJECT_MAX} bytes",
                    self.path
                )
            })?;
        let start = offset + i as u64;
        let room = self.len.saturating_sub(20).saturating_sub(start);
        let want = ((size + size / 8 + 128) as u64).min(room) as usize;
        let body = host.read_at(&self.path, start, want)?;
        let (data, _) =
            deflate::unzlib(&body, size).map_err(|why| format!("fatal: {}: {why}", self.path))?;
        if data.len() != size {
            return Err(corrupt());
        }
        Ok((kind, data))
    }
}

fn varint(delta: &[u8], at: &mut usize) -> Result<usize, String> {
    let mut value = 0usize;
    let mut shift = 0;
    loop {
        let byte = *delta
            .get(*at)
            .ok_or_else(|| String::from("fatal: truncated delta"))?;
        *at += 1;
        if shift > 56 {
            return Err(String::from("fatal: corrupt delta"));
        }
        value |= usize::from(byte & 0x7F) << shift;
        shift += 7;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
}

/// Apply a git delta to `base`.
pub fn apply_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, String> {
    let corrupt = || String::from("fatal: corrupt delta");
    let mut at = 0;
    if varint(delta, &mut at)? != base.len() {
        return Err(String::from("fatal: delta base size mismatch"));
    }
    let size = varint(delta, &mut at)?;
    if size > OBJECT_MAX {
        return Err(format!("fatal: object larger than {OBJECT_MAX} bytes"));
    }
    let mut out = Vec::with_capacity(size);
    while at < delta.len() {
        let op = delta[at];
        at += 1;
        if op & 0x80 != 0 {
            let mut offset = 0usize;
            let mut len = 0usize;
            for bit in 0..4 {
                if op & (1 << bit) != 0 {
                    offset |= usize::from(*delta.get(at).ok_or_else(corrupt)?) << (8 * bit);
                    at += 1;
                }
            }
            for bit in 0..3 {
                if op & (0x10 << bit) != 0 {
                    len |= usize::from(*delta.get(at).ok_or_else(corrupt)?) << (8 * bit);
                    at += 1;
                }
            }
            if len == 0 {
                len = 0x10000;
            }
            let end = offset.checked_add(len).ok_or_else(corrupt)?;
            out.extend_from_slice(base.get(offset..end).ok_or_else(corrupt)?);
        } else if op != 0 {
            let n = usize::from(op);
            out.extend_from_slice(delta.get(at..at + n).ok_or_else(corrupt)?);
            at += n;
        } else {
            return Err(corrupt());
        }
        if out.len() > size {
            return Err(corrupt());
        }
    }
    if out.len() != size {
        return Err(corrupt());
    }
    Ok(out)
}
