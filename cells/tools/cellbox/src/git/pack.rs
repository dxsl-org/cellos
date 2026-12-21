//! Reading and writing Git packfiles (`.git/objects/pack/*.{idx,pack}`, pack & index
//! version 2): base objects, `OFS_DELTA`, `REF_DELTA` (including `--fix-thin`), pack
//! generation for `git push`, and `.idx` v2 indexing for `git clone` / `git fetch`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::object::{self, Kind, Oid, Store, OBJECT_MAX};
use super::{mkdirs, Host};
use crate::deflate;

/// Largest pack index read.
const IDX_MAX: usize = 8 * 1024 * 1024;
/// Largest compressed pack accepted or produced in one wire transfer (fits inside
/// `cellbox`'s 6 MiB bare-metal heap arena alongside an `OBJECT_MAX` object).
pub const PACK_WIRE_MAX: usize = 3 * 1024 * 1024;
/// Maximum delta chain depth during pack indexing.
const INDEX_DELTA_DEPTH: u32 = 64;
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

// ── pack generation (`git push`) ─────────────────────────────────────────────

fn encode_entry_header(type_code: u8, mut size: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    let mut byte = (type_code << 4) | ((size & 0x0F) as u8);
    size >>= 4;
    while size > 0 {
        out.push(byte | 0x80);
        byte = (size & 0x7F) as u8;
        size >>= 7;
    }
    out.push(byte);
    out
}

/// Build a self-contained `PACK` v2 stream holding `oids` (each stored as a zlib-compressed
/// base object). Empty `oids` yields a valid 32-byte 0-object pack.
pub fn build_pack(store: &mut Store, host: &mut dyn Host, oids: &[Oid]) -> Result<Vec<u8>, String> {
    let count =
        u32::try_from(oids.len()).map_err(|_| String::from("fatal: too many objects to pack"))?;
    let mut out = Vec::with_capacity(32 + oids.len() * 64);
    out.extend_from_slice(b"PACK");
    out.extend_from_slice(&2u32.to_be_bytes());
    out.extend_from_slice(&count.to_be_bytes());
    for oid in oids {
        let (kind, data) = store.read(host, oid)?;
        let header = encode_entry_header(kind.pack_code(), data.len());
        let compressed = deflate::zlib(&data);
        drop(data);
        if out
            .len()
            .saturating_add(header.len())
            .saturating_add(compressed.len())
            .saturating_add(20)
            > PACK_WIRE_MAX
        {
            return Err(format!(
                "fatal: outgoing pack exceeds limit ({PACK_WIRE_MAX} bytes)"
            ));
        }
        out.extend_from_slice(&header);
        out.extend_from_slice(&compressed);
    }
    let sha = object::sha1(&out);
    out.extend_from_slice(&sha);
    Ok(out)
}

// ── pack ingestion & `.idx` v2 indexing (`git clone` / `git fetch`) ─────────

struct ScanEntry {
    offset: u64,
    z_offset: usize,
    uncompressed_size: usize,
    crc: u32,
    head: Head,
    resolved: Option<(Kind, Oid)>,
}

fn parse_raw_entry_head(
    raw: &[u8],
    entry_offset: usize,
    body_end: usize,
) -> Result<(Head, usize, usize), String> {
    let corrupt = || format!("fatal: corrupt pack entry at offset {entry_offset}");
    let mut pos = entry_offset;
    let mut c = *raw
        .get(pos)
        .filter(|_| pos < body_end)
        .ok_or_else(corrupt)?;
    let code = (c >> 4) & 7;
    let mut size = u64::from(c & 15);
    let mut shift = 4u32;
    pos += 1;
    while c & 0x80 != 0 {
        c = *raw
            .get(pos)
            .filter(|_| pos < body_end)
            .ok_or_else(corrupt)?;
        pos += 1;
        if shift > 57 {
            return Err(corrupt());
        }
        size |= u64::from(c & 0x7F) << shift;
        shift += 7;
    }
    let head = match code {
        6 => {
            let mut c = *raw
                .get(pos)
                .filter(|_| pos < body_end)
                .ok_or_else(corrupt)?;
            pos += 1;
            let mut back = u64::from(c & 0x7F);
            while c & 0x80 != 0 {
                c = *raw
                    .get(pos)
                    .filter(|_| pos < body_end)
                    .ok_or_else(corrupt)?;
                pos += 1;
                if back > u64::MAX >> 8 {
                    return Err(corrupt());
                }
                back = ((back + 1) << 7) | u64::from(c & 0x7F);
            }
            let base = (entry_offset as u64)
                .checked_sub(back)
                .filter(|_| back != 0)
                .ok_or_else(corrupt)?;
            Head::Ofs(base)
        }
        7 => {
            if pos + 20 > body_end {
                return Err(corrupt());
            }
            let oid = Oid::from_bytes(&raw[pos..pos + 20]).ok_or_else(corrupt)?;
            pos += 20;
            Head::Ref(oid)
        }
        code => Head::Base(Kind::from_pack(code).ok_or_else(corrupt)?),
    };
    let max_size = match head {
        Head::Base(_) => OBJECT_MAX,
        Head::Ofs(_) | Head::Ref(_) => OBJECT_MAX + 64,
    };
    let size = usize::try_from(size)
        .ok()
        .filter(|&s| s <= max_size)
        .ok_or_else(|| format!("fatal: pack entry at offset {entry_offset} exceeds size limit"))?;
    Ok((head, size, pos))
}

#[allow(clippy::too_many_arguments)]
fn reconstruct_entry(
    idx: usize,
    entries: &[ScanEntry],
    offset_to_idx: &BTreeMap<u64, usize>,
    oid_to_idx: &BTreeMap<Oid, usize>,
    raw_pack: &[u8],
    body_end: usize,
    thin_bases: &mut BTreeMap<Oid, (Kind, Vec<u8>)>,
    store: &mut Store,
    host: &mut dyn Host,
    depth: u32,
) -> Result<(Kind, Vec<u8>), String> {
    if depth > INDEX_DELTA_DEPTH {
        return Err(String::from("fatal: pack delta chain too deep"));
    }
    let e = &entries[idx];
    let (inflated, _) = deflate::unzlib(&raw_pack[e.z_offset..body_end], e.uncompressed_size)
        .map_err(|why| format!("fatal: corrupt pack zlib at offset {}: {why}", e.offset))?;
    if inflated.len() != e.uncompressed_size {
        return Err(format!("fatal: corrupt pack entry at offset {}", e.offset));
    }
    match &e.head {
        Head::Base(kind) => Ok((*kind, inflated)),
        Head::Ofs(base_off) => {
            let base_idx = *offset_to_idx.get(base_off).ok_or_else(|| {
                format!(
                    "fatal: missing OFS_DELTA base at offset {base_off} for entry {}",
                    e.offset
                )
            })?;
            let (kind, base_data) = reconstruct_entry(
                base_idx,
                entries,
                offset_to_idx,
                oid_to_idx,
                raw_pack,
                body_end,
                thin_bases,
                store,
                host,
                depth + 1,
            )?;
            let out = apply_delta(&base_data, &inflated)?;
            Ok((kind, out))
        }
        Head::Ref(base_oid) => {
            if let Some(&base_idx) = oid_to_idx.get(base_oid) {
                let (kind, base_data) = reconstruct_entry(
                    base_idx,
                    entries,
                    offset_to_idx,
                    oid_to_idx,
                    raw_pack,
                    body_end,
                    thin_bases,
                    store,
                    host,
                    depth + 1,
                )?;
                let out = apply_delta(&base_data, &inflated)?;
                Ok((kind, out))
            } else if let Some((kind, base_data)) = thin_bases.get(base_oid) {
                let kind = *kind;
                let out = apply_delta(base_data, &inflated)?;
                Ok((kind, out))
            } else if store.contains(host, base_oid)? {
                let (kind, base_data) = store.read(host, base_oid)?;
                let out = apply_delta(&base_data, &inflated)?;
                thin_bases.insert(*base_oid, (kind, base_data));
                Ok((kind, out))
            } else {
                Err(format!(
                    "fatal: missing REF_DELTA base {} in pack",
                    base_oid.hex()
                ))
            }
        }
    }
}

/// Build a Git pack index version 2 (`.idx`) from `(oid, offset, crc32)` rows.
pub fn build_idx_v2(rows: &mut Vec<(Oid, u64, u32)>, pack_sha1: &[u8; 20]) -> Vec<u8> {
    rows.sort_by_key(|r| r.0);
    rows.dedup_by_key(|r| r.0);

    let count = rows.len();
    let mut fanout = [0u32; 256];
    for (oid, _, _) in rows.iter() {
        fanout[usize::from(oid.0[0])] += 1;
    }
    let mut running = 0u32;
    for slot in &mut fanout {
        running += *slot;
        *slot = running;
    }

    let mut large_offsets: Vec<u64> = Vec::new();
    let mut small_offsets: Vec<u32> = Vec::with_capacity(count);
    for &(_, offset, _) in rows.iter() {
        if offset < 0x8000_0000 {
            small_offsets.push(offset as u32);
        } else {
            let idx = large_offsets.len() as u32;
            large_offsets.push(offset);
            small_offsets.push(0x8000_0000 | idx);
        }
    }

    let mut out = Vec::with_capacity(8 + 1024 + count * 28 + large_offsets.len() * 8 + 40);
    out.extend_from_slice(&IDX_MAGIC);
    out.extend_from_slice(&2u32.to_be_bytes());
    for f in fanout {
        out.extend_from_slice(&f.to_be_bytes());
    }
    for (oid, _, _) in rows.iter() {
        out.extend_from_slice(&oid.0);
    }
    for &(_, _, crc) in rows.iter() {
        out.extend_from_slice(&crc.to_be_bytes());
    }
    for off in small_offsets {
        out.extend_from_slice(&off.to_be_bytes());
    }
    for off in large_offsets {
        out.extend_from_slice(&off.to_be_bytes());
    }
    out.extend_from_slice(pack_sha1);
    let idx_sha1 = object::sha1(&out);
    out.extend_from_slice(&idx_sha1);
    out
}

/// Validate, fix any thin external `REF_DELTA` bases, index (`.idx` v2), and persist an
/// incoming `PACK` v2 stream into `.git/objects/pack/pack-<sha1>.{pack,idx}`.
/// Returns the number of objects stored (0 for an empty pack, writing no files).
pub fn ingest_pack(
    store: &mut Store,
    host: &mut dyn Host,
    raw_pack: &[u8],
) -> Result<usize, String> {
    if raw_pack.len() < 32 {
        return Err(String::from("fatal: truncated packfile"));
    }
    if raw_pack.len() > PACK_WIRE_MAX {
        return Err(format!(
            "fatal: incoming pack ({} bytes) exceeds limit ({PACK_WIRE_MAX} bytes)",
            raw_pack.len()
        ));
    }
    if &raw_pack[..4] != b"PACK" || be32(&raw_pack[4..8]) != 2 {
        return Err(String::from("fatal: unsupported packfile header"));
    }
    let body_end = raw_pack.len() - 20;
    let trailer = &raw_pack[body_end..];
    if object::sha1(&raw_pack[..body_end]) != trailer {
        return Err(String::from("fatal: pack checksum mismatch"));
    }
    let count = be32(&raw_pack[8..12]) as usize;
    if count == 0 {
        if body_end != 12 {
            return Err(String::from("fatal: trailing data in empty packfile"));
        }
        return Ok(0);
    }

    // Pass 1: sequential scan — validate every zlib stream, compute CRC-32s and base OIDs
    // without retaining inflated payloads in memory.
    let mut entries = Vec::with_capacity(count);
    let mut offset_to_idx = BTreeMap::new();
    let mut oid_to_idx = BTreeMap::new();
    let mut pos = 12usize;
    for i in 0..count {
        let entry_offset = pos;
        let (head, uncompressed_size, z_offset) =
            parse_raw_entry_head(raw_pack, entry_offset, body_end)?;
        let (inflated, used) = deflate::unzlib(&raw_pack[z_offset..body_end], uncompressed_size)
            .map_err(|why| format!("fatal: corrupt pack entry at offset {entry_offset}: {why}"))?;
        if inflated.len() != uncompressed_size {
            return Err(format!(
                "fatal: pack entry size mismatch at offset {entry_offset}"
            ));
        }
        pos = z_offset + used;
        let crc = deflate::crc32(&raw_pack[entry_offset..pos]);
        let resolved = match head {
            Head::Base(kind) => {
                let oid = object::hash(kind, &inflated);
                oid_to_idx.insert(oid, i);
                Some((kind, oid))
            }
            Head::Ofs(_) | Head::Ref(_) => None,
        };
        drop(inflated);
        offset_to_idx.insert(entry_offset as u64, i);
        entries.push(ScanEntry {
            offset: entry_offset as u64,
            z_offset,
            uncompressed_size,
            crc,
            head,
            resolved,
        });
    }
    if pos != body_end {
        return Err(String::from("fatal: trailing bytes after packfile entries"));
    }

    // Pass 2: resolve all OFS_DELTA / REF_DELTA entries (including thin-pack bases).
    let mut thin_bases: BTreeMap<Oid, (Kind, Vec<u8>)> = BTreeMap::new();
    let mut passes = 0u32;
    while entries.iter().any(|e| e.resolved.is_none()) {
        passes += 1;
        if passes > INDEX_DELTA_DEPTH + 1 {
            return Err(String::from("fatal: unresolved delta cycle in packfile"));
        }
        let mut progressed = false;
        let mut newly_resolved: Vec<(usize, Kind, Oid)> = Vec::new();
        for i in 0..entries.len() {
            if entries[i].resolved.is_some() {
                continue;
            }
            // Wait if a REF_DELTA references an object that is still unresolved inside this pack,
            // otherwise reconstruct immediately (handling OFS chains and external thin bases).
            let can_resolve = match &entries[i].head {
                Head::Base(_) | Head::Ofs(_) => true,
                Head::Ref(base_oid) => {
                    oid_to_idx.contains_key(base_oid)
                        || thin_bases.contains_key(base_oid)
                        || store.contains(host, base_oid)?
                }
            };
            if !can_resolve {
                continue;
            }
            let (kind, data) = reconstruct_entry(
                i,
                &entries,
                &offset_to_idx,
                &oid_to_idx,
                raw_pack,
                body_end,
                &mut thin_bases,
                store,
                host,
                0,
            )?;
            let oid = object::hash(kind, &data);
            drop(data);
            newly_resolved.push((i, kind, oid));
            progressed = true;
        }
        for (i, kind, oid) in newly_resolved {
            entries[i].resolved = Some((kind, oid));
            oid_to_idx.insert(oid, i);
        }
        if !progressed {
            return Err(String::from(
                "fatal: packfile has unresolved REF_DELTA base",
            ));
        }
    }

    // Remove any thin base that was actually supplied later inside the same pack.
    thin_bases.retain(|oid, _| !oid_to_idx.contains_key(oid));

    let mut rows: Vec<(Oid, u64, u32)> = Vec::with_capacity(entries.len() + thin_bases.len());
    for e in &entries {
        let (_, oid) = e
            .resolved
            .ok_or_else(|| String::from("fatal: unresolved pack entry"))?;
        rows.push((oid, e.offset, e.crc));
    }

    let fixed_pack: Vec<u8>;
    let pack_sha1: [u8; 20];
    let final_pack: &[u8] = if thin_bases.is_empty() {
        let mut sha = [0u8; 20];
        sha.copy_from_slice(trailer);
        pack_sha1 = sha;
        raw_pack
    } else {
        let total = u32::try_from(entries.len() + thin_bases.len())
            .map_err(|_| String::from("fatal: fixed pack object count overflow"))?;
        let mut owned = Vec::with_capacity(body_end + thin_bases.len() * 256 + 20);
        owned.extend_from_slice(&raw_pack[..body_end]);
        owned[8..12].copy_from_slice(&total.to_be_bytes());
        for (oid, (kind, data)) in thin_bases {
            let entry_off = owned.len() as u64;
            let hdr = encode_entry_header(kind.pack_code(), data.len());
            let z = deflate::zlib(&data);
            owned.extend_from_slice(&hdr);
            owned.extend_from_slice(&z);
            let crc = deflate::crc32(&owned[entry_off as usize..]);
            rows.push((oid, entry_off, crc));
        }
        pack_sha1 = object::sha1(&owned);
        owned.extend_from_slice(&pack_sha1);
        fixed_pack = owned;
        &fixed_pack
    };

    let idx_bytes = build_idx_v2(&mut rows, &pack_sha1);
    let pack_dir = store.pack_dir();
    mkdirs(host, &pack_dir)?;
    let hex = Oid(pack_sha1).hex();
    let pack_path = format!("{pack_dir}/pack-{hex}.pack");
    let idx_path = format!("{pack_dir}/pack-{hex}.idx");
    host.write(&pack_path, final_pack)?;
    host.write(&idx_path, &idx_bytes)?;
    store.reload_packs();
    Ok(rows.len())
}
