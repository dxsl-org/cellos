"""Integration test running Verus on Cellos Rust core proofs and validating ProofReceipts."""

from __future__ import annotations

import importlib.util
import os
from pathlib import Path
import sys

import pytest

REPO_ROOT = Path(__file__).resolve().parents[2]
_SCRIPTS_DIR = str(REPO_ROOT / "scripts")
if _SCRIPTS_DIR not in sys.path:
    sys.path.insert(0, _SCRIPTS_DIR)

from cellproof.receipt import ProofReceipt, verify_receipt_freshness  # noqa: E402
from cellproof.runner import solver_available  # noqa: E402


def test_rust_core_verus_proofs_and_receipts() -> None:
    if not solver_available("verus"):
        if os.environ.get("CELLPROOF_REQUIRE_SOLVERS") == "1":
            pytest.fail("CELLPROOF_REQUIRE_SOLVERS=1 but 'verus' is unavailable")
        pytest.skip("external solver 'verus' unavailable (set CELLPROOF_REQUIRE_SOLVERS=1 to enforce)")
    script = REPO_ROOT / "tools/proofs/rust-core/verify_rust_core.py"
    spec = importlib.util.spec_from_file_location("verify_rust_core", script)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)

    written = mod.build_and_verify_all()
    assert len(written) == 3

    expected_levels = {
        "hypha_workspace": "V3",
        "charge_journal": "V2",
        "cspace_model": "V3",
    }
    for path in written:
        receipt = ProofReceipt.load(path)
        want = expected_levels[receipt.target_name]
        assert receipt.assurance_level == want
        assert receipt.verified_ratio == 1.0
        assert len(receipt.residual_assumptions) == 0
        verify_receipt_freshness(receipt, REPO_ROOT, min_assurance=want)
