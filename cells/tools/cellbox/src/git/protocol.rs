//! Git pack wire protocol v1: pkt-line framing, ref advertisement parsing,
//! `git-upload-pack` (clone/fetch) and `git-receive-pack` (push) request/response codecs.
//!
//! Pure `no_std + alloc`, transport-agnostic (shared by Smart HTTP/HTTPS, SSH, `git://`,
//! and local repository transports).

#![cfg_attr(feature = "shell_test", allow(dead_code))]

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::object::Oid;
use super::pack::PACK_WIRE_MAX;

/// The 40-zero object id used for unborn/deleted refs and empty-repo capabilities.
pub const ZERO_OID: Oid = Oid([0u8; 20]);
/// Flush packet (`0000`).
pub const PKT_FLUSH: &[u8] = b"0000";
/// Maximum payload bytes of one pkt-line (65520 - 4).
pub const PKT_MAX_PAYLOAD: usize = 65_516;
/// Maximum `have` commits sent in one stateless/single-round negotiation.
pub const MAX_HAVES: usize = 128;

/// Encode `payload` as one Git pkt-line (`4-hex-len` + payload).
pub fn pkt_bytes(payload: &[u8]) -> Vec<u8> {
    let total = payload.len() + 4;
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(format!("{total:04x}").as_bytes());
    out.extend_from_slice(payload);
    out
}

/// Encode a UTF-8 string as one pkt-line.
pub fn pkt_str(s: &str) -> Vec<u8> {
    pkt_bytes(s.as_bytes())
}

/// One decoded pkt-line from a byte slice.
#[derive(Debug, PartialEq, Eq)]
pub enum Pkt<'a> {
    Flush,
    Delim,
    Data(&'a [u8]),
}

/// Cursor decoding pkt-lines from a contiguous byte slice.
pub struct PktSlice<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> PktSlice<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.pos..]
    }

    pub fn next(&mut self) -> Result<Option<Pkt<'a>>, String> {
        if self.pos >= self.data.len() {
            return Ok(None);
        }
        let header = self
            .data
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| String::from("fatal: truncated pkt-line header"))?;
        let len = parse_pkt_len(header)?;
        self.pos += 4;
        match len {
            0 => Ok(Some(Pkt::Flush)),
            1..=3 => Ok(Some(Pkt::Delim)),
            n => {
                let payload_len = n - 4;
                let payload = self
                    .data
                    .get(self.pos..self.pos + payload_len)
                    .ok_or_else(|| String::from("fatal: truncated pkt-line payload"))?;
                self.pos += payload_len;
                Ok(Some(Pkt::Data(payload)))
            }
        }
    }
}

/// Parse a 4-hex-digit pkt-line length.
pub fn parse_pkt_len(header: &[u8]) -> Result<usize, String> {
    if header.len() != 4 {
        return Err(String::from("fatal: invalid pkt-line header"));
    }
    let s = core::str::from_utf8(header)
        .map_err(|_| String::from("fatal: non-UTF-8 pkt-line length"))?;
    let len = usize::from_str_radix(s, 16)
        .map_err(|_| format!("fatal: invalid pkt-line length '{s}'"))?;
    if len > PKT_MAX_PAYLOAD + 4 {
        return Err(format!("fatal: oversized pkt-line ({len} bytes)"));
    }
    Ok(len)
}

/// Check whether `buf` contains a complete ref advertisement (handling optional
/// Smart HTTP `# service=...` + flush prefix, followed by ref lines ending in `0000`).
/// Returns `Some(end_offset)` when complete.
pub fn advertisement_end(buf: &[u8]) -> Result<Option<usize>, String> {
    let mut cur = 0usize;
    let mut skipped_service = false;
    loop {
        if cur + 4 > buf.len() {
            return Ok(None);
        }
        let len = parse_pkt_len(&buf[cur..cur + 4])?;
        if len == 0 {
            cur += 4;
            if skipped_service {
                skipped_service = false;
                continue;
            }
            return Ok(Some(cur));
        }
        if len < 4 {
            cur += 4;
            continue;
        }
        if cur + len > buf.len() {
            return Ok(None);
        }
        let payload = &buf[cur + 4..cur + len];
        if cur == 0 && payload.starts_with(b"# service=") {
            skipped_service = true;
        }
        cur += len;
    }
}

/// Parsed ref advertisement from `git-upload-pack` or `git-receive-pack`.
#[derive(Debug, Clone, Default)]
pub struct RemoteAd {
    /// Advertised refs in server order (`HEAD`, `refs/heads/...`, `refs/tags/...`).
    pub refs: Vec<(String, Oid)>,
    /// Peeled tag targets (`refs/tags/v1^{}` -> commit OID).
    #[allow(dead_code)]
    pub peeled: BTreeMap<String, Oid>,
    /// Server capabilities advertised after `\0` on the first line.
    pub caps: Vec<String>,
    /// Symbolic `HEAD` target when advertised via `symref=HEAD:refs/heads/...`.
    pub head_symref: Option<String>,
}

impl RemoteAd {
    pub fn has_cap(&self, name: &str) -> bool {
        self.caps
            .iter()
            .any(|c| c == name || c.starts_with(&format!("{name}=")))
    }

    pub fn ref_oid(&self, name: &str) -> Option<Oid> {
        self.refs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, oid)| *oid)
    }

    /// Infer the default branch name (`main`, `master`, etc.) from `symref=HEAD:...`
    /// or by matching the `HEAD` OID against `refs/heads/*`.
    pub fn default_branch(&self) -> Option<String> {
        if let Some(target) = &self.head_symref {
            if let Some(branch) = target.strip_prefix("refs/heads/") {
                return Some(branch.to_string());
            }
        }
        if let Some(head_oid) = self.ref_oid("HEAD") {
            for preferred in ["refs/heads/main", "refs/heads/master"] {
                if self.ref_oid(preferred) == Some(head_oid) {
                    return preferred.strip_prefix("refs/heads/").map(String::from);
                }
            }
            for (name, oid) in &self.refs {
                if *oid == head_oid {
                    if let Some(branch) = name.strip_prefix("refs/heads/") {
                        return Some(branch.to_string());
                    }
                }
            }
        }
        for preferred in ["refs/heads/main", "refs/heads/master"] {
            if self.ref_oid(preferred).is_some() {
                return preferred.strip_prefix("refs/heads/").map(String::from);
            }
        }
        self.refs
            .iter()
            .find_map(|(n, _)| n.strip_prefix("refs/heads/").map(String::from))
    }
}

/// Parse a Git v1 ref advertisement (Smart HTTP with `# service=...`, SSH, or `git://`).
pub fn parse_advertisement(data: &[u8]) -> Result<RemoteAd, String> {
    let mut reader = PktSlice::new(data);
    let mut ad = RemoteAd::default();

    // Smart HTTP responses begin with `# service=git-...\n` followed by a flush packet.
    let first_pkt = match reader.next()? {
        None | Some(Pkt::Flush) => return Ok(ad),
        Some(Pkt::Delim) => None,
        Some(Pkt::Data(payload)) if payload.starts_with(b"# service=") => match reader.next()? {
            Some(Pkt::Flush) => None,
            _ => {
                return Err(String::from(
                    "fatal: expected flush packet after Smart HTTP service header",
                ));
            }
        },
        Some(Pkt::Data(payload)) => Some(payload),
    };

    let mut is_first = true;
    let mut pending = first_pkt;
    loop {
        let payload = match pending.take() {
            Some(p) => p,
            None => match reader.next()? {
                None | Some(Pkt::Flush) => break,
                Some(Pkt::Delim) => continue,
                Some(Pkt::Data(p)) => p,
            },
        };
        if let Some(err) = payload.strip_prefix(b"ERR ") {
            let msg = String::from_utf8_lossy(err).trim().to_string();
            return Err(format!("fatal: remote error: {msg}"));
        }
        let (ref_bytes, cap_bytes) = if is_first {
            is_first = false;
            match payload.iter().position(|&b| b == 0) {
                Some(nul) => (&payload[..nul], Some(&payload[nul + 1..])),
                None => (payload, None),
            }
        } else {
            (payload, None)
        };
        if let Some(caps) = cap_bytes {
            let text = String::from_utf8_lossy(caps);
            for cap in text.split_whitespace() {
                if let Some(sym) = cap.strip_prefix("symref=HEAD:") {
                    ad.head_symref = Some(sym.to_string());
                }
                ad.caps.push(cap.to_string());
            }
        }
        let line = String::from_utf8_lossy(ref_bytes);
        let line = line.trim_end_matches(['\r', '\n']);
        let Some((hex, refname)) = line.split_once(' ') else {
            continue;
        };
        let oid = Oid::from_hex(hex)
            .ok_or_else(|| format!("fatal: invalid object id '{hex}' in remote advertisement"))?;
        if oid == ZERO_OID && refname == "capabilities^{}" {
            continue;
        }
        if let Some(base) = refname.strip_suffix("^{}") {
            ad.peeled.insert(base.to_string(), oid);
        } else {
            ad.refs.push((refname.to_string(), oid));
        }
    }
    Ok(ad)
}

/// Select capabilities for `git-upload-pack` and whether sideband demuxing is active.
pub fn negotiate_upload_caps(ad: &RemoteAd) -> (Vec<&'static str>, bool) {
    let mut caps = Vec::new();
    let sideband = if ad.has_cap("side-band-64k") {
        caps.push("side-band-64k");
        true
    } else if ad.has_cap("side-band") {
        caps.push("side-band");
        true
    } else {
        false
    };
    if ad.has_cap("ofs-delta") {
        caps.push("ofs-delta");
    }
    if ad.has_cap("agent") {
        caps.push("agent=git/2.43.0.cellos");
    }
    (caps, sideband)
}

/// Build one single-round `git-upload-pack` request (`want ...`, `0000`, `have ...`, `done\n`).
/// Returns `(request_bytes, sideband_enabled)`.
pub fn build_upload_request(ad: &RemoteAd, wants: &[Oid], haves: &[Oid]) -> (Vec<u8>, bool) {
    let (caps, sideband) = negotiate_upload_caps(ad);
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut first = true;
    for &want in wants {
        if want == ZERO_OID || !seen.insert(want) {
            continue;
        }
        if first {
            first = false;
            if caps.is_empty() {
                out.extend_from_slice(&pkt_str(&format!("want {}\n", want.hex())));
            } else {
                out.extend_from_slice(&pkt_str(&format!(
                    "want {} {}\n",
                    want.hex(),
                    caps.join(" ")
                )));
            }
        } else {
            out.extend_from_slice(&pkt_str(&format!("want {}\n", want.hex())));
        }
    }
    out.extend_from_slice(PKT_FLUSH);
    let mut seen_haves = BTreeSet::new();
    for &have in haves.iter().take(MAX_HAVES) {
        if have != ZERO_OID && seen_haves.insert(have) {
            out.extend_from_slice(&pkt_str(&format!("have {}\n", have.hex())));
        }
    }
    out.extend_from_slice(&pkt_str("done\n"));
    (out, sideband)
}

/// Extract the raw `PACK` v2 bytes from a `git-upload-pack` response.
pub fn parse_upload_response(
    data: &[u8],
    sideband: bool,
    mut progress: impl FnMut(&str),
) -> Result<Vec<u8>, String> {
    let mut reader = PktSlice::new(data);
    let mut pack = Vec::new();
    loop {
        if !sideband && reader.rest().starts_with(b"PACK") {
            let raw = reader.rest();
            if raw.len() > PACK_WIRE_MAX {
                return Err(format!(
                    "fatal: incoming pack ({} bytes) exceeds limit ({PACK_WIRE_MAX} bytes)",
                    raw.len()
                ));
            }
            pack.extend_from_slice(raw);
            return Ok(pack);
        }
        match reader.next()? {
            None => break,
            Some(Pkt::Flush) => {
                if !pack.is_empty() {
                    break;
                }
            }
            Some(Pkt::Delim) => {}
            Some(Pkt::Data(pkt)) => {
                if pkt.is_empty() {
                    continue;
                }
                if let Some(err) = pkt.strip_prefix(b"ERR ") {
                    let msg = String::from_utf8_lossy(err).trim().to_string();
                    return Err(format!("fatal: remote error: {msg}"));
                }
                if pkt.starts_with(b"NAK") || pkt.starts_with(b"ACK ") {
                    continue;
                }
                if sideband {
                    match pkt[0] {
                        1 => {
                            let chunk = &pkt[1..];
                            if pack.len().saturating_add(chunk.len()) > PACK_WIRE_MAX {
                                return Err(format!(
                                    "fatal: incoming pack exceeds limit ({PACK_WIRE_MAX} bytes)"
                                ));
                            }
                            pack.extend_from_slice(chunk);
                        }
                        2 => {
                            let text = String::from_utf8_lossy(&pkt[1..]);
                            for line in text.split(['\r', '\n']) {
                                let line = line.trim();
                                if !line.is_empty() {
                                    progress(line);
                                }
                            }
                        }
                        3 => {
                            let msg = String::from_utf8_lossy(&pkt[1..]).trim().to_string();
                            return Err(format!("fatal: remote error: {msg}"));
                        }
                        band => {
                            return Err(format!("fatal: invalid sideband channel {band}"));
                        }
                    }
                }
            }
        }
    }
    if pack.is_empty() {
        return Err(String::from("fatal: remote did not send a packfile"));
    }
    Ok(pack)
}

/// One ref update command for `git-receive-pack`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefUpdate {
    pub old: Oid,
    pub new: Oid,
    pub refname: String,
}

/// Build a `git-receive-pack` request (command lines, `0000`, and optional `PACK` v2).
/// Returns `(request_bytes, sideband_enabled)`.
pub fn build_receive_request(
    ad: &RemoteAd,
    updates: &[RefUpdate],
    pack: Option<&[u8]>,
) -> Result<(Vec<u8>, bool), String> {
    if updates.is_empty() {
        return Err(String::from("fatal: no ref updates to push"));
    }
    let has_delete = updates.iter().any(|u| u.new == ZERO_OID);
    if has_delete && !ad.has_cap("delete-refs") {
        return Err(String::from("fatal: remote does not support deleting refs"));
    }
    let mut caps = Vec::new();
    if ad.has_cap("report-status") {
        caps.push("report-status");
    }
    let sideband = if ad.has_cap("side-band-64k") {
        caps.push("side-band-64k");
        true
    } else if ad.has_cap("side-band") {
        caps.push("side-band");
        true
    } else {
        false
    };
    if ad.has_cap("ofs-delta") {
        caps.push("ofs-delta");
    }
    if ad.has_cap("agent") {
        caps.push("agent=git/2.43.0.cellos");
    }

    let mut out = Vec::new();
    for (i, u) in updates.iter().enumerate() {
        if i == 0 {
            let line = if caps.is_empty() {
                format!("{} {} {}\n", u.old.hex(), u.new.hex(), u.refname)
            } else {
                format!(
                    "{} {} {}\0{}\n",
                    u.old.hex(),
                    u.new.hex(),
                    u.refname,
                    caps.join(" ")
                )
            };
            out.extend_from_slice(&pkt_str(&line));
        } else {
            out.extend_from_slice(&pkt_str(&format!(
                "{} {} {}\n",
                u.old.hex(),
                u.new.hex(),
                u.refname
            )));
        }
    }
    out.extend_from_slice(PKT_FLUSH);

    let needs_pack = updates.iter().any(|u| u.new != ZERO_OID);
    if needs_pack {
        let pack = pack.ok_or_else(|| String::from("fatal: missing packfile for push"))?;
        out.extend_from_slice(pack);
    }
    Ok((out, sideband))
}

/// Parse a `git-receive-pack` status report.
/// Returns `Vec<(refname, Option<failure_reason>)>` where `None` means `ok <refname>`.
pub fn parse_receive_response(
    data: &[u8],
    sideband: bool,
    mut progress: impl FnMut(&str),
) -> Result<Vec<(String, Option<String>)>, String> {
    let status_buf: Vec<u8>;
    let status_slice: &[u8] = if sideband {
        let mut reader = PktSlice::new(data);
        let mut inner = Vec::new();
        while let Some(pkt) = reader.next()? {
            match pkt {
                Pkt::Flush => break,
                Pkt::Delim => {}
                Pkt::Data([]) => {}
                Pkt::Data(d) => match d[0] {
                    1 => inner.extend_from_slice(&d[1..]),
                    2 => {
                        let text = String::from_utf8_lossy(&d[1..]);
                        for line in text.split(['\r', '\n']) {
                            let line = line.trim();
                            if !line.is_empty() {
                                progress(line);
                            }
                        }
                    }
                    3 => {
                        let msg = String::from_utf8_lossy(&d[1..]).trim().to_string();
                        return Err(format!("fatal: remote error: {msg}"));
                    }
                    _ => {
                        if let Some(err) = d.strip_prefix(b"ERR ") {
                            let msg = String::from_utf8_lossy(err).trim().to_string();
                            return Err(format!("fatal: remote error: {msg}"));
                        }
                    }
                },
            }
        }
        status_buf = inner;
        &status_buf
    } else {
        data
    };

    let mut reader = PktSlice::new(status_slice);
    let mut results = Vec::new();
    while let Some(pkt) = reader.next()? {
        match pkt {
            Pkt::Flush => break,
            Pkt::Delim => {}
            Pkt::Data(d) => {
                let line = String::from_utf8_lossy(d);
                let line = line.trim_end_matches(['\r', '\n']);
                if let Some(status) = line.strip_prefix("unpack ") {
                    if status != "ok" {
                        return Err(format!("error: remote unpack failed: {status}"));
                    }
                } else if let Some(refname) = line.strip_prefix("ok ") {
                    results.push((refname.to_string(), None));
                } else if let Some(rest) = line.strip_prefix("ng ") {
                    let (refname, reason) = rest.split_once(' ').unwrap_or((rest, "rejected"));
                    results.push((refname.to_string(), Some(reason.to_string())));
                } else if let Some(err) = line.strip_prefix("ERR ") {
                    return Err(format!("fatal: remote error: {err}"));
                }
            }
        }
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parses_smart_http_and_empty_advertisements() {
        let oid = Oid::from_hex("0123456789abcdef0123456789abcdef01234567").unwrap();
        let mut raw = pkt_str("# service=git-upload-pack\n");
        raw.extend_from_slice(PKT_FLUSH);
        raw.extend_from_slice(&pkt_str(&format!(
            "{} HEAD\0multi_ack side-band-64k ofs-delta symref=HEAD:refs/heads/main\n",
            oid.hex()
        )));
        raw.extend_from_slice(&pkt_str(&format!("{} refs/heads/main\n", oid.hex())));
        raw.extend_from_slice(&pkt_str(&format!("{} refs/tags/v1\n", oid.hex())));
        raw.extend_from_slice(&pkt_str(&format!("{} refs/tags/v1^{{}}\n", oid.hex())));
        raw.extend_from_slice(PKT_FLUSH);

        assert_eq!(advertisement_end(&raw).unwrap(), Some(raw.len()));
        let ad = parse_advertisement(&raw).unwrap();
        assert_eq!(ad.default_branch().as_deref(), Some("main"));
        assert!(ad.has_cap("side-band-64k"));
        assert!(ad.has_cap("ofs-delta"));
        assert_eq!(ad.refs.len(), 3);
        assert_eq!(ad.peeled.get("refs/tags/v1"), Some(&oid));

        // Empty repository with capabilities^{}
        let mut empty = pkt_str(&format!(
            "{} capabilities^{{}}\0report-status delete-refs side-band-64k\n",
            ZERO_OID.hex()
        ));
        empty.extend_from_slice(PKT_FLUSH);
        let ad_empty = parse_advertisement(&empty).unwrap();
        assert!(ad_empty.refs.is_empty());
        assert!(ad_empty.has_cap("delete-refs"));
    }

    #[test]
    fn upload_and_receive_sideband_roundtrip() {
        let oid = Oid::from_hex("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap();
        let ad = RemoteAd {
            refs: vec![(String::from("refs/heads/main"), oid)],
            peeled: BTreeMap::new(),
            caps: vec![
                String::from("side-band-64k"),
                String::from("ofs-delta"),
                String::from("report-status"),
                String::from("delete-refs"),
            ],
            head_symref: Some(String::from("refs/heads/main")),
        };
        let (req, sb) = build_upload_request(&ad, &[oid, oid], &[]);
        assert!(sb);
        assert!(req.ends_with(&pkt_str("done\n")));

        let mut resp = pkt_str("NAK\n");
        let mut prog = vec![2u8];
        prog.extend_from_slice(b"Counting objects: 3, done.\n");
        resp.extend_from_slice(&pkt_bytes(&prog));
        let mut data = vec![1u8];
        data.extend_from_slice(b"PACKtest");
        resp.extend_from_slice(&pkt_bytes(&data));
        resp.extend_from_slice(PKT_FLUSH);
        let mut msgs = Vec::new();
        let pack = parse_upload_response(&resp, true, |m| msgs.push(String::from(m))).unwrap();
        assert_eq!(pack, b"PACKtest");
        assert_eq!(msgs, vec![String::from("Counting objects: 3, done.")]);

        let mut inner = pkt_str("unpack ok\n");
        inner.extend_from_slice(&pkt_str("ok refs/heads/main\n"));
        inner.extend_from_slice(PKT_FLUSH);
        let mut sb_resp = vec![1u8];
        sb_resp.extend_from_slice(&inner);
        let mut outer = pkt_bytes(&sb_resp);
        outer.extend_from_slice(PKT_FLUSH);
        let statuses = parse_receive_response(&outer, true, |_| {}).unwrap();
        assert_eq!(statuses, vec![(String::from("refs/heads/main"), None)]);
    }
}
