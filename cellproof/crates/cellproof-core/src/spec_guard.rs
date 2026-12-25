// SPDX-License-Identifier: Apache-2.0 OR MIT
//! Configurable `Spec-Guard` confinement, canonical `spec.lock` formatting/parsing, and
//! (under feature `signing`) detached Ed25519 / HMAC-SHA256 `SignedSpecLock` verification.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;

use crate::receipt::hex_encode;

pub const MAX_PATH_BYTES: usize = 192;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecGateError {
    EmptyPath,
    PathTooLong,
    NotAbsolute,
    BadByte,
    BadComponent,
    OutsideSpecsNamespace,
    CannotOverwriteLockDirectly,
    OperatorApprovalRequired,
    MalformedArgsJson,
    MalformedLockFile,
    InvalidSignature,
}

/// Configurable specification root (e.g. `"/data/hypha/specs"` on Cellos or `".agents/specs"`
/// on desktop/external projects).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpecRoot<'a> {
    root: &'a str,
}

impl<'a> SpecRoot<'a> {
    pub const fn new(root: &'a str) -> Self {
        Self { root }
    }

    pub const fn root(&self) -> &'a str {
        self.root
    }

    pub fn lock_path(&self) -> String {
        let base = self.root.trim_end_matches('/');
        format!("{base}/spec.lock")
    }

    /// Confine `path` strictly beneath `self.root` (refusing `..`, `.`, empty components,
    /// control bytes, backslashes, and direct writes to `spec.lock`).
    pub fn confine_spec_file<'p>(&self, path: &'p str) -> Result<&'p str, SpecGateError> {
        if path.is_empty() {
            return Err(SpecGateError::EmptyPath);
        }
        if path.len() > MAX_PATH_BYTES {
            return Err(SpecGateError::PathTooLong);
        }
        let base = self.root.trim_end_matches('/');
        let require_abs = base.starts_with('/');
        if require_abs && !path.starts_with('/') {
            return Err(SpecGateError::NotAbsolute);
        }
        if path
            .bytes()
            .any(|b| !(0x20..0x7f).contains(&b) || b == b'\\')
        {
            return Err(SpecGateError::BadByte);
        }
        let clean = path.strip_suffix('/').unwrap_or(path);
        let check_slice = clean.strip_prefix('/').unwrap_or(clean);
        if check_slice
            .split('/')
            .any(|c| c.is_empty() || c == "." || c == "..")
        {
            return Err(SpecGateError::BadComponent);
        }
        let Some(rest) = clean.strip_prefix(base) else {
            return Err(SpecGateError::OutsideSpecsNamespace);
        };
        if !rest.starts_with('/') || rest.len() <= 1 {
            return Err(SpecGateError::OutsideSpecsNamespace);
        }
        if clean == self.lock_path() {
            return Err(SpecGateError::CannotOverwriteLockDirectly);
        }
        Ok(clean)
    }

    /// Authorize a spec-pinning mutation and format its canonical `spec.lock` line
    /// (`<sha256>  <path>\n`).
    pub fn authorize_and_format_lock<'p>(
        &self,
        spec_path: &'p str,
        spec_sha256: &[u8; 32],
        operator_confirmed: bool,
    ) -> Result<(&'p str, String), SpecGateError> {
        if !operator_confirmed {
            return Err(SpecGateError::OperatorApprovalRequired);
        }
        let clean = self.confine_spec_file(spec_path)?;
        let hex_digest = hex_encode(spec_sha256);
        let lock_record = format!("{hex_digest}  {clean}\n");
        Ok((clean, lock_record))
    }
}

/// Format sorted `(path -> sha256_hex)` entries into canonical `spec.lock` body text.
pub fn format_lock_entries(entries: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    for (path, digest) in entries {
        out.push_str(digest);
        out.push_str("  ");
        out.push_str(path);
        out.push('\n');
    }
    out
}

/// Parse `<sha256>  <path>` lines from a `spec.lock` file, ignoring `#` header/comment lines
/// and blank lines.
pub fn parse_lock_entries(text: &str) -> Result<BTreeMap<String, String>, SpecGateError> {
    let mut map = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((digest, path_part)) = line.split_once("  ") else {
            return Err(SpecGateError::MalformedLockFile);
        };
        if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(SpecGateError::MalformedLockFile);
        }
        let path = path_part.trim();
        if path.is_empty() {
            return Err(SpecGateError::MalformedLockFile);
        }
        map.insert(String::from(path), digest.to_ascii_lowercase());
    }
    if map.is_empty() {
        return Err(SpecGateError::MalformedLockFile);
    }
    Ok(map)
}

#[cfg(feature = "signing")]
mod signing_impl {
    use super::*;
    use crate::receipt::hex_decode_exact;
    use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
    use hmac::{Hmac, KeyInit, Mac};
    use sha2::Sha256;

    pub const SIGNED_LOCK_HEADER: &str = "# cellproof-spec-lock-v1";
    const SIGNING_DOMAIN: &[u8] = b"cellproof-spec-lock-v1\n";

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct SignedSpecLock {
        pub entries: BTreeMap<String, String>,
        pub pubkey_ed25519: Option<[u8; 32]>,
        pub sig_ed25519: Option<[u8; 64]>,
        pub hmac_sha256: Option<[u8; 32]>,
    }

    impl SignedSpecLock {
        pub fn canonical_signing_bytes(entries: &BTreeMap<String, String>) -> alloc::vec::Vec<u8> {
            let mut msg = alloc::vec::Vec::from(SIGNING_DOMAIN);
            msg.extend_from_slice(format_lock_entries(entries).as_bytes());
            msg
        }

        pub fn sign_ed25519(entries: BTreeMap<String, String>, signing_key: &SigningKey) -> Self {
            let msg = Self::canonical_signing_bytes(&entries);
            let sig: Signature = signing_key.sign(&msg);
            let pubkey = signing_key.verifying_key().to_bytes();
            Self {
                entries,
                pubkey_ed25519: Some(pubkey),
                sig_ed25519: Some(sig.to_bytes()),
                hmac_sha256: None,
            }
        }

        pub fn verify_ed25519(&self, trusted_pubkey: &[u8; 32]) -> Result<(), SpecGateError> {
            let sig_bytes = self.sig_ed25519.ok_or(SpecGateError::InvalidSignature)?;
            if let Some(embedded) = self.pubkey_ed25519 {
                if &embedded != trusted_pubkey {
                    return Err(SpecGateError::InvalidSignature);
                }
            }
            let vk = VerifyingKey::from_bytes(trusted_pubkey)
                .map_err(|_| SpecGateError::InvalidSignature)?;
            let sig = Signature::from_bytes(&sig_bytes);
            let msg = Self::canonical_signing_bytes(&self.entries);
            vk.verify(&msg, &sig)
                .map_err(|_| SpecGateError::InvalidSignature)
        }

        pub fn sign_hmac_sha256(
            entries: BTreeMap<String, String>,
            secret: &[u8],
        ) -> Result<Self, SpecGateError> {
            let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret)
                .map_err(|_| SpecGateError::InvalidSignature)?;
            mac.update(&Self::canonical_signing_bytes(&entries));
            let tag: [u8; 32] = mac.finalize().into_bytes().into();
            Ok(Self {
                entries,
                pubkey_ed25519: None,
                sig_ed25519: None,
                hmac_sha256: Some(tag),
            })
        }

        pub fn verify_hmac_sha256(&self, secret: &[u8]) -> Result<(), SpecGateError> {
            let expected = self.hmac_sha256.ok_or(SpecGateError::InvalidSignature)?;
            let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(secret)
                .map_err(|_| SpecGateError::InvalidSignature)?;
            mac.update(&Self::canonical_signing_bytes(&self.entries));
            mac.verify_slice(&expected)
                .map_err(|_| SpecGateError::InvalidSignature)
        }

        pub fn format(&self) -> String {
            let mut out = format!("{SIGNED_LOCK_HEADER}\n");
            if let Some(pk) = self.pubkey_ed25519 {
                out.push_str(&format!("# pubkey_ed25519: {}\n", hex_encode(&pk)));
            }
            if let Some(sig) = self.sig_ed25519 {
                out.push_str(&format!("# sig_ed25519: {}\n", hex_encode(&sig)));
            }
            if let Some(tag) = self.hmac_sha256 {
                out.push_str(&format!("# hmac_sha256: {}\n", hex_encode(&tag)));
            }
            out.push_str(&format_lock_entries(&self.entries));
            out
        }

        pub fn parse(text: &str) -> Result<Self, SpecGateError> {
            let entries = parse_lock_entries(text)?;
            let mut pubkey_ed25519 = None;
            let mut sig_ed25519 = None;
            let mut hmac_sha256 = None;
            for line in text.lines() {
                let trimmed = line.trim();
                if let Some(hex) = trimmed.strip_prefix("# pubkey_ed25519:") {
                    pubkey_ed25519 = Some(
                        hex_decode_exact::<32>(hex.trim())
                            .map_err(|_| SpecGateError::MalformedLockFile)?,
                    );
                } else if let Some(hex) = trimmed.strip_prefix("# sig_ed25519:") {
                    sig_ed25519 = Some(
                        hex_decode_exact::<64>(hex.trim())
                            .map_err(|_| SpecGateError::MalformedLockFile)?,
                    );
                } else if let Some(hex) = trimmed.strip_prefix("# hmac_sha256:") {
                    hmac_sha256 = Some(
                        hex_decode_exact::<32>(hex.trim())
                            .map_err(|_| SpecGateError::MalformedLockFile)?,
                    );
                }
            }
            Ok(Self {
                entries,
                pubkey_ed25519,
                sig_ed25519,
                hmac_sha256,
            })
        }
    }
}

#[cfg(feature = "signing")]
pub use signing_impl::{SignedSpecLock, SIGNED_LOCK_HEADER};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_root_confines_both_absolute_and_relative_roots() {
        let cellos = SpecRoot::new("/data/hypha/specs");
        assert_eq!(
            cellos.confine_spec_file("/data/hypha/specs/foo.spec.toml"),
            Ok("/data/hypha/specs/foo.spec.toml")
        );
        assert_eq!(
            cellos.confine_spec_file("/data/hypha/specs/spec.lock"),
            Err(SpecGateError::CannotOverwriteLockDirectly)
        );
        assert_eq!(
            cellos.confine_spec_file("/data/hypha/specs/../src/main.rs"),
            Err(SpecGateError::BadComponent)
        );

        let desktop = SpecRoot::new(".agents/specs");
        assert_eq!(
            desktop.confine_spec_file(".agents/specs/orderbook.spec.toml"),
            Ok(".agents/specs/orderbook.spec.toml")
        );
        assert_eq!(
            desktop.confine_spec_file(".agents/specs/spec.lock"),
            Err(SpecGateError::CannotOverwriteLockDirectly)
        );
    }

    #[cfg(feature = "signing")]
    #[test]
    fn signed_spec_lock_detects_single_byte_tamper() {
        use ed25519_dalek::SigningKey;
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let mut entries = BTreeMap::new();
        entries.insert(
            String::from(".agents/specs/a.spec.toml"),
            String::from("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        );
        let signed = SignedSpecLock::sign_ed25519(entries, &sk);
        let formatted = signed.format();
        let parsed = SignedSpecLock::parse(&formatted).unwrap();
        assert!(parsed.verify_ed25519(&pk).is_ok());

        let tampered = formatted.replacen("aaaa", "baaa", 1);
        let parsed_bad = SignedSpecLock::parse(&tampered).unwrap();
        assert_eq!(
            parsed_bad.verify_ed25519(&pk),
            Err(SpecGateError::InvalidSignature)
        );
    }
}
