"""Tests for Proof-Carrying Gate integration in `cellos_sign` (`allowlist.py` + `policy.py`)."""

from __future__ import annotations

import datetime as _dt
from pathlib import Path
import subprocess
import sys

import pytest

_SCRIPTS_DIR = str(Path(__file__).resolve().parent.parent)
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from cellos_sign import allowlist, policy  # noqa: E402
from cellproof.receipt import (  # noqa: E402
    ObligationRecord,
    ProofReceipt,
    compute_closure_digest,
    sha256_file,
)


def _init_mini_git_repo(repo: Path) -> tuple[Path, Path]:
    subprocess.run(["git", "init", "-q"], cwd=repo, check=True)
    cell_dir = repo / "cells" / "demo"
    src_dir = cell_dir / "src"
    spec_dir = repo / "proofs" / "specs"
    src_dir.mkdir(parents=True)
    spec_dir.mkdir(parents=True)

    (cell_dir / "Cargo.toml").write_text(
        '[package]\nname = "demo"\nversion = "0.1.0"\nedition = "2021"\n',
        encoding="utf-8",
    )
    main_rs = src_dir / "main.rs"
    main_rs.write_text(
        "#![forbid(unsafe_code)]\nmod raw;\nfn main() {}\n",
        encoding="utf-8",
    )
    raw_rs = src_dir / "raw.rs"
    raw_rs.write_text(
        "pub fn read_first(buf: &[u8]) -> u8 { unsafe { *buf.as_ptr() } }\n",
        encoding="utf-8",
    )
    spec_toml = spec_dir / "raw.spec.toml"
    spec_toml.write_text(
        'function = "read_first"\nrequires = "len > 0"\nensures = "result == buf[0]"\n',
        encoding="utf-8",
    )
    subprocess.run(["git", "add", "."], cwd=repo, check=True)
    return raw_rs, spec_toml


class TestCellosSignProofGate:
    def test_allowlist_schema_validates_proof_receipt_and_min_assurance(
        self, tmp_path: Path
    ) -> None:
        al = tmp_path / "unsafe-allowlist.toml"
        al.write_text(
            'version = 1\n'
            '[[file]]\n'
            'path = "cells/demo/src/raw.rs"\n'
            'class = "driver-mmio"\n'
            'reason = "proved bounds"\n'
            'approver = "owner"\n'
            'date = "2026-01-01"\n'
            'proof_receipt = "proofs/raw.proof.json"\n'
            'min_assurance = "V2"\n',
            encoding="utf-8",
        )
        loaded = allowlist.load(tmp_path, "unsafe-allowlist.toml")
        entry = loaded.files["cells/demo/src/raw.rs"]
        assert entry.proof_receipt == "proofs/raw.proof.json"
        assert entry.min_assurance == "V2"

        # min_assurance without proof_receipt is rejected
        bad = tmp_path / "bad.toml"
        bad.write_text(
            'version = 1\n'
            '[[file]]\n'
            'path = "cells/demo/src/raw.rs"\n'
            'class = "driver-mmio"\n'
            'reason = "missing receipt"\n'
            'approver = "owner"\n'
            'date = "2026-01-01"\n'
            'min_assurance = "V2"\n',
            encoding="utf-8",
        )
        with pytest.raises(allowlist.AllowlistError):
            allowlist.load(tmp_path, "bad.toml")

    def test_policy_accepts_fresh_v2_receipt_and_rejects_drifted_source(
        self, tmp_path: Path
    ) -> None:
        raw_rs, spec_toml = _init_mini_git_repo(tmp_path)
        file_map, closure_sha = compute_closure_digest(tmp_path, [raw_rs])
        receipt = ProofReceipt(
            target_name="demo_raw",
            language="rust",
            assurance_level="V2",
            source_files=file_map,
            source_closure_sha256=closure_sha,
            spec_path="proofs/specs/raw.spec.toml",
            spec_sha256=sha256_file(spec_toml),
            verifier_tool="verus",
            verifier_version="0.2026.12",
            proved_count=2,
            total_count=2,
            verified_ratio=1.0,
            vacuity_passed=True,
            anticheat_passed=True,
            obligations=(
                ObligationRecord("ob-1", "read_first", "vacuity_sat", "Proved", "z3", 2),
                ObligationRecord("ob-2", "read_first", "contract", "Proved", "verus", 21),
            ),
        )
        receipt.write(tmp_path / "proofs" / "raw.proof.json")

        (tmp_path / "unsafe-allowlist.toml").write_text(
            'version = 1\n'
            'max_age_days = 90\n'
            '[[crate]]\n'
            'name = "demo"\n'
            'class = "driver-mmio"\n'
            'reason = "has raw module"\n'
            'approver = "owner"\n'
            'date = "2026-12-21"\n'
            '[[file]]\n'
            'path = "cells/demo/src/raw.rs"\n'
            'class = "driver-mmio"\n'
            'reason = "verified pointer deref"\n'
            'approver = "owner"\n'
            'date = "2025-01-01"\n'
            'proof_receipt = "proofs/raw.proof.json"\n'
            'min_assurance = "V2"\n',
            encoding="utf-8",
        )
        (tmp_path / "cells" / "demo" / "src" / "main.rs").write_text(
            "mod raw;\nfn main() {}\n",
            encoding="utf-8",
        )

        al = allowlist.load(tmp_path, "unsafe-allowlist.toml")
        # Even 700 days after `date`, fresh V2 proof keeps strict check green without manual bump!
        res_ok = policy.check(tmp_path, al, today=_dt.date(2026, 12, 21), strict=True)
        assert res_ok.ok, f"unexpected violations: {res_ok.violations}"

        # Modify raw.rs without re-proving -> policy fails with layer == "proof-receipt"
        raw_rs.write_text(
            "pub fn read_first(buf: &[u8]) -> u8 { unsafe { *buf.as_ptr().add(1) } }\n",
            encoding="utf-8",
        )
        res_stale = policy.check(tmp_path, al, today=_dt.date(2026, 12, 21), strict=True)
        assert not res_stale.ok
        assert any(v.layer == "proof-receipt" and "StaleSource" in v.detail for v in res_stale.violations)
