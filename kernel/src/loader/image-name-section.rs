//! Bounded reads of the signer-written `__ViCell_image` program-name and
//! `__ViCell_role` launch-role sections, and the measured identity an admitted
//! image is published with.
//!
//! The signing tool emits both sections into the bytes it signs. The name feeds
//! `ImageIdentity`, which VFS matches path rules against, and the role selects
//! a launch edge (ADR-0038), so both are read with the duplicate-refusing
//! `ElfSections` parser rather than `ElfLoader::get_section` (first match wins,
//! no duplicate check).
use super::elf_section::{ElfSections, SHT_NOBITS};
use abi::cell_image::{is_valid_image_name, ImageIdentity, IMAGE_NAME_SECTION};
use abi::launch_role::{LaunchRole, LAUNCH_ROLE_SECTION};
use abi::row_class::{RowClass, ROW_CLASS_SECTION};

/// The identity recorded for an admitted image. `verified` is true only when
/// its signature verified under this kernel's anchor: the name is believed
/// only then, because only then are the section bytes covered by a signature
/// the kernel checked. An unsigned image states its digest and nothing else,
/// whatever name its section claims.
pub(super) fn measured_identity(data: &[u8], digest: [u8; 32], verified: bool) -> ImageIdentity {
    verified
        .then(|| {
            let name = declared_name(data).unwrap_or(&[]);
            ImageIdentity::signed(digest, crate::signing::anchor_class(), name)
        })
        .flatten()
        .unwrap_or(ImageIdentity::unsigned(digest))
}

/// The launch role of an image already measured as `identity`: only a signed
/// identity carries one, for the same reason only it carries a name. Absent,
/// duplicated, `NOBITS` or unknown declarations are no role.
pub(super) fn measured_role(data: &[u8], identity: &ImageIdentity) -> Option<LaunchRole> {
    if !identity.is_signed() {
        return None;
    }
    declared_section(data, LAUNCH_ROLE_SECTION).and_then(LaunchRole::from_bytes)
}

/// The row class (ADR-0039) of an image already measured as `identity`, under
/// the same rules as [`measured_role`].
pub(super) fn measured_class(data: &[u8], identity: &ImageIdentity) -> Option<RowClass> {
    if !identity.is_signed() {
        return None;
    }
    declared_section(data, ROW_CLASS_SECTION).and_then(RowClass::from_bytes)
}

/// The declared program name, or `None` when the image declares none or the
/// declaration is unusable (duplicated, `NOBITS`, out of bounds, or not a valid
/// name). Unusable is treated as absent: the image still spawns, it just
/// carries no name, so no name-bound rule can ever match it.
fn declared_name(data: &[u8]) -> Option<&[u8]> {
    declared_section(data, IMAGE_NAME_SECTION).filter(|name| is_valid_image_name(name))
}

/// The bytes of the one section called `wanted`; `None` when it is absent,
/// duplicated, `NOBITS` or out of bounds.
fn declared_section<'a>(data: &'a [u8], wanted: &str) -> Option<&'a [u8]> {
    let elf = ElfSections::parse(data)?;
    let names = elf.names()?;
    let mut found = None;
    for index in 0..elf.count() {
        let section = elf.section(index)?;
        if elf.name(names, section)? != wanted.as_bytes() {
            continue;
        }
        if section.kind == SHT_NOBITS || found.is_some() {
            return None;
        }
        found = Some(elf.bytes(section)?);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::{declared_name, measured_class, measured_identity, measured_role};
    use abi::launch_role::LaunchRole;
    use abi::row_class::RowClass;

    const NAMES: &[u8] = b"\0.shstrtab\0__ViCell_image\0__ViCell_role\0__ViCell_class\0";
    const IMAGE: u32 = 11;
    const ROLE: u32 = 26;
    const CLASS: u32 = 40;
    const DATA: usize = 128;
    const SHOFF: usize = 160;

    fn put(elf: &mut [u8], at: usize, value: u64, width: usize) {
        elf[at..at + width].copy_from_slice(&value.to_le_bytes()[..width]);
    }

    fn section(elf: &mut [u8], index: usize, name: u32, kind: u32, offset: usize, size: usize) {
        let base = SHOFF + index * 64;
        put(elf, base, u64::from(name), 4);
        put(elf, base + 4, u64::from(kind), 4);
        put(elf, base + 24, offset as u64, 8);
        put(elf, base + 32, size as u64, 8);
    }

    /// Minimal ELF64: null section, `.shstrtab`, then `copies` image sections.
    fn elf64(name: &[u8], copies: usize, kind: u32) -> alloc::vec::Vec<u8> {
        elf64_with(IMAGE, name, copies, kind)
    }

    /// Minimal ELF64: null section, `.shstrtab`, then `copies` sections named
    /// by the `.shstrtab` offset `section_name`, all holding `value`.
    fn elf64_with(
        section_name: u32,
        value: &[u8],
        copies: usize,
        kind: u32,
    ) -> alloc::vec::Vec<u8> {
        let count = 2 + copies;
        let mut elf = alloc::vec![0u8; SHOFF + count * 64];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        put(&mut elf, 16, 2, 2);
        put(&mut elf, 18, 243, 2);
        put(&mut elf, 20, 1, 4);
        put(&mut elf, 40, SHOFF as u64, 8);
        put(&mut elf, 52, 64, 2);
        put(&mut elf, 58, 64, 2);
        put(&mut elf, 60, count as u64, 2);
        put(&mut elf, 62, 1, 2);
        elf[64..64 + NAMES.len()].copy_from_slice(NAMES);
        section(&mut elf, 1, 1, 3, 64, NAMES.len());
        elf[DATA..DATA + value.len()].copy_from_slice(value);
        for copy in 0..copies {
            section(&mut elf, 2 + copy, section_name, kind, DATA, value.len());
        }
        elf
    }

    #[test]
    fn single_valid_section_is_the_name() {
        assert_eq!(declared_name(&elf64(b"sshd", 1, 1)), Some(&b"sshd"[..]));
    }

    #[test]
    fn absent_duplicate_nobits_or_invalid_declares_nothing() {
        assert_eq!(declared_name(&elf64(b"sshd", 0, 1)), None);
        assert_eq!(declared_name(&elf64(b"sshd", 2, 1)), None);
        assert_eq!(declared_name(&elf64(b"sshd", 1, 8)), None);
        assert_eq!(declared_name(&elf64(b"SSHD", 1, 1)), None);
        assert_eq!(declared_name(&elf64(b"ssh\0", 1, 1)), None);
        assert_eq!(declared_name(b"not an elf"), None);
    }

    #[test]
    fn unsigned_image_named_sshd_carries_no_name() {
        let elf = elf64(b"sshd", 1, 1);
        let unsigned = measured_identity(&elf, [4; 32], false);
        assert!(!unsigned.is_signed());
        assert!(unsigned.name().is_empty());
        assert!(!unsigned.is_signed_program("sshd"));
        assert_eq!(unsigned.digest(), &[4; 32]);
    }

    #[test]
    fn verified_image_carries_its_name_under_this_kernels_anchor() {
        let signed = measured_identity(&elf64(b"sshd", 1, 1), [5; 32], true);
        if crate::signing::anchor_class() == abi::cell_image::ANCHOR_UNSIGNED {
            // No anchor compiled in: nothing can verify, so nothing is named.
            assert!(!signed.is_signed());
        } else {
            assert_eq!(signed.anchor(), crate::signing::anchor_class());
            assert!(signed.is_signed_program("sshd"));
        }
        // A verified image without the section loads with no name.
        let anonymous = measured_identity(&elf64(b"sshd", 0, 1), [5; 32], true);
        assert!(!anonymous.is_signed_program("sshd"));
    }

    #[test]
    fn role_is_read_only_from_one_section_of_a_signed_image() {
        let signed = |elf: &[u8]| measured_identity(elf, [6; 32], true);
        let elf = elf64_with(ROLE, b"app-launcher", 1, 1);
        let identity = signed(&elf);
        if crate::signing::anchor_class() == abi::cell_image::ANCHOR_UNSIGNED {
            // No anchor compiled in: nothing verifies, so nothing has a role.
            assert!(!identity.is_signed());
            assert_eq!(measured_role(&elf, &identity), None);
        } else {
            assert_eq!(
                measured_role(&elf, &identity),
                Some(LaunchRole::AppLauncher)
            );
        }
        // An unsigned image claiming a role carries none.
        assert_eq!(
            measured_role(&elf, &measured_identity(&elf, [6; 32], false)),
            None
        );
        // Absent, duplicated, NOBITS, unknown or padded declarations are no role.
        for bad in [
            elf64_with(ROLE, b"app-launcher", 0, 1),
            elf64_with(ROLE, b"app-launcher", 2, 1),
            elf64_with(ROLE, b"app-launcher", 1, 8),
            elf64_with(ROLE, b"desktop", 1, 1),
            elf64_with(ROLE, b"app-launcher\0", 1, 1),
            // The role value under the image-name section is a name, not a role.
            elf64_with(IMAGE, b"app-launcher", 1, 1),
        ] {
            assert_eq!(measured_role(&bad, &signed(&bad)), None);
        }
    }

    #[test]
    fn class_is_read_only_from_one_section_of_a_signed_image() {
        let signed = |elf: &[u8]| measured_identity(elf, [7; 32], true);
        let elf = elf64_with(CLASS, b"boot-app", 1, 1);
        let identity = signed(&elf);
        if crate::signing::anchor_class() == abi::cell_image::ANCHOR_UNSIGNED {
            assert_eq!(measured_class(&elf, &identity), None);
        } else {
            assert_eq!(measured_class(&elf, &identity), Some(RowClass::BootApp));
        }
        assert_eq!(
            measured_class(&elf, &measured_identity(&elf, [7; 32], false)),
            None
        );
        for bad in [
            elf64_with(CLASS, b"boot-app", 0, 1),
            elf64_with(CLASS, b"boot-app", 2, 1),
            elf64_with(CLASS, b"boot-app", 1, 8),
            elf64_with(CLASS, b"app-launcher", 1, 1),
            // A role or a name section never declares a class.
            elf64_with(ROLE, b"boot-app", 1, 1),
            elf64_with(IMAGE, b"boot-app", 1, 1),
        ] {
            assert_eq!(measured_class(&bad, &signed(&bad)), None);
        }
    }
}
