//! DEFLATE (RFC 1951), gzip (RFC 1952) for `gzip`, `gunzip`, `zcat` and `tar z`, and
//! zlib (RFC 1950) for the objects of `git`.
//!
//! No dependency: the compressor is LZ77 (32 KiB window, hash chains) coded with the
//! fixed Huffman tables, falling back to stored blocks when that would not shrink the
//! input; the decompressor reads every block type (stored, fixed, dynamic), so archives
//! from any gzip are accepted. Everything is in memory and bounded by the caller's
//! `max_out`, so a small "zip bomb" member fails instead of exhausting the heap.
//!
//! Pure functions, host-tested in `deflate/tests.rs`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

// ── CRC-32 (IEEE, reflected) ─────────────────────────────────────────────────

const fn crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
}

static CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32 of `data`, as gzip stores it.
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c = CRC_TABLE[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

// ── shared tables ────────────────────────────────────────────────────────────

const LEN_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LEN_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

// ── compressor ───────────────────────────────────────────────────────────────

const WINDOW: usize = 32 * 1024;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
const HASH_BITS: u32 = 15;
const MAX_CHAIN: usize = 64;
const NONE: u32 = u32::MAX;

struct BitWriter {
    out: Vec<u8>,
    acc: u64,
    bits: u32,
}

impl BitWriter {
    fn new(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            acc: 0,
            bits: 0,
        }
    }

    /// Append the low `n` bits of `value`, least significant first.
    fn put(&mut self, value: u32, n: u32) {
        self.acc |= u64::from(value) << self.bits;
        self.bits += n;
        while self.bits >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.bits -= 8;
        }
    }

    /// Append a Huffman code of `n` bits (codes are defined most significant first).
    fn put_code(&mut self, code: u32, n: u32) {
        self.put(code.reverse_bits() >> (32 - n), n);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.out.push(self.acc as u8);
        }
        self.out
    }
}

fn put_literal(w: &mut BitWriter, symbol: u32) {
    match symbol {
        0..=143 => w.put_code(0x30 + symbol, 8),
        144..=255 => w.put_code(0x190 + symbol - 144, 9),
        256..=279 => w.put_code(symbol - 256, 7),
        _ => w.put_code(0xC0 + symbol - 280, 8),
    }
}

fn put_match(w: &mut BitWriter, len: usize, dist: usize) {
    let li = LEN_BASE
        .iter()
        .rposition(|&b| usize::from(b) <= len)
        .unwrap_or(0);
    put_literal(w, 257 + li as u32);
    w.put(
        (len - usize::from(LEN_BASE[li])) as u32,
        u32::from(LEN_EXTRA[li]),
    );
    let di = DIST_BASE
        .iter()
        .rposition(|&b| usize::from(b) <= dist)
        .unwrap_or(0);
    w.put_code(di as u32, 5);
    w.put(
        (dist - usize::from(DIST_BASE[di])) as u32,
        u32::from(DIST_EXTRA[di]),
    );
}

fn hash(data: &[u8], i: usize) -> usize {
    let v = u32::from(data[i]) << 16 | u32::from(data[i + 1]) << 8 | u32::from(data[i + 2]);
    (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
}

/// One fixed-Huffman final block holding all of `data`.
fn fixed_block(data: &[u8]) -> Vec<u8> {
    let mut w = BitWriter::new(data.len() / 2 + 64);
    w.put(1, 1); // BFINAL
    w.put(1, 2); // BTYPE = fixed
    let mut head = vec![NONE; 1 << HASH_BITS];
    let mut prev = vec![NONE; WINDOW];
    let mut i = 0;
    let insert = |head: &mut [u32], prev: &mut [u32], i: usize| {
        if i + MIN_MATCH <= data.len() {
            let h = hash(data, i);
            prev[i % WINDOW] = head[h];
            head[h] = i as u32;
        }
    };
    while i < data.len() {
        let mut best_len = 0;
        let mut best_dist = 0;
        if i + MIN_MATCH <= data.len() {
            let max = (data.len() - i).min(MAX_MATCH);
            let mut candidate = head[hash(data, i)];
            let mut chain = 0;
            while candidate != NONE && chain < MAX_CHAIN {
                let c = candidate as usize;
                if i - c > WINDOW - 1 {
                    break;
                }
                if data[c + best_len.min(max - 1)] == data[i + best_len.min(max - 1)] {
                    let len = data[c..c + max]
                        .iter()
                        .zip(&data[i..i + max])
                        .take_while(|(a, b)| a == b)
                        .count();
                    if len > best_len {
                        best_len = len;
                        best_dist = i - c;
                        if len == max {
                            break;
                        }
                    }
                }
                let next = prev[c % WINDOW];
                // A chain entry not older than `c` was overwritten by a newer position.
                if next == NONE || next as usize >= c {
                    break;
                }
                candidate = next;
                chain += 1;
            }
        }
        if best_len >= MIN_MATCH {
            put_match(&mut w, best_len, best_dist);
            for k in i..i + best_len {
                insert(&mut head, &mut prev, k);
            }
            i += best_len;
        } else {
            put_literal(&mut w, u32::from(data[i]));
            insert(&mut head, &mut prev, i);
            i += 1;
        }
    }
    put_literal(&mut w, 256);
    w.finish()
}

/// Stored (uncompressed) blocks holding all of `data`.
fn stored_blocks(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 65535 * 5 + 5);
    let mut chunks = data.chunks(65535).peekable();
    if chunks.peek().is_none() {
        out.extend_from_slice(&[1, 0, 0, 0xFF, 0xFF]);
    }
    while let Some(chunk) = chunks.next() {
        out.push(u8::from(chunks.peek().is_none()));
        let len = chunk.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(chunk);
    }
    out
}

/// Raw DEFLATE stream of `data`: fixed Huffman, or stored blocks when smaller.
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let fixed = fixed_block(data);
    if fixed.len() > data.len() + data.len() / 65535 * 5 + 5 {
        stored_blocks(data)
    } else {
        fixed
    }
}

// ── decompressor ─────────────────────────────────────────────────────────────

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u32,
    bits: u32,
}

const TRUNCATED: &str = "unexpected end of compressed data";

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            acc: 0,
            bits: 0,
        }
    }

    fn bits(&mut self, n: u32) -> Result<u32, &'static str> {
        while self.bits < n {
            let byte = *self.data.get(self.pos).ok_or(TRUNCATED)?;
            self.pos += 1;
            self.acc |= u32::from(byte) << self.bits;
            self.bits += 8;
        }
        let value = if n == 0 {
            0
        } else {
            self.acc & ((1u32 << n) - 1)
        };
        self.acc = self.acc.checked_shr(n).unwrap_or(0);
        self.bits -= n;
        Ok(value)
    }

    /// Drop the bits of a partly read byte; whole bytes already fetched are given back.
    fn align(&mut self) {
        self.pos -= (self.bits / 8) as usize;
        self.acc = 0;
        self.bits = 0;
    }

    /// Bytes consumed so far (whole bytes, after `align`).
    fn offset(&self) -> usize {
        self.pos - (self.bits / 8) as usize
    }
}

/// A canonical Huffman decoder: code counts per length and symbols in code order.
struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Self, &'static str> {
        let mut counts = [0u16; 16];
        for &l in lengths {
            counts[usize::from(l)] += 1;
        }
        counts[0] = 0;
        let mut left: i32 = 1;
        for &count in &counts[1..] {
            left = (left << 1) - i32::from(count);
            if left < 0 {
                return Err("invalid Huffman code (oversubscribed)");
            }
        }
        let mut offsets = [0u16; 16];
        for len in 1..15 {
            offsets[len + 1] = offsets[len] + counts[len];
        }
        let mut symbols = vec![0u16; lengths.len()];
        for (symbol, &l) in lengths.iter().enumerate() {
            if l != 0 {
                symbols[usize::from(offsets[usize::from(l)])] = symbol as u16;
                offsets[usize::from(l)] += 1;
            }
        }
        Ok(Self { counts, symbols })
    }

    fn decode(&self, r: &mut BitReader<'_>) -> Result<u16, &'static str> {
        let (mut code, mut first, mut index) = (0i32, 0i32, 0i32);
        for len in 1..16 {
            code |= r.bits(1)? as i32;
            let count = i32::from(self.counts[len]);
            if code - count < first {
                return self
                    .symbols
                    .get((index + code - first) as usize)
                    .copied()
                    .ok_or("invalid Huffman code");
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
        }
        Err("invalid Huffman code")
    }
}

fn fixed_tables() -> (Huffman, Huffman) {
    let mut lengths = [0u8; 288];
    lengths[..144].fill(8);
    lengths[144..256].fill(9);
    lengths[256..280].fill(7);
    lengths[280..].fill(8);
    let lit = Huffman::new(&lengths).expect("the fixed literal code is complete");
    let dist = Huffman::new(&[5u8; 30]).expect("the fixed distance code is valid");
    (lit, dist)
}

fn dynamic_tables(r: &mut BitReader<'_>) -> Result<(Huffman, Huffman), &'static str> {
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let nlen = r.bits(5)? as usize + 257;
    let ndist = r.bits(5)? as usize + 1;
    let ncode = r.bits(4)? as usize + 4;
    if nlen > 286 || ndist > 30 {
        return Err("invalid dynamic block header");
    }
    let mut code_lengths = [0u8; 19];
    for &slot in &ORDER[..ncode] {
        code_lengths[slot] = r.bits(3)? as u8;
    }
    let code = Huffman::new(&code_lengths)?;
    let mut lengths = vec![0u8; nlen + ndist];
    let mut i = 0;
    while i < lengths.len() {
        let symbol = code.decode(r)?;
        let (value, repeat) = match symbol {
            0..=15 => (symbol as u8, 1),
            16 => {
                let last = *lengths[..i]
                    .last()
                    .ok_or("repeat with no previous length")?;
                (last, 3 + r.bits(2)? as usize)
            }
            17 => (0, 3 + r.bits(3)? as usize),
            18 => (0, 11 + r.bits(7)? as usize),
            _ => return Err("invalid code length symbol"),
        };
        if i + repeat > lengths.len() {
            return Err("code lengths overflow the header counts");
        }
        lengths[i..i + repeat].fill(value);
        i += repeat;
    }
    if lengths[256] == 0 {
        return Err("no end-of-block code");
    }
    Ok((
        Huffman::new(&lengths[..nlen])?,
        Huffman::new(&lengths[nlen..])?,
    ))
}

fn codes(
    r: &mut BitReader<'_>,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
    max_out: usize,
) -> Result<(), String> {
    loop {
        let symbol = lit.decode(r)?;
        match symbol {
            0..=255 => {
                if out.len() >= max_out {
                    return Err(format!("decompressed data larger than {max_out} bytes"));
                }
                out.push(symbol as u8);
            }
            256 => return Ok(()),
            257..=285 => {
                let li = usize::from(symbol - 257);
                let len = usize::from(LEN_BASE[li]) + r.bits(u32::from(LEN_EXTRA[li]))? as usize;
                let di = usize::from(dist.decode(r)?);
                if di >= 30 {
                    return Err(String::from("invalid distance code"));
                }
                let d = usize::from(DIST_BASE[di]) + r.bits(u32::from(DIST_EXTRA[di]))? as usize;
                if d > out.len() {
                    return Err(String::from(
                        "distance reaches before the start of the data",
                    ));
                }
                if out.len() + len > max_out {
                    return Err(format!("decompressed data larger than {max_out} bytes"));
                }
                let start = out.len() - d;
                for k in 0..len {
                    let b = out[start + k];
                    out.push(b);
                }
            }
            _ => return Err(String::from("invalid literal/length code")),
        }
    }
}

/// Decode one raw DEFLATE stream from the start of `data`, appending to `out`.
/// Returns how many bytes of `data` the stream used.
///
/// # Errors
/// A malformed or truncated stream, or output beyond `max_out` bytes in total.
pub fn inflate_into(data: &[u8], out: &mut Vec<u8>, max_out: usize) -> Result<usize, String> {
    let mut r = BitReader::new(data);
    loop {
        let last = r.bits(1)? == 1;
        match r.bits(2)? {
            0 => {
                r.align();
                let at = r.offset();
                let header = data.get(at..at + 4).ok_or(TRUNCATED)?;
                let len = usize::from(u16::from_le_bytes([header[0], header[1]]));
                let nlen = u16::from_le_bytes([header[2], header[3]]);
                if nlen != !(len as u16) {
                    return Err(String::from("stored block length check failed"));
                }
                let body = data.get(at + 4..at + 4 + len).ok_or(TRUNCATED)?;
                if out.len() + len > max_out {
                    return Err(format!("decompressed data larger than {max_out} bytes"));
                }
                out.extend_from_slice(body);
                r.pos = at + 4 + len;
            }
            1 => {
                let (lit, dist) = fixed_tables();
                codes(&mut r, out, &lit, &dist, max_out)?;
            }
            2 => {
                let (lit, dist) = dynamic_tables(&mut r)?;
                codes(&mut r, out, &lit, &dist, max_out)?;
            }
            _ => return Err(String::from("invalid block type")),
        }
        if last {
            return Ok(r.offset());
        }
    }
}

// ── gzip members ─────────────────────────────────────────────────────────────

/// True when `data` starts like a gzip member.
pub fn is_gzip(data: &[u8]) -> bool {
    data.starts_with(&[0x1F, 0x8B])
}

/// One gzip member of `data`, storing `name` (the original file name) when given.
pub fn gzip(data: &[u8], name: Option<&str>) -> Vec<u8> {
    let body = deflate(data);
    let mut out = Vec::with_capacity(body.len() + 32);
    let flags = if name.is_some() { 0x08 } else { 0 };
    // MTIME 0 (none), XFL 0, OS 255 (unknown).
    out.extend_from_slice(&[0x1F, 0x8B, 8, flags, 0, 0, 0, 0, 0, 0xFF]);
    if let Some(name) = name {
        out.extend(name.bytes().filter(|&b| b != 0));
        out.push(0);
    }
    out.extend_from_slice(&body);
    out.extend_from_slice(&crc32(data).to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out
}

fn skip_zero_terminated(data: &[u8], at: usize) -> Result<usize, String> {
    data.get(at..)
        .and_then(|rest| rest.iter().position(|&b| b == 0))
        .map(|end| at + end + 1)
        .ok_or_else(|| String::from("truncated gzip header"))
}

/// Decode every gzip member of `data` (concatenated members decode as one stream, as
/// with GNU gzip), checking each CRC-32 and length.
///
/// # Errors
/// Not gzip data, a malformed member, a CRC or length mismatch, or more than `max_out`
/// decompressed bytes.
pub fn gunzip(data: &[u8], max_out: usize) -> Result<Vec<u8>, String> {
    if !is_gzip(data) {
        return Err(String::from("not in gzip format"));
    }
    // ISIZE of the last member is a size hint for a single-member file.
    let hint = data
        .len()
        .checked_sub(4)
        .map(|at| u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]))
        .map_or(0, |size| (size as usize).min(max_out));
    let mut out = Vec::with_capacity(hint);
    let mut at = 0;
    while at < data.len() {
        let rest = &data[at..];
        if !is_gzip(rest) {
            // GNU gzip ignores zero padding after the last member (tape blocking).
            if rest.iter().all(|&b| b == 0) {
                break;
            }
            return Err(String::from("trailing garbage after gzip data"));
        }
        let header = rest.get(..10).ok_or("truncated gzip header")?;
        if header[2] != 8 {
            return Err(String::from("unknown compression method"));
        }
        let flags = header[3];
        if flags & 0xE0 != 0 {
            return Err(String::from("reserved gzip flags set"));
        }
        let mut pos = at + 10;
        if flags & 0x04 != 0 {
            let x = data.get(pos..pos + 2).ok_or("truncated gzip header")?;
            pos += 2 + usize::from(u16::from_le_bytes([x[0], x[1]]));
        }
        if flags & 0x08 != 0 {
            pos = skip_zero_terminated(data, pos)?;
        }
        if flags & 0x10 != 0 {
            pos = skip_zero_terminated(data, pos)?;
        }
        if flags & 0x02 != 0 {
            pos += 2;
        }
        let start = out.len();
        let used = inflate_into(data.get(pos..).ok_or(TRUNCATED)?, &mut out, max_out)?;
        pos += used;
        let trailer = data.get(pos..pos + 8).ok_or(TRUNCATED)?;
        let crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
        let size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
        if crc != crc32(&out[start..]) {
            return Err(String::from("CRC check failed"));
        }
        if size != (out.len() - start) as u32 {
            return Err(String::from("length check failed"));
        }
        at = pos + 8;
    }
    Ok(out)
}

// ── zlib streams (git objects) ───────────────────────────────────────────────

/// Adler-32 of `data`, as zlib stores it.
pub fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let (mut a, mut b) = (1u32, 0u32);
    // 5552 bytes keep `b` below 2^32 before the reduction (zlib's NMAX).
    for chunk in data.chunks(5552) {
        for &byte in chunk {
            a += u32::from(byte);
            b += a;
        }
        a %= MOD;
        b %= MOD;
    }
    b << 16 | a
}

/// One zlib stream of `data` (no preset dictionary).
pub fn zlib(data: &[u8]) -> Vec<u8> {
    let body = deflate(data);
    let mut out = Vec::with_capacity(body.len() + 6);
    // CMF 0x78: deflate, 32 KiB window; FLG 0x01 makes the header a multiple of 31.
    out.extend_from_slice(&[0x78, 0x01]);
    out.extend_from_slice(&body);
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

/// Decode the zlib stream at the start of `data`, checking its Adler-32. Returns the
/// bytes and how many bytes of `data` the stream used (git packs place streams back
/// to back).
///
/// # Errors
/// Not a zlib stream, a preset dictionary, a malformed or truncated stream, a checksum
/// mismatch, or more than `max_out` decompressed bytes.
pub fn unzlib(data: &[u8], max_out: usize) -> Result<(Vec<u8>, usize), String> {
    let header = data.get(..2).ok_or(TRUNCATED)?;
    let check = u16::from(header[0]) << 8 | u16::from(header[1]);
    if header[0] & 0x0F != 8 || header[0] >> 4 > 7 || check % 31 != 0 {
        return Err(String::from("not a zlib stream"));
    }
    if header[1] & 0x20 != 0 {
        return Err(String::from("zlib preset dictionary not supported"));
    }
    let mut out = Vec::new();
    let used = 2 + inflate_into(&data[2..], &mut out, max_out)?;
    let trailer = data.get(used..used + 4).ok_or(TRUNCATED)?;
    if u32::from_be_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]) != adler32(&out) {
        return Err(String::from("zlib checksum failed"));
    }
    Ok((out, used + 4))
}

#[cfg(test)]
mod tests;
