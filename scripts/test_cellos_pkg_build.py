#!/usr/bin/env python3
"""Tests for scripts/cellos-pkg-build.py: the host copy of `pkg install`'s refusal.

    python3 -m unittest scripts/test_cellos_pkg_build.py
"""

from __future__ import annotations

import importlib.util
import re
import struct
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
_SPEC = importlib.util.spec_from_file_location("cellos_pkg_build", ROOT / "scripts/cellos-pkg-build.py")
pb = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(pb)

RISCV = 243


def manifest(flags: int = 0, tier: int = 3, version: int = 2) -> bytes:
    return struct.pack("<IBBHII", pb.MANIFEST_MAGIC, version, tier, flags, 0, 0)


def elf(sections: dict[bytes, bytes], machine: int = RISCV, nobits: bytes | None = None) -> bytes:
    """A minimal ELF64 LE image: header, section data, string table, section headers."""
    names = b"\0"
    data = b""
    entries = [(0, 0, 0, 0)]  # null section: (name, type, offset, size)
    base = 0x40
    for name, body in sections.items():
        entries.append((len(names), 1, base + len(data), len(body)))
        names += name + b"\0"
        data += body
    if nobits is not None:  # a .bss-like section whose bounds lie past the file
        entries.append((len(names), 8, 0x10_0000, 0x10_0000))
        names += nobits + b"\0"
    entries.append((len(names), 3, base + len(data), 0))
    strtab_index = len(entries) - 1
    names += b".shstrtab\0"
    name, kind, off, _ = entries[strtab_index]
    entries[strtab_index] = (name, kind, off, len(names))
    data += names
    shoff = base + len(data)
    header = bytearray(0x40)
    header[:6] = b"\x7fELF\x02\x01"
    struct.pack_into("<H", header, 0x12, machine)
    struct.pack_into("<Q", header, 0x28, shoff)
    struct.pack_into("<HHH", header, 0x3A, 0x40, len(entries), strtab_index)
    table = b"".join(
        struct.pack("<IIQQQQIIQQ", n, t, 0, 0, o, s, 0, 0, 1, 0) for n, t, o, s in entries
    )
    return bytes(header) + data + table


class Names(unittest.TestCase):
    def test_accepts_package_names(self):
        for name in ["hello", "hello-pkg", "a", "x1.2_b", "9lives", "a" * 32]:
            self.assertTrue(pb.valid_name(name), name)

    def test_refuses_what_pkg_refuses(self):
        for name in ["", "Hello", "-x", ".x", "_x", "a/b", "../x", "x y", "a" * 33,
                     "tool.prev", "é"]:
            self.assertFalse(pb.valid_name(name), name)


class Manifest(unittest.TestCase):
    def test_v2_and_v1_records(self):
        self.assertEqual(pb.manifest_flags(manifest()), 0)
        self.assertEqual(pb.manifest_flags(manifest(tier=0xFF)), 0)
        self.assertEqual(pb.manifest_flags(manifest(flags=0b10)), 2)
        v1 = struct.pack("<IBBBB", pb.MANIFEST_MAGIC, 1, 0x04, 0, 0)
        self.assertEqual(pb.manifest_flags(v1), 4)

    def test_malformed_records(self):
        bad = [
            b"",
            manifest()[:15],
            manifest() + b"\0",
            struct.pack("<IBBHII", 0x1234, 2, 3, 0, 0, 0),  # magic
            manifest(version=3),
            manifest(tier=4),
            manifest(flags=1 << 12),  # outside MANIFEST_FLAGS_MASK
            struct.pack("<IBBHII", pb.MANIFEST_MAGIC, 2, 3, 0, 1, 0),  # cap_args_off
            struct.pack("<IBBHII", pb.MANIFEST_MAGIC, 2, 3, 0, 0, 1),  # reserved
            struct.pack("<IBBBB", pb.MANIFEST_MAGIC, 1, 0, 1, 0),  # v1 padding
        ]
        for record in bad:
            with self.assertRaises(pb.Refused, msg=record.hex()):
                pb.manifest_flags(record)


class Inspect(unittest.TestCase):
    def test_accepts_an_unprivileged_cell_and_reports_the_signature(self):
        self.assertFalse(pb.inspect(elf({b"__ViCell_manifest": manifest()}), RISCV))
        signed = elf({b"__ViCell_manifest": manifest(), b"__ViCell_sig": b"\1" * 64})
        self.assertTrue(pb.inspect(signed, RISCV))
        self.assertFalse(pb.inspect(elf({b"__ViCell_manifest": manifest(), b"__ViCell_sig": b""}),
                                    RISCV))

    def test_nobits_sections_do_not_fail_the_table(self):
        image = elf({b"__ViCell_manifest": manifest()}, nobits=b".bss")
        self.assertFalse(pb.inspect(image, RISCV))

    def test_refusals(self):
        good = elf({b"__ViCell_manifest": manifest()})
        cases = {
            "not a 64-bit": [b"", b"\x7fELF" + b"\0" * 60, b"MZ" + good[2:],
                             good[:4] + b"\x01" + good[5:]],
            "another architecture": [elf({b"__ViCell_manifest": manifest()}, machine=183)],
            "no __ViCell_manifest": [elf({b".text": b"\0" * 8})],
            "invalid __ViCell_manifest": [elf({b"__ViCell_manifest": b"\0" * 16})],
            "requests capabilities": [elf({b"__ViCell_manifest": manifest(flags=1 << 1)}),
                                      elf({b"__ViCell_manifest": manifest(flags=1 << 2)})],
            "2 MiB": [good + b"\0" * pb.PKG_MAX],
            "malformed": [good[:0x40] + good[0x40:][:4]],
        }
        for reason, images in cases.items():
            for image in images:
                with self.assertRaises(pb.Refused) as caught:
                    pb.inspect(image, RISCV)
                self.assertIn(reason, str(caught.exception))


class Push(unittest.TestCase):
    def test_stages_under_data_and_cleans_up(self):
        staged, line = pb.push_commands("hello-pkg")
        self.assertEqual(staged, "/data/hello-pkg.pkg")
        self.assertEqual(line, "pkg install /data/hello-pkg.pkg hello-pkg; rm /data/hello-pkg.pkg")

    def test_push_refuses_a_bad_name_before_any_copy(self):
        self.assertEqual(pb.main(["push", "/nonexistent", "--name", "../x"]), 2)

    def test_stage_refuses_before_touching_the_disk(self):
        self.assertEqual(pb.main(["stage", "/nonexistent", "--name", "Bad"]), 2)
        self.assertEqual(pb.main(["stage", "/nonexistent", "--name", "ok", "--disk", "/nope"]), 1)

    def test_p1_is_the_interop_partition(self):
        gen = (ROOT / "gen_disk.ps1").read_text()
        self.assertIn("P1 @2048:   FAT32 interop volume (/mnt/sd)", gen)
        self.assertEqual(pb.P1_OFFSET, 2048 * 512)


class MirrorsTheRustSource(unittest.TestCase):
    """The host check must stay the same rule as cellbox `pkg` and the ABI."""

    def test_pkg_limits(self):
        pkg = (ROOT / "cells/tools/cellbox/src/pkg.rs").read_text()
        self.assertIn("pub const PKG_MAX: usize = 2 * 1024 * 1024;", pkg)
        self.assertEqual(pb.PKG_MAX, 2 * 1024 * 1024)
        self.assertIn(f"const NAME_MAX: usize = {pb.NAME_MAX};", pkg)
        self.assertIn(f'const PREV_SUFFIX: &str = "{pb.PREV_SUFFIX}";', pkg)
        for arch, (_, machine, _) in pb.ARCHES.items():
            self.assertRegex(pkg, rf'target_arch = "{arch}"\)\]\nconst EM_HOST: u16 = {machine};')

    def test_manifest_constants(self):
        flags = (ROOT / "libs/abi/src/manifest_flags.rs").read_text()
        bits = [int(b) for b in re.findall(r"pub const MANIFEST_FLAG_\w+: u16 = 1 << (\d+);", flags)]
        self.assertEqual(sum(1 << b for b in bits), pb.MANIFEST_FLAGS_MASK)
        self.assertIn("pub const MANIFEST_MAGIC: u32 = 0x5649_4345;", flags)
        self.assertEqual(pb.MANIFEST_MAGIC, 0x5649_4345)
        self.assertIn(f"pub const TIER_UNTRUSTED: u8 = {pb.PROTECTION_CLASS_UNTRUSTED};", flags)


class ProofNotePolicy(unittest.TestCase):
    def _sample_note(self, level: str = "V2", partial: bool = False) -> bytes:
        flags = 0x7 if partial else 0x3
        proved, total = (2, 3) if partial else (3, 3)
        return struct.pack(
            "<4sBBHHHI32s16s",
            b"CPRF",
            1,
            pb.ASSURANCE_ORDER[level],
            flags,
            proved,
            total,
            0,
            b"\xaa" * 32,
            b"\xbb" * 16,
        )

    def test_enforces_required_proof_level_and_partial_flag(self):
        bare = elf({b"__ViCell_manifest": manifest()})
        self.assertIsNone(pb.enforce_proof_policy(bare, require_proof=None))
        with self.assertRaises(pb.Refused):
            pb.enforce_proof_policy(bare, require_proof="V1")

        v2_elf = elf({b"__ViCell_manifest": manifest(), b".note.cellproof": self._sample_note("V2")})
        note = pb.enforce_proof_policy(v2_elf, require_proof="V2")
        self.assertEqual(note["assurance_level"], "V2")
        with self.assertRaises(pb.Refused):
            pb.enforce_proof_policy(v2_elf, require_proof="V3")

        partial_elf = elf({
            b"__ViCell_manifest": manifest(),
            b".note.cellproof": self._sample_note("PartialVerified", partial=True),
        })
        with self.assertRaises(pb.Refused):
            pb.enforce_proof_policy(partial_elf, require_proof="PartialVerified", allow_partial=False)
        p_note = pb.enforce_proof_policy(
            partial_elf, require_proof="PartialVerified", allow_partial=True
        )
        self.assertTrue(p_note["has_residuals"])
        self.assertLess(p_note["proved_count"], p_note["total_count"])

        corrupt_elf = elf({b"__ViCell_manifest": manifest(), b".note.cellproof": b"BAD!" * 16})
        with self.assertRaises(pb.Refused):
            pb.enforce_proof_policy(corrupt_elf, require_proof=None)


if __name__ == "__main__":
    unittest.main()
