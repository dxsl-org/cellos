//! Object ids (SHA-1), object encoding, trees, commits and tags, and the object store:
//! loose objects are read and written here, packs a host wrote are read through
//! [`super::pack`] and never written.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;

use super::index::Entry;
use super::pack::{self, Pack};
use super::Host;
use crate::deflate;

/// Largest object read or written, so one huge file cannot exhaust the shell's heap.
pub const OBJECT_MAX: usize = 2 * 1024 * 1024;
/// Deepest delta chain followed in a pack.
const DELTA_DEPTH: u32 = 64;
/// Deepest tree nesting walked.
const TREE_DEPTH: usize = 64;

pub const MODE_DIR: u32 = 0o040_000;
pub const MODE_FILE: u32 = 0o100_644;
pub const MODE_EXEC: u32 = 0o100_755;
pub const MODE_LINK: u32 = 0o120_000;
pub const MODE_GITLINK: u32 = 0o160_000;

const HEX: &[u8; 16] = b"0123456789abcdef";

/// A SHA-1 object name.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct Oid(pub [u8; 20]);

impl Oid {
    /// The 40 hex digits.
    pub fn hex(&self) -> String {
        let mut text = String::with_capacity(40);
        for byte in self.0 {
            text.push(char::from(HEX[usize::from(byte >> 4)]));
            text.push(char::from(HEX[usize::from(byte & 15)]));
        }
        text
    }

    /// The 7-digit abbreviation git prints.
    pub fn short(&self) -> String {
        let mut text = self.hex();
        text.truncate(7);
        text
    }

    /// Exactly 40 hex digits (either case).
    pub fn from_hex(text: &str) -> Option<Oid> {
        let bytes = text.as_bytes();
        if bytes.len() != 40 {
            return None;
        }
        let mut out = [0u8; 20];
        for (slot, pair) in out.iter_mut().zip(bytes.chunks(2)) {
            *slot = hex_digit(pair[0])? << 4 | hex_digit(pair[1])?;
        }
        Some(Oid(out))
    }

    /// The first 20 bytes of `bytes`.
    pub fn from_bytes(bytes: &[u8]) -> Option<Oid> {
        let mut out = [0u8; 20];
        out.copy_from_slice(bytes.get(..20)?);
        Some(Oid(out))
    }
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// SHA-1 (FIPS 180-4) of `data`: git's object names, not a security digest here.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let whole = data.len() - data.len() % 64;
    let mut tail = Vec::with_capacity(128);
    tail.extend_from_slice(&data[whole..]);
    tail.push(0x80);
    while tail.len() % 64 != 56 {
        tail.push(0);
    }
    tail.extend_from_slice(&(data.len() as u64).wrapping_mul(8).to_be_bytes());
    let mut w = [0u32; 80];
    for block in data[..whole].chunks(64).chain(tail.chunks(64)) {
        for (slot, word) in w.iter_mut().zip(block.chunks(4)) {
            *slot = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &word) in w.iter().enumerate() {
            let (f, k) = match i / 20 {
                0 => ((b & c) | (!b & d), 0x5A82_7999),
                1 => (b ^ c ^ d, 0x6ED9_EBA1),
                2 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (slot, value) in h.iter_mut().zip([a, b, c, d, e]) {
            *slot = slot.wrapping_add(value);
        }
    }
    let mut out = [0u8; 20];
    for (chunk, value) in out.chunks_mut(4).zip(h) {
        chunk.copy_from_slice(&value.to_be_bytes());
    }
    out
}

/// The four object types.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Blob,
    Tree,
    Commit,
    Tag,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Blob => "blob",
            Kind::Tree => "tree",
            Kind::Commit => "commit",
            Kind::Tag => "tag",
        }
    }

    fn from_name(name: &[u8]) -> Option<Kind> {
        match name {
            b"blob" => Some(Kind::Blob),
            b"tree" => Some(Kind::Tree),
            b"commit" => Some(Kind::Commit),
            b"tag" => Some(Kind::Tag),
            _ => None,
        }
    }

    /// The type code of a pack entry.
    pub fn from_pack(code: u8) -> Option<Kind> {
        match code {
            1 => Some(Kind::Commit),
            2 => Some(Kind::Tree),
            3 => Some(Kind::Blob),
            4 => Some(Kind::Tag),
            _ => None,
        }
    }

    /// Packfile v2 type code for this object kind.
    pub fn pack_code(self) -> u8 {
        match self {
            Kind::Commit => 1,
            Kind::Tree => 2,
            Kind::Blob => 3,
            Kind::Tag => 4,
        }
    }
}

/// `"<kind> <len>\0" + data`, the bytes an object name hashes.
pub(super) fn encode(kind: Kind, data: &[u8]) -> Vec<u8> {
    let mut out = format!("{} {}\0", kind.name(), data.len()).into_bytes();
    out.extend_from_slice(data);
    out
}

/// The name `data` has as an object of `kind`.
pub fn hash(kind: Kind, data: &[u8]) -> Oid {
    Oid(sha1(&encode(kind, data)))
}

fn decode(mut raw: Vec<u8>) -> Result<(Kind, Vec<u8>), String> {
    let corrupt = || String::from("fatal: corrupt object header");
    let nul = raw.iter().position(|&b| b == 0).ok_or_else(corrupt)?;
    let space = raw[..nul]
        .iter()
        .position(|&b| b == b' ')
        .ok_or_else(corrupt)?;
    let kind = Kind::from_name(&raw[..space]).ok_or_else(corrupt)?;
    let len: usize = core::str::from_utf8(&raw[space + 1..nul])
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(corrupt)?;
    if raw.len() - nul - 1 != len {
        return Err(String::from("fatal: object length mismatch"));
    }
    raw.drain(..=nul);
    Ok((kind, raw))
}

// ── trees ────────────────────────────────────────────────────────────────────

/// One tree entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub mode: u32,
    pub name: String,
    pub oid: Oid,
}

/// A flattened tree: path (relative to the root, `/`-separated) to mode and blob.
pub type Snap = BTreeMap<String, (u32, Oid)>;

fn parse_octal(text: &[u8]) -> Option<u32> {
    if text.is_empty() {
        return None;
    }
    text.iter().try_fold(0u32, |acc, &c| match c {
        b'0'..=b'7' => acc.checked_mul(8)?.checked_add(u32::from(c - b'0')),
        _ => None,
    })
}

pub fn parse_tree(data: &[u8]) -> Result<Vec<TreeEntry>, String> {
    let corrupt = || String::from("fatal: corrupt tree object");
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let space = at
            + data[at..]
                .iter()
                .position(|&b| b == b' ')
                .ok_or_else(corrupt)?;
        let mode = parse_octal(&data[at..space]).ok_or_else(corrupt)?;
        let nul = space
            + data[space..]
                .iter()
                .position(|&b| b == 0)
                .ok_or_else(corrupt)?;
        let name = core::str::from_utf8(&data[space + 1..nul])
            .map_err(|_| String::from("fatal: non-UTF-8 file name in a tree"))?;
        let oid = data
            .get(nul + 1..nul + 21)
            .and_then(Oid::from_bytes)
            .ok_or_else(corrupt)?;
        out.push(TreeEntry {
            mode,
            name: name.to_string(),
            oid,
        });
        at = nul + 21;
    }
    Ok(out)
}

/// Git's tree order: names compared as bytes, a directory as if it ended in `/`.
fn tree_order(a: &TreeEntry, b: &TreeEntry) -> Ordering {
    let key = |e: &TreeEntry| {
        e.name
            .bytes()
            .chain((e.mode == MODE_DIR).then_some(b'/'))
            .collect::<Vec<u8>>()
    };
    key(a).cmp(&key(b))
}

pub fn encode_tree(entries: &mut [TreeEntry]) -> Vec<u8> {
    entries.sort_by(tree_order);
    let mut out = Vec::new();
    for entry in entries.iter() {
        out.extend(format!("{:o} {}\0", entry.mode, entry.name).bytes());
        out.extend_from_slice(&entry.oid.0);
    }
    out
}

// ── commits and tags ─────────────────────────────────────────────────────────

/// A parsed commit (extra headers such as `gpgsig` are not kept).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub tree: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
    pub committer: String,
    pub message: String,
}

impl Commit {
    /// The first line of the message.
    pub fn subject(&self) -> &str {
        self.message.lines().next().unwrap_or("")
    }
}

pub fn parse_commit(data: &[u8]) -> Result<Commit, String> {
    let text = String::from_utf8_lossy(data);
    let (head, message) = text.split_once("\n\n").unwrap_or((&text, ""));
    let mut tree = None;
    let mut parents = Vec::new();
    let mut author = String::new();
    let mut committer = String::new();
    for line in head.lines() {
        if let Some(value) = line.strip_prefix("tree ") {
            tree = Oid::from_hex(value);
        } else if let Some(value) = line.strip_prefix("parent ") {
            parents.push(
                Oid::from_hex(value).ok_or_else(|| String::from("fatal: corrupt commit parent"))?,
            );
        } else if let Some(value) = line.strip_prefix("author ") {
            author = value.to_string();
        } else if let Some(value) = line.strip_prefix("committer ") {
            committer = value.to_string();
        }
    }
    Ok(Commit {
        tree: tree.ok_or_else(|| String::from("fatal: commit without a tree"))?,
        parents,
        author,
        committer,
        message: message.to_string(),
    })
}

pub fn encode_commit(commit: &Commit) -> Vec<u8> {
    let mut text = format!("tree {}\n", commit.tree.hex());
    for parent in &commit.parents {
        text.push_str(&format!("parent {}\n", parent.hex()));
    }
    text.push_str(&format!(
        "author {}\ncommitter {}\n\n{}",
        commit.author, commit.committer, commit.message
    ));
    text.into_bytes()
}

/// The `object` a tag points at.
pub fn tag_target(data: &[u8]) -> Option<Oid> {
    let line = data.split(|&b| b == b'\n').next()?;
    Oid::from_hex(core::str::from_utf8(line.strip_prefix(b"object ")?).ok()?)
}

/// `Name <email> SECONDS TZ` split into its parts (0 and `+0000` when malformed).
pub fn parse_sig(sig: &str) -> (&str, i64, &str) {
    let mut parts = sig.rsplitn(3, ' ');
    let (tz, secs, who) = (parts.next(), parts.next(), parts.next());
    match (who, secs.and_then(|s| s.parse().ok()), tz) {
        (Some(who), Some(secs), Some(tz)) => (who, secs, tz),
        _ => (sig, 0, "+0000"),
    }
}

// ── the store ────────────────────────────────────────────────────────────────

/// Loose objects under `.git/objects` plus the packs in `.git/objects/pack`.
pub struct Store {
    dir: String,
    packs: Option<Vec<Pack>>,
}

impl Store {
    pub fn new(git_dir: &str) -> Store {
        Store {
            dir: format!("{git_dir}/objects"),
            packs: None,
        }
    }

    /// Directory holding `.pack` and `.idx` files.
    pub fn pack_dir(&self) -> String {
        format!("{}/pack", self.dir)
    }

    /// Drop the cached pack list so newly written `.pack`/`.idx` files are visible.
    pub fn reload_packs(&mut self) {
        self.packs = None;
    }

    fn loose(&self, oid: &Oid) -> String {
        let hex = oid.hex();
        format!("{}/{}/{}", self.dir, &hex[..2], &hex[2..])
    }

    fn packs(&mut self, host: &mut dyn Host) -> Result<&[Pack], String> {
        if self.packs.is_none() {
            let dir = format!("{}/pack", self.dir);
            let mut packs = Vec::new();
            for (name, _) in host.list(&dir).unwrap_or_default() {
                if let Some(stem) = name.strip_suffix(".idx") {
                    let idx = format!("{dir}/{name}");
                    packs.push(Pack::load(host, &idx, &format!("{dir}/{stem}.pack"))?);
                }
            }
            self.packs = Some(packs);
        }
        Ok(self.packs.as_deref().unwrap_or(&[]))
    }

    /// Type and content of `oid`.
    pub fn read(&mut self, host: &mut dyn Host, oid: &Oid) -> Result<(Kind, Vec<u8>), String> {
        self.read_depth(host, oid, 0)
    }

    fn read_depth(
        &mut self,
        host: &mut dyn Host,
        oid: &Oid,
        depth: u32,
    ) -> Result<(Kind, Vec<u8>), String> {
        if let Some(raw) = host.read(&self.loose(oid), OBJECT_MAX + OBJECT_MAX / 8 + 64)? {
            let (bytes, _) = deflate::unzlib(&raw, OBJECT_MAX + 64)
                .map_err(|why| format!("fatal: object {}: {why}", oid.hex()))?;
            return decode(bytes);
        }
        let found = self
            .packs(host)?
            .iter()
            .enumerate()
            .find_map(|(i, p)| p.find(oid).map(|offset| (i, offset)));
        match found {
            Some((pack, offset)) => self.read_packed(host, pack, offset, depth),
            None => Err(format!("fatal: object {} not found", oid.hex())),
        }
    }

    fn read_packed(
        &mut self,
        host: &mut dyn Host,
        pack: usize,
        offset: u64,
        depth: u32,
    ) -> Result<(Kind, Vec<u8>), String> {
        if depth > DELTA_DEPTH {
            return Err(String::from("fatal: pack delta chain too deep"));
        }
        let (head, data) = {
            let packs = self.packs(host)?;
            packs[pack].entry(host, offset)?
        };
        let (kind, base) = match head {
            pack::Head::Base(kind) => return Ok((kind, data)),
            pack::Head::Ofs(base) => self.read_packed(host, pack, base, depth + 1)?,
            pack::Head::Ref(base) => self.read_depth(host, &base, depth + 1)?,
        };
        Ok((kind, pack::apply_delta(&base, &data)?))
    }

    /// Whether `oid` is stored (loose or packed).
    pub fn contains(&mut self, host: &mut dyn Host, oid: &Oid) -> Result<bool, String> {
        if host.stat(&self.loose(oid)).is_some() {
            return Ok(true);
        }
        Ok(self.packs(host)?.iter().any(|p| p.find(oid).is_some()))
    }

    /// Objects reachable from `tips` that are not reachable from `haves`.
    pub fn reachable_missing(
        &mut self,
        host: &mut dyn Host,
        tips: &[Oid],
        haves: &[Oid],
    ) -> Result<Vec<Oid>, String> {
        let mut known_commits = BTreeSet::new();
        let mut known_objects = BTreeSet::new();
        let mut have_stack = Vec::new();
        for &have in haves {
            if self.contains(host, &have)? {
                have_stack.push(have);
            }
        }
        while let Some(oid) = have_stack.pop() {
            if !known_objects.insert(oid) {
                continue;
            }
            let (kind, data) = self.read(host, &oid)?;
            match kind {
                Kind::Tag => {
                    if let Some(target) = tag_target(&data) {
                        if self.contains(host, &target)? {
                            have_stack.push(target);
                        }
                    }
                }
                Kind::Commit => {
                    if known_commits.len() < super::cmd::HISTORY_MAX && known_commits.insert(oid) {
                        let commit = parse_commit(&data)?;
                        self.mark_tree_known(host, commit.tree, &mut known_objects, 0)?;
                        for parent in commit.parents {
                            if !known_commits.contains(&parent) && self.contains(host, &parent)? {
                                have_stack.push(parent);
                            }
                        }
                    }
                }
                Kind::Tree => {
                    self.mark_tree_known(host, oid, &mut known_objects, 0)?;
                }
                Kind::Blob => {}
            }
        }

        let mut emitted = BTreeSet::new();
        let mut out = Vec::new();
        let mut work: Vec<Oid> = tips.to_vec();
        while let Some(oid) = work.pop() {
            if known_objects.contains(&oid) || !emitted.insert(oid) {
                continue;
            }
            let (kind, data) = self.read(host, &oid)?;
            out.push(oid);
            match kind {
                Kind::Tag => {
                    if let Some(target) = tag_target(&data) {
                        work.push(target);
                    }
                }
                Kind::Commit => {
                    let commit = parse_commit(&data)?;
                    work.push(commit.tree);
                    for parent in commit.parents {
                        if !known_commits.contains(&parent) && !known_objects.contains(&parent) {
                            work.push(parent);
                        }
                    }
                }
                Kind::Tree => {
                    for entry in parse_tree(&data)? {
                        if entry.mode == MODE_GITLINK {
                            continue;
                        }
                        if !known_objects.contains(&entry.oid) && !emitted.contains(&entry.oid) {
                            work.push(entry.oid);
                        }
                    }
                }
                Kind::Blob => {}
            }
        }
        Ok(out)
    }

    fn mark_tree_known(
        &mut self,
        host: &mut dyn Host,
        tree: Oid,
        known: &mut BTreeSet<Oid>,
        depth: usize,
    ) -> Result<(), String> {
        if depth > TREE_DEPTH {
            return Err(String::from("fatal: tree nested too deeply"));
        }
        if !known.insert(tree) {
            return Ok(());
        }
        let (kind, data) = self.read(host, &tree)?;
        if kind != Kind::Tree {
            return Ok(());
        }
        for entry in parse_tree(&data)? {
            if entry.mode == MODE_GITLINK {
                continue;
            }
            if entry.mode == MODE_DIR {
                self.mark_tree_known(host, entry.oid, known, depth + 1)?;
            } else {
                known.insert(entry.oid);
            }
        }
        Ok(())
    }

    /// Store `data` as a loose object of `kind` (nothing when it is already stored).
    pub fn write(&mut self, host: &mut dyn Host, kind: Kind, data: &[u8]) -> Result<Oid, String> {
        if data.len() > OBJECT_MAX {
            return Err(format!(
                "fatal: object larger than {OBJECT_MAX} bytes is not supported"
            ));
        }
        let raw = encode(kind, data);
        let oid = Oid(sha1(&raw));
        if self.contains(host, &oid)? {
            return Ok(oid);
        }
        let path = self.loose(&oid);
        let dir = &path[..path.len() - 39];
        if host.stat(dir).is_none() && !host.mkdir(dir) {
            return Err(format!("fatal: cannot create {dir}"));
        }
        host.write(&path, &deflate::zlib(&raw))?;
        Ok(oid)
    }

    /// The one object whose name starts with the lowercase hex `prefix` (4..40 digits).
    pub fn expand(&mut self, host: &mut dyn Host, prefix: &str) -> Result<Option<Oid>, String> {
        let mut hits = Vec::new();
        let dir = format!("{}/{}", self.dir, &prefix[..2]);
        for (name, _) in host.list(&dir).unwrap_or_default() {
            let full = format!("{}{name}", &prefix[..2]);
            if full.starts_with(prefix) {
                hits.extend(Oid::from_hex(&full));
            }
        }
        for pack in self.packs(host)? {
            hits.extend(pack.oids().iter().filter(|o| o.hex().starts_with(prefix)));
        }
        hits.sort();
        hits.dedup();
        match hits.as_slice() {
            [] => Ok(None),
            [one] => Ok(Some(*one)),
            _ => Err(format!("error: short object ID {prefix} is ambiguous")),
        }
    }

    /// Every blob of the tree `tree`, by path under `prefix`.
    pub fn flatten(&mut self, host: &mut dyn Host, tree: &Oid) -> Result<Snap, String> {
        let mut out = Snap::new();
        self.flatten_into(host, tree, "", &mut out, 0)?;
        Ok(out)
    }

    fn flatten_into(
        &mut self,
        host: &mut dyn Host,
        tree: &Oid,
        prefix: &str,
        out: &mut Snap,
        depth: usize,
    ) -> Result<(), String> {
        if depth > TREE_DEPTH {
            return Err(String::from("fatal: tree nested too deeply"));
        }
        let (kind, data) = self.read(host, tree)?;
        if kind != Kind::Tree {
            return Err(format!("fatal: {} is not a tree", tree.hex()));
        }
        for entry in parse_tree(&data)? {
            let path = if prefix.is_empty() {
                entry.name
            } else {
                format!("{prefix}/{}", entry.name)
            };
            if entry.mode == MODE_DIR {
                self.flatten_into(host, &entry.oid, &path, out, depth + 1)?;
            } else {
                out.insert(path, (entry.mode, entry.oid));
            }
        }
        Ok(())
    }

    /// Write the trees of the (path-sorted, stage 0) `entries`; returns the root tree.
    pub fn write_tree(&mut self, host: &mut dyn Host, entries: &[Entry]) -> Result<Oid, String> {
        let items: Vec<(&str, u32, Oid)> = entries
            .iter()
            .map(|e| (e.path.as_str(), e.mode, e.oid))
            .collect();
        self.write_level(host, &items)
    }

    /// Write the trees of a flattened [`Snap`]; returns the root tree.
    pub fn write_snap(&mut self, host: &mut dyn Host, snap: &Snap) -> Result<Oid, String> {
        let items: Vec<(&str, u32, Oid)> = snap
            .iter()
            .map(|(path, &(mode, oid))| (path.as_str(), mode, oid))
            .collect();
        self.write_level(host, &items)
    }

    fn write_level(
        &mut self,
        host: &mut dyn Host,
        items: &[(&str, u32, Oid)],
    ) -> Result<Oid, String> {
        let mut entries = Vec::new();
        let mut i = 0;
        while i < items.len() {
            let (path, mode, oid) = items[i];
            match path.split_once('/') {
                Some((dir, _)) => {
                    // Paths sharing `dir/` are contiguous in byte order.
                    let mut sub = Vec::new();
                    while let Some(&(path, mode, oid)) = items.get(i) {
                        match path.split_once('/') {
                            Some((d, rest)) if d == dir => sub.push((rest, mode, oid)),
                            _ => break,
                        }
                        i += 1;
                    }
                    let tree = self.write_level(host, &sub)?;
                    entries.push(TreeEntry {
                        mode: MODE_DIR,
                        name: dir.to_string(),
                        oid: tree,
                    });
                }
                None => {
                    entries.push(TreeEntry {
                        mode,
                        name: path.to_string(),
                        oid,
                    });
                    i += 1;
                }
            }
        }
        let data = encode_tree(&mut entries);
        self.write(host, Kind::Tree, &data)
    }
}
