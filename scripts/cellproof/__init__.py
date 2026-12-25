"""CellProof — Deterministic anti-cheat, non-vacuity, and proof-receipt core for Cellos.

Phase 01 deliverables:
  * `receipt`   — `ProofReceipt` (`V0..V4` + `PartialVerified`), closure SHA-256 binding,
                  freshness verification, and 64-byte `.note.cellproof` ELF note packing.
  * `anticheat` — Two-layer anti-cheat scanner (code-only lexical + post-kernel axiom/unwind
                  auditors) across Rust, C, C++, Zig, Python, and Lean 4.
  * `vacuity`   — Non-vacuity (`witness_sat`) precondition satisfiability checker blocking
                  `requires false => ensures anything` tautologies.
  * `runner`    — Bounded, deterministic subprocess execution (`smt_seed=42`, wall-clock
                  `timeout_ms`, scrubbed env, `shell=False`).
"""

from .anticheat import (
    AntiCheatViolation,
    ScanResult,
    audit_bmc_invocation,
    audit_lean_axioms,
    audit_preprocessed_c_cpp,
    audit_verus_json,
    scan_file,
    scan_source,
)
from .receipt import (
    ASSURANCE_ORDER,
    NOTE_MAGIC,
    NOTE_SIZE,
    ObligationRecord,
    ProofReceipt,
    ReceiptVerificationError,
    ResidualAssumption,
    compute_closure_digest,
    pack_elf_note,
    unpack_elf_note,
    verify_receipt_freshness,
)
from .runner import CommandOutcome, RunnerLimits, run_bounded
from .vacuity import ContractSpec, VacuityResult, check_contract_non_vacuous

__all__ = [
    "ASSURANCE_ORDER",
    "AntiCheatViolation",
    "CommandOutcome",
    "ContractSpec",
    "NOTE_MAGIC",
    "NOTE_SIZE",
    "ObligationRecord",
    "ProofReceipt",
    "ReceiptVerificationError",
    "ResidualAssumption",
    "RunnerLimits",
    "ScanResult",
    "VacuityResult",
    "audit_bmc_invocation",
    "audit_lean_axioms",
    "audit_preprocessed_c_cpp",
    "audit_verus_json",
    "check_contract_non_vacuous",
    "compute_closure_digest",
    "pack_elf_note",
    "run_bounded",
    "scan_file",
    "scan_source",
    "unpack_elf_note",
    "verify_receipt_freshness",
]
