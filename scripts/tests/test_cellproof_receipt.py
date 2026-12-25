"""Unit tests for ProofReceipt invariants, 1-byte drift refusal, PartialVerified, and 64B ELF note."""

from __future__ import annotations

import json
from pathlib import Path
import sys

import pytest

_SCRIPTS_DIR = str(Path(__file__).resolve().parent.parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from cellproof import cli  # noqa: E402
from cellproof.receipt import (
    NOTE_SIZE,
    ObligationRecord,
    ProofReceipt,
    ReceiptVerificationError,
    ResidualAssumption,
    compute_closure_digest,
    pack_elf_note,
    sha256_file,
    unpack_elf_note,
    verify_receipt_freshness,
)


def _make_workspace(tmp_path: Path) -> tuple[Path, Path]:
    src = tmp_path / "src" / "clamp.rs"
    spec = tmp_path / "specs" / "clamp.spec.toml"
    src.parent.mkdir(parents=True)
    spec.parent.mkdir(parents=True)
    src.write_text("pub fn clamp(x: u32, hi: u32) -> u32 { if x > hi { hi } else { x } }\n", encoding="utf-8")
    spec.write_text('function = "clamp"\nrequires = "hi <= 1000"\nensures = "result <= hi"\n', encoding="utf-8")
    return src, spec


class TestProofReceiptAndNote:
    def test_v4_without_artifact_binding_is_rejected(self, tmp_path: Path) -> None:
        src, spec = _make_workspace(tmp_path)
        file_map, closure_sha = compute_closure_digest(tmp_path, [src])
        with pytest.raises(ReceiptVerificationError, match="artifact_path"):
            ProofReceipt(
                target_name="clamp",
                language="rust",
                assurance_level="V4",
                source_files=file_map,
                source_closure_sha256=closure_sha,
                spec_path="specs/clamp.spec.toml",
                spec_sha256=sha256_file(spec),
                verifier_tool="lean4-x86-v4",
                verifier_version="test",
                proved_count=2,
                total_count=2,
                verified_ratio=1.0,
                vacuity_passed=True,
                anticheat_passed=True,
                obligations=(
                    ObligationRecord("ob-1", "clamp", "vacuity_sat", "Proved", "z3", 1),
                    ObligationRecord("ob-2", "clamp", "binary_equiv", "Proved", "lean4", 1),
                ),
            ).validate_invariants()

    def test_v4_requires_and_checks_exact_artifact_bytes(self, tmp_path: Path) -> None:
        src, spec = _make_workspace(tmp_path)
        artifact = tmp_path / "target.elf"
        artifact.write_bytes(b"ELF fixture v1")
        file_map, closure_sha = compute_closure_digest(tmp_path, [src])
        receipt = ProofReceipt(
            target_name="clamp",
            language="rust",
            assurance_level="V4",
            source_files=file_map,
            source_closure_sha256=closure_sha,
            spec_path="specs/clamp.spec.toml",
            spec_sha256=sha256_file(spec),
            verifier_tool="lean4-x86-v4",
            verifier_version="test",
            proved_count=2,
            total_count=2,
            verified_ratio=1.0,
            vacuity_passed=True,
            anticheat_passed=True,
            obligations=(
                ObligationRecord("ob-1", "clamp", "vacuity_sat", "Proved", "z3", 1),
                ObligationRecord("ob-2", "clamp", "binary_equiv", "Proved", "lean4", 1),
            ),
            artifact_path="target.elf",
            artifact_sha256=sha256_file(artifact),
        )
        receipt.validate_invariants()
        verify_receipt_freshness(receipt, tmp_path)
        artifact.write_bytes(b"ELF fixture tampered")
        with pytest.raises(ReceiptVerificationError, match="StaleArtifact"):
            verify_receipt_freshness(receipt, tmp_path)

    def test_v2_receipt_freshness_and_1_byte_drift_detection(self, tmp_path: Path) -> None:
        src, spec = _make_workspace(tmp_path)
        file_map, closure_sha = compute_closure_digest(tmp_path, [src])
        receipt = ProofReceipt(
            target_name="clamp",
            language="rust",
            assurance_level="V2",
            source_files=file_map,
            source_closure_sha256=closure_sha,
            spec_path="specs/clamp.spec.toml",
            spec_sha256=sha256_file(spec),
            verifier_tool="verus",
            verifier_version="0.2026.12",
            proved_count=2,
            total_count=2,
            verified_ratio=1.0,
            vacuity_passed=True,
            anticheat_passed=True,
            obligations=(
                ObligationRecord("ob-1", "clamp", "vacuity_sat", "Proved", "z3", 4),
                ObligationRecord("ob-2", "clamp", "contract", "Proved", "verus", 38),
            ),
        )
        receipt_path = tmp_path / "clamp.proof.json"
        receipt.write(receipt_path)
        reloaded = ProofReceipt.load(receipt_path)
        verify_receipt_freshness(reloaded, tmp_path, min_assurance="V2")

        # Pack & unpack 64-byte .note.cellproof
        note = pack_elf_note(reloaded)
        assert len(note) == NOTE_SIZE == 64
        decoded = unpack_elf_note(note)
        assert decoded["assurance_level"] == "V2"
        assert decoded["proved_count"] == 2
        assert decoded["total_count"] == 2
        assert decoded["has_residuals"] is False
        assert decoded["receipt_sha256"] == reloaded.receipt_sha256()

        # Mutate 1 byte in source -> StaleSource
        src.write_text("pub fn clamp(x: u32, hi: u32) -> u32 { if x >= hi { hi } else { x } }\n", encoding="utf-8")
        with pytest.raises(ReceiptVerificationError) as exc_info:
            verify_receipt_freshness(reloaded, tmp_path, min_assurance="V2")
        assert exc_info.value.code == "StaleSource"

        # Restore source, mutate 1 byte in spec -> StaleSpec
        src.write_text("pub fn clamp(x: u32, hi: u32) -> u32 { if x > hi { hi } else { x } }\n", encoding="utf-8")
        spec.write_text('function = "clamp"\nrequires = "hi <= 999"\nensures = "result <= hi"\n', encoding="utf-8")
        with pytest.raises(ReceiptVerificationError) as exc_spec:
            verify_receipt_freshness(reloaded, tmp_path, min_assurance="V2")
        assert exc_spec.value.code == "StaleSpec"

    def test_partial_verified_enforces_honest_sub_100_ratio_and_explicit_residuals(
        self, tmp_path: Path
    ) -> None:
        src, spec = _make_workspace(tmp_path)
        file_map, closure_sha = compute_closure_digest(tmp_path, [src])

        # Attempting to claim V2 while carrying residual assumptions is rejected
        with pytest.raises(ReceiptVerificationError) as exc_bad_v2:
            ProofReceipt(
                target_name="clamp_ffi",
                language="cpp",
                assurance_level="V2",
                source_files=file_map,
                source_closure_sha256=closure_sha,
                spec_path="specs/clamp.spec.toml",
                spec_sha256=sha256_file(spec),
                verifier_tool="lean4+esbmc",
                verifier_version="4.14.0",
                proved_count=2,
                total_count=3,
                verified_ratio=0.666667,
                vacuity_passed=True,
                anticheat_passed=True,
                obligations=(
                    ObligationRecord("ob-1", "clamp", "vacuity_sat", "Proved", "z3", 3),
                    ObligationRecord("ob-2", "clamp", "theorem", "Proved", "lean4", 95),
                    ObligationRecord("ob-3", "ffi_hook", "safety", "Residual", "human", 0),
                ),
                residual_assumptions=(
                    ResidualAssumption("res-1", "src/clamp.rs", 1, 1, "C++ exception ABI boundary", "owner"),
                ),
            ).validate_invariants()
        assert exc_bad_v2.value.code == "InvalidInvariant"

        # Honest PartialVerified (<100%) passes when allow_partial=True, refused when allow_partial=False
        partial = ProofReceipt(
            target_name="clamp_ffi",
            language="cpp",
            assurance_level="PartialVerified",
            source_files=file_map,
            source_closure_sha256=closure_sha,
            spec_path="specs/clamp.spec.toml",
            spec_sha256=sha256_file(spec),
            verifier_tool="lean4+esbmc",
            verifier_version="4.14.0",
            proved_count=2,
            total_count=3,
            verified_ratio=round(2 / 3, 6),
            vacuity_passed=True,
            anticheat_passed=True,
            obligations=(
                ObligationRecord("ob-1", "clamp", "vacuity_sat", "Proved", "z3", 3),
                ObligationRecord("ob-2", "clamp", "theorem", "Proved", "lean4", 95),
                ObligationRecord("ob-3", "ffi_hook", "safety", "Residual", "human", 0),
            ),
            residual_assumptions=(
                ResidualAssumption("res-1", "src/clamp.rs", 1, 1, "C++ exception ABI boundary", "owner"),
            ),
        )
        partial.validate_invariants()
        assert partial.verified_ratio < 1.0

        with pytest.raises(ReceiptVerificationError) as exc_strict:
            verify_receipt_freshness(partial, tmp_path, allow_partial=False)
        assert exc_strict.value.code == "PartialNotAdmitted"

        verify_receipt_freshness(partial, tmp_path, allow_partial=True)
        note = pack_elf_note(partial)
        decoded = unpack_elf_note(note)
        assert decoded["assurance_level"] == "PartialVerified"
        assert decoded["has_residuals"] is True
        assert decoded["proved_count"] == 2
        assert decoded["total_count"] == 3

    def test_cli_summarize_emits_structured_json_for_full_and_partial_receipts(
        self, tmp_path: Path, capsys: pytest.CaptureFixture[str]
    ) -> None:
        src, spec = _make_workspace(tmp_path)
        file_map, closure_sha = compute_closure_digest(tmp_path, [src])
        full = ProofReceipt(
            target_name="clamp",
            language="rust",
            assurance_level="V2",
            source_files=file_map,
            source_closure_sha256=closure_sha,
            spec_path="specs/clamp.spec.toml",
            spec_sha256=sha256_file(spec),
            verifier_tool="verus",
            verifier_version="0.2026.12",
            proved_count=2,
            total_count=2,
            verified_ratio=1.0,
            vacuity_passed=True,
            anticheat_passed=True,
            obligations=(
                ObligationRecord("ob-1", "clamp", "vacuity_sat", "Proved", "z3", 2),
                ObligationRecord("ob-2", "clamp", "contract", "Proved", "verus", 18),
            ),
        )
        full_path = tmp_path / "full.proof.json"
        full.write(full_path)

        rc_full = cli.main(["--json", "summarize", str(full_path), "--root", str(tmp_path), "--check-fresh"])
        assert rc_full == 0
        out_full = json.loads(capsys.readouterr().out)
        assert out_full["passed"] is True
        assert out_full["assurance_level"] == "V2"
        assert out_full["verified_ratio"] == 1.0
        assert out_full["residual_assumptions"] == []
        assert len(out_full["obligations"]) == 2

        partial = ProofReceipt(
            target_name="clamp_ffi",
            language="cpp",
            assurance_level="PartialVerified",
            source_files=file_map,
            source_closure_sha256=closure_sha,
            spec_path="specs/clamp.spec.toml",
            spec_sha256=sha256_file(spec),
            verifier_tool="lean4+esbmc",
            verifier_version="4.37.1",
            proved_count=2,
            total_count=3,
            verified_ratio=round(2 / 3, 6),
            vacuity_passed=True,
            anticheat_passed=True,
            obligations=(
                ObligationRecord("ob-1", "clamp", "vacuity_sat", "Proved", "z3", 2),
                ObligationRecord("ob-2", "clamp", "theorem", "Proved", "lean4", 20),
                ObligationRecord("ob-3", "ffi_hook", "safety", "Residual", "human", 0),
            ),
            residual_assumptions=(
                ResidualAssumption("res-1", "src/clamp.rs", 1, 1, "C++ exception ABI boundary", "owner"),
            ),
        )
        partial_path = tmp_path / "partial.proof.json"
        partial.write(partial_path)

        rc_part = cli.main(
            ["--json", "summarize", str(partial_path), "--root", str(tmp_path), "--check-fresh", "--allow-partial"]
        )
        assert rc_part == 0
        out_part = json.loads(capsys.readouterr().out)
        assert out_part["passed"] is True
        assert out_part["assurance_level"] == "PartialVerified"
        assert out_part["verified_ratio"] < 1.0
        assert len(out_part["residual_assumptions"]) == 1
        assert out_part["residual_assumptions"][0]["assumption_id"] == "res-1"

        rc_missing = cli.main(["--json", "summarize", str(tmp_path / "missing.proof.json")])
        assert rc_missing == 1
        out_missing = json.loads(capsys.readouterr().out)
        assert out_missing["passed"] is False
        assert out_missing["error_code"] == "MissingReceipt"
