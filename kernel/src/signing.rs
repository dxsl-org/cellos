//! Cell binary signing — Ed25519 signature verification for spawned cell ELFs.
//!
//! The kernel holds only a public key (fleet trust anchor). Cell binaries are
//! signed offline with the corresponding private key and carry the 64-byte
//! signature in an `__ViCell_sig` ELF section.
//!
//! Canonical signed payload: every byte of the final ELF container except the
//! 64 signature bytes themselves. The signature section header remains covered,
//! so section names, offsets, types, flags, links, relocation metadata, ELF
//! headers, program headers, and all load-affecting payload bytes are immutable.
//! The signer first adds a zero-filled signature section, signs that stable
//! container, then replaces only those excluded bytes.
//!
//! Verify-only: the kernel never signs (private key lives offline).

/// Dev Ed25519 **public** key — derived from the fixed dev seed in
/// `scripts/sign-cell.py` (seed `[0x43]*32`, reproducible; never shipped in release).
#[cfg(all(feature = "dev-signing-key", feature = "release-signing-key"))]
compile_error!("dev-signing-key and release-signing-key are mutually exclusive");

// `signing-required` without an anchor would compile the zero placeholder below:
// every signed cell fails verification while unsigned cells still reach Tier 2,
// the inverse of what the posture names. Refuse that build outright.
#[cfg(all(
    feature = "signing-required",
    not(any(
        feature = "dev-signing-key",
        feature = "release-signing-key",
        feature = "phase02-terminal-profile"
    ))
))]
compile_error!(
    "signing-required needs a cell trust anchor: enable release-signing-key \
     (e.g. --features release-posture), dev-signing-key, or phase02-terminal-profile"
);

#[cfg(all(feature = "dev-signing-key", not(feature = "phase02-terminal-profile")))]
const DEV_CELL_SIGNER_PUBKEY: [u8; 32] = [
    0x22, 0xfc, 0x29, 0x77, 0x92, 0xf0, 0xb6, 0xff, 0xc0, 0xbf, 0xcf, 0xdb, 0x7e, 0xdb, 0x0c, 0x0a,
    0xa1, 0x4e, 0x02, 0x5a, 0x36, 0x5e, 0xc0, 0xe3, 0x42, 0xe8, 0x6e, 0x38, 0x29, 0xcb, 0x74, 0xb6,
];

/// Fleet cell-signing trust anchor.
/// - `dev-signing-key` → the reproducible dev (test) key above; test images only.
/// - `release-signing-key` → the provisioned release key (build.rs copies the file named by
///   `CELLOS_RELEASE_CELL_PUBLIC_KEY`; the private key is a CI secret).
/// - neither → a zero placeholder that fails every verify; only reachable without
///   `signing-required` (the build refuses that combination above).
#[cfg(all(feature = "dev-signing-key", not(feature = "phase02-terminal-profile")))]
const CELL_SIGNER_PUBKEY: [u8; 32] = DEV_CELL_SIGNER_PUBKEY;

#[cfg(all(
    feature = "release-signing-key",
    not(feature = "phase02-terminal-profile")
))]
const CELL_SIGNER_PUBKEY: [u8; 32] =
    *include_bytes!(concat!(env!("OUT_DIR"), "/release-cell-signing.pub"));

#[cfg(all(
    not(feature = "dev-signing-key"),
    not(feature = "release-signing-key"),
    not(feature = "phase02-terminal-profile")
))]
const CELL_SIGNER_PUBKEY: [u8; 32] = [0u8; 32];

#[cfg(feature = "phase02-terminal-profile")]
const CELL_SIGNER_PUBKEY: [u8; 32] =
    *include_bytes!(concat!(env!("OUT_DIR"), "/phase02-cell-signing.pub"));

/// Whether this kernel records the `signing-required` posture (see `kernel/Cargo.toml`).
pub const fn signing_required() -> bool {
    cfg!(feature = "signing-required")
}

/// Whether an UNSIGNED cell may be admitted (to Tier 2). False whenever the release
/// anchor is compiled in (`release-posture`, `production-relay-image`): every release
/// cell is signed and its manifest class picks the tier. Dev/test anchors keep Tier 2.
pub const fn unsigned_admitted() -> bool {
    !cfg!(feature = "release-signing-key")
}

/// Posture name and the first 8 bytes of the trust anchor, for the boot log.
pub fn trust_anchor() -> (&'static str, [u8; 8]) {
    let posture = if cfg!(feature = "release-signing-key") {
        "release"
    } else if cfg!(feature = "phase02-terminal-profile") {
        "phase02-private"
    } else if cfg!(feature = "dev-signing-key") {
        "dev"
    } else {
        "none"
    };
    let mut prefix = [0u8; 8];
    prefix.copy_from_slice(&CELL_SIGNER_PUBKEY[..8]);
    (posture, prefix)
}

/// The `abi::cell_image` anchor class reported for an image this kernel's
/// signature check verified. Follows the key `CELL_SIGNER_PUBKEY` actually
/// selects (the private profile key overrides the others), not the feature
/// list, so the class always names the key that did the verifying.
pub const fn anchor_class() -> u8 {
    anchor_class_for(
        cfg!(feature = "phase02-terminal-profile"),
        cfg!(feature = "release-signing-key"),
        cfg!(feature = "dev-signing-key"),
    )
}

const fn anchor_class_for(private: bool, release: bool, dev: bool) -> u8 {
    if private {
        abi::cell_image::ANCHOR_PRIVATE
    } else if release {
        abi::cell_image::ANCHOR_RELEASE
    } else if dev {
        abi::cell_image::ANCHOR_DEV
    } else {
        // The zero placeholder key verifies nothing, so no image ever reaches
        // the caller of this function with this value.
        abi::cell_image::ANCHOR_UNSIGNED
    }
}

// VFS admits a dev-anchor `sshd` because only a dev-anchor kernel can report
// one. A release kernel reporting `ANCHOR_DEV` would turn the public dev seed
// into release authority, so such a build must not exist.
const _: () = assert!(
    !cfg!(feature = "release-signing-key") || anchor_class() != abi::cell_image::ANCHOR_DEV
);

#[cfg(test)]
mod anchor_tests {
    #[test]
    fn release_key_never_reports_the_dev_anchor() {
        for bits in 0..8u8 {
            let (private, release, dev) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0);
            let class = super::anchor_class_for(private, release, dev);
            if release {
                assert_ne!(class, abi::cell_image::ANCHOR_DEV);
            }
            if dev && !release && !private {
                assert_eq!(class, abi::cell_image::ANCHOR_DEV);
            }
        }
    }
}

/// Extract the 64-byte Ed25519 signature from the `__ViCell_sig` ELF section.
///
/// Returns `None` unless exactly one in-bounds signature section has 64 bytes.
pub fn extract_sig(elf_bytes: &[u8]) -> Option<[u8; 64]> {
    let (offset, size) = signature_range(elf_bytes)?;
    if size != 64 {
        return None;
    }
    let mut sig = [0u8; 64];
    sig.copy_from_slice(&elf_bytes[offset..offset + size]);
    Some(sig)
}

/// Verify the Ed25519 signature of a cell ELF binary.
///
/// Returns `false` on any malformed input, missing section, or signature
/// mismatch — never panics and never allocates. The signature covers every
/// final ELF byte except its own 64-byte payload, including all relocation
/// section headers and data.
pub fn verify_cell(elf_bytes: &[u8], sig: &[u8; 64]) -> bool {
    verify_cell_with_key(elf_bytes, sig, &CELL_SIGNER_PUBKEY)
}

/// Locate the single file-backed fixed-size signature payload with the bounded
/// ELF parser. Returning its byte range lets verification cover the table
/// itself without creating a signature recursion.
fn signature_range(elf_bytes: &[u8]) -> Option<(usize, usize)> {
    const SHT_PROGBITS: u64 = 1;

    let elf = crate::loader::elf_section::ElfSections::parse(elf_bytes)?;
    let names = elf.names()?;
    let mut signature = None;
    for index in 0..elf.count() {
        let section = elf.section(index)?;
        if elf.name(names, section)? != b"__ViCell_sig" {
            continue;
        }
        // Only a file-backed, ordinary data section can carry the excluded
        // bytes. Every other section's metadata stays inside the signed input.
        if signature.is_some() || section.kind != SHT_PROGBITS || section.size != 64 {
            return None;
        }
        elf.bytes(section)?;
        signature = Some((section.offset, section.size));
    }
    signature
}

/// Inner implementation; takes the key explicitly so host tests can verify
/// against a test key without touching `CELL_SIGNER_PUBKEY`.
fn verify_cell_with_key(elf_bytes: &[u8], sig: &[u8; 64], pubkey: &[u8; 32]) -> bool {
    let (signature_offset, signature_size) = match signature_range(elf_bytes) {
        Some(range @ (_, 64)) => range,
        _ => return false,
    };
    if extract_sig(elf_bytes).as_ref() != Some(sig) {
        return false;
    }
    // The signature section itself is the only excluded interval. Its header
    // and placement stay in the signed byte stream, so no parser-selected
    // relocation data can move outside authenticated bytes. The two ranges
    // around it are hashed in place, in order: the signed message is exactly
    // the ELF with those 64 bytes removed, and no copy of it is ever made.
    crate::ed25519::verify_parts(
        pubkey,
        &[
            &elf_bytes[..signature_offset],
            &elf_bytes[signature_offset + signature_size..],
        ],
        sig,
    )
}

/// Precomputed vector — seed [0x43]*32, payload b"CellosSigningTest".
/// Regenerate: `python scripts/sign-cell.py --emit-test-vector`
const TEST_PUBKEY: [u8; 32] = [
    0x22, 0xfc, 0x29, 0x77, 0x92, 0xf0, 0xb6, 0xff, 0xc0, 0xbf, 0xcf, 0xdb, 0x7e, 0xdb, 0x0c, 0x0a,
    0xa1, 0x4e, 0x02, 0x5a, 0x36, 0x5e, 0xc0, 0xe3, 0x42, 0xe8, 0x6e, 0x38, 0x29, 0xcb, 0x74, 0xb6,
];
const TEST_SIG: [u8; 64] = [
    0x22, 0xf6, 0x2e, 0xba, 0x53, 0x9c, 0x66, 0xa0, 0xc1, 0xed, 0x39, 0xc8, 0x90, 0x04, 0xf8, 0xfc,
    0x46, 0xb0, 0xe5, 0x42, 0xc9, 0x97, 0x22, 0x2d, 0x3f, 0x10, 0x17, 0xf3, 0xa4, 0x56, 0x67, 0x58,
    0x9b, 0x49, 0x98, 0x2b, 0x4a, 0x48, 0x23, 0x11, 0x90, 0x09, 0x25, 0xe3, 0x9f, 0x02, 0x0b, 0x0e,
    0x34, 0x70, 0x25, 0xfa, 0x10, 0xe3, 0x7e, 0xac, 0xd4, 0xb1, 0x6c, 0x66, 0xcf, 0x7b, 0x1e, 0x0a,
];
const TEST_PAYLOAD: &[u8] = b"CellosSigningTest";

/// Boot-time self-test using a precomputed RFC-style test vector.
///
/// Uses a separate precomputed `(pubkey, payload, sig)` triple — **no private
/// key in the kernel**. Returns `true` iff the known-good vector verifies AND
/// a flipped-byte payload is rejected.
pub fn self_test() -> bool {
    // Positive: known-good vector must verify.
    if !crate::ed25519::verify(&TEST_PUBKEY, TEST_PAYLOAD, &TEST_SIG) {
        return false;
    }
    // Negative: flipped byte in payload must be rejected.
    let mut bad_payload = [0u8; TEST_PAYLOAD.len()];
    bad_payload.copy_from_slice(TEST_PAYLOAD);
    bad_payload[0] ^= 0x01;
    !crate::ed25519::verify(&TEST_PUBKEY, &bad_payload, &TEST_SIG)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hashing the message in two parts accepts and refuses exactly what the
    /// one-shot check does, wherever the split falls: the property
    /// `verify_cell_with_key` relies on when it skips the signature bytes.
    #[test]
    fn split_verification_matches_one_shot_at_every_offset() {
        for split in 0..=TEST_PAYLOAD.len() {
            let (head, tail) = TEST_PAYLOAD.split_at(split);
            assert!(crate::ed25519::verify_parts(
                &TEST_PUBKEY,
                &[head, tail],
                &TEST_SIG
            ));
            let mut bad = [0u8; TEST_PAYLOAD.len()];
            bad.copy_from_slice(TEST_PAYLOAD);
            bad[split.min(TEST_PAYLOAD.len() - 1)] ^= 0x01;
            let (head, tail) = bad.split_at(split);
            assert!(!crate::ed25519::verify_parts(
                &TEST_PUBKEY,
                &[head, tail],
                &TEST_SIG
            ));
        }
        let mut bad_sig = TEST_SIG;
        bad_sig[63] ^= 0x01;
        assert!(!crate::ed25519::verify_parts(
            &TEST_PUBKEY,
            &[TEST_PAYLOAD],
            &bad_sig
        ));
        let mut other_key = TEST_PUBKEY;
        other_key[0] ^= 0x01;
        assert!(!crate::ed25519::verify_parts(
            &other_key,
            &[TEST_PAYLOAD],
            &TEST_SIG
        ));
        // A dropped or reordered part is a different message.
        let (head, tail) = TEST_PAYLOAD.split_at(5);
        assert!(!crate::ed25519::verify_parts(
            &TEST_PUBKEY,
            &[tail, head],
            &TEST_SIG
        ));
        assert!(!crate::ed25519::verify_parts(
            &TEST_PUBKEY,
            &[head],
            &TEST_SIG
        ));
    }
}
