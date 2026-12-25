"""ProofReceipt schema, cryptographic source/spec freshness verification, and 64-byte ELF note."""

from __future__ import annotations

import dataclasses
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import struct
from typing import Any, Iterable

NOTE_MAGIC = b"CPRF"
NOTE_VERSION = 1
NOTE_SIZE = 64

# Ordered assurance ladder. PartialVerified sits strictly below V1..V4 full auto-proofs
# unless a caller explicitly opts into `allow_partial=True` with human-signed residuals.
ASSURANCE_ORDER: dict[str, int] = {
    "V0": 0,
    "PartialVerified": 1,
    "V1": 2,
    "V2": 3,
    "V3": 4,
    "V4": 5,
}
_CODE_TO_LEVEL = {code: name for name, code in ASSURANCE_ORDER.items()}
_FULL_LEVELS = frozenset({"V1", "V2", "V3", "V4"})
_SUPPORTED_LANGUAGES = frozenset({"rust", "c", "cpp", "zig", "python", "lean4"})
_OBLIGATION_KINDS = frozenset({"safety", "contract", "vacuity_sat", "theorem", "binary_equiv"})
_OBLIGATION_STATUSES = frozenset(
    {"Proved", "Residual", "Counterexample", "Timeout", "Failed"}
)


class ReceiptVerificationError(ValueError):
    """Raised when a ProofReceipt is malformed, stale, vacuous, cheated, or below ceiling."""

    def __init__(self, code: str, message: str) -> None:
        super().__init__(f"[{code}] {message}")
        self.code = code
        self.detail = message


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    return sha256_bytes(path.read_bytes())


def compute_closure_digest(
    root: Path, paths: Iterable[str | Path]
) -> tuple[dict[str, str], str]:
    """Compute per-file SHA-256 map and canonical Merkle closure digest over sorted paths."""
    root_resolved = root.resolve()
    file_hashes: dict[str, str] = {}
    for raw in paths:
        candidate = Path(raw)
        full = candidate if candidate.is_absolute() else (root_resolved / candidate)
        full_resolved = full.resolve()
        if not full_resolved.is_file():
            raise ReceiptVerificationError("MissingSource", f"missing source file: {raw}")
        try:
            rel = full_resolved.relative_to(root_resolved).as_posix()
        except ValueError:
            rel = full_resolved.as_posix()
        file_hashes[rel] = sha256_file(full_resolved)

    if not file_hashes:
        raise ReceiptVerificationError("EmptyClosure", "source closure cannot be empty")

    sorted_map = dict(sorted(file_hashes.items()))
    hasher = hashlib.sha256()
    for rel_path, digest in sorted_map.items():
        hasher.update(rel_path.encode("utf-8"))
        hasher.update(b"\x00")
        hasher.update(digest.encode("ascii"))
        hasher.update(b"\n")
    return sorted_map, hasher.hexdigest()


@dataclass(frozen=True)
class ObligationRecord:
    obligation_id: str
    function: str
    kind: str
    status: str
    solver: str
    elapsed_ms: int
    detail: str = ""

    def validate(self) -> None:
        if not self.obligation_id or not self.function:
            raise ReceiptVerificationError(
                "InvalidInvariant", "obligation requires non-empty id and function"
            )
        if self.kind not in _OBLIGATION_KINDS:
            raise ReceiptVerificationError(
                "InvalidInvariant", f"unknown obligation kind: {self.kind}"
            )
        if self.status not in _OBLIGATION_STATUSES:
            raise ReceiptVerificationError(
                "InvalidInvariant", f"unknown obligation status: {self.status}"
            )
        if self.elapsed_ms < 0:
            raise ReceiptVerificationError(
                "InvalidInvariant", "negative obligation elapsed_ms"
            )

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> ObligationRecord:
        return cls(
            obligation_id=str(data["obligation_id"]),
            function=str(data["function"]),
            kind=str(data["kind"]),
            status=str(data["status"]),
            solver=str(data["solver"]),
            elapsed_ms=int(data["elapsed_ms"]),
            detail=str(data.get("detail", "")),
        )


@dataclass(frozen=True)
class ResidualAssumption:
    assumption_id: str
    file: str
    line_start: int
    line_end: int
    reason: str
    approver: str

    def validate(self) -> None:
        if not self.assumption_id or not self.file or not self.reason or not self.approver:
            raise ReceiptVerificationError(
                "InvalidInvariant",
                "residual assumption requires assumption_id, file, reason, and approver",
            )
        if self.line_start < 1 or self.line_end < self.line_start:
            raise ReceiptVerificationError(
                "InvalidInvariant",
                f"invalid residual line span {self.line_start}..{self.line_end}",
            )

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> ResidualAssumption:
        return cls(
            assumption_id=str(data["assumption_id"]),
            file=str(data["file"]),
            line_start=int(data["line_start"]),
            line_end=int(data["line_end"]),
            reason=str(data["reason"]),
            approver=str(data["approver"]),
        )


@dataclass(frozen=True)
class ProofReceipt:
    target_name: str
    language: str
    assurance_level: str
    source_files: dict[str, str]
    source_closure_sha256: str
    spec_path: str
    spec_sha256: str
    verifier_tool: str
    verifier_version: str
    proved_count: int
    total_count: int
    verified_ratio: float
    vacuity_passed: bool
    anticheat_passed: bool
    obligations: tuple[ObligationRecord, ...]
    residual_assumptions: tuple[ResidualAssumption, ...] = ()
    # V4 receipts must bind to the exact ELF bytes lifted by the verifier.
    artifact_path: str | None = None
    artifact_sha256: str | None = None
    smt_seed: int = 42
    schema_version: int = 1

    def validate_invariants(self) -> None:
        if self.schema_version != 1:
            raise ReceiptVerificationError(
                "InvalidInvariant", f"unsupported schema_version: {self.schema_version}"
            )
        if self.language not in _SUPPORTED_LANGUAGES:
            raise ReceiptVerificationError(
                "InvalidInvariant", f"unsupported language: {self.language}"
            )
        if self.assurance_level not in ASSURANCE_ORDER:
            raise ReceiptVerificationError(
                "InvalidInvariant", f"unknown assurance_level: {self.assurance_level}"
            )
        if len(self.source_closure_sha256) != 64 or len(self.spec_sha256) != 64:
            raise ReceiptVerificationError(
                "InvalidInvariant", "SHA-256 digests must be 64 hex characters"
            )
        try:
            bytes.fromhex(self.source_closure_sha256)
            bytes.fromhex(self.spec_sha256)
        except ValueError as exc:
            raise ReceiptVerificationError("InvalidInvariant", "non-hex SHA-256 digest") from exc

        for ob in self.obligations:
            ob.validate()
        for res in self.residual_assumptions:
            res.validate()
        if self.assurance_level == "V4":
            if not self.artifact_path or not self.artifact_sha256:
                raise ReceiptVerificationError(
                    "InvalidInvariant", "V4 requires artifact_path and artifact_sha256"
                )
            if len(self.artifact_sha256) != 64:
                raise ReceiptVerificationError(
                    "InvalidInvariant", "artifact_sha256 must be a 64-character SHA-256 digest"
                )
            try:
                bytes.fromhex(self.artifact_sha256)
            except ValueError as exc:
                raise ReceiptVerificationError(
                    "InvalidInvariant", "artifact_sha256 is not hexadecimal"
                ) from exc

        if self.total_count != len(self.obligations):
            raise ReceiptVerificationError(
                "InvalidInvariant",
                f"total_count ({self.total_count}) != len(obligations) ({len(self.obligations)})",
            )
        actual_proved = sum(1 for ob in self.obligations if ob.status == "Proved")
        if self.proved_count != actual_proved:
            raise ReceiptVerificationError(
                "InvalidInvariant",
                f"proved_count ({self.proved_count}) != actual Proved obligations ({actual_proved})",
            )

        if self.assurance_level in _FULL_LEVELS:
            if not self.anticheat_passed:
                raise ReceiptVerificationError(
                    "AntiCheatFailed", f"{self.assurance_level} requires anticheat_passed=True"
                )
            if not self.vacuity_passed:
                raise ReceiptVerificationError(
                    "VacuousSpec", f"{self.assurance_level} requires vacuity_passed=True"
                )
            if self.residual_assumptions:
                raise ReceiptVerificationError(
                    "InvalidInvariant",
                    f"{self.assurance_level} forbids residual_assumptions; use PartialVerified",
                )
            if self.total_count < 1 or self.proved_count != self.total_count:
                raise ReceiptVerificationError(
                    "InvalidInvariant",
                    f"{self.assurance_level} requires 100% obligations Proved "
                    f"({self.proved_count}/{self.total_count})",
                )
            has_vacuity_ob = any(
                ob.kind == "vacuity_sat" and ob.status == "Proved" for ob in self.obligations
            )
            if not has_vacuity_ob:
                raise ReceiptVerificationError(
                    "VacuousSpec",
                    f"{self.assurance_level} requires at least one Proved vacuity_sat obligation",
                )
            if abs(self.verified_ratio - 1.0) > 1e-9:
                raise ReceiptVerificationError(
                    "InvalidInvariant",
                    f"{self.assurance_level} requires verified_ratio == 1.0",
                )
            if self.assurance_level == "V4":
                has_bin_ob = any(
                    ob.kind == "binary_equiv" and ob.status == "Proved"
                    for ob in self.obligations
                )
                if not has_bin_ob:
                    raise ReceiptVerificationError(
                        "InvalidInvariant",
                        "V4 requires at least one Proved binary_equiv obligation",
                    )

        elif self.assurance_level == "PartialVerified":
            if not self.anticheat_passed:
                raise ReceiptVerificationError(
                    "AntiCheatFailed", "PartialVerified requires anticheat_passed=True"
                )
            if not self.vacuity_passed:
                raise ReceiptVerificationError(
                    "VacuousSpec", "PartialVerified requires vacuity_passed=True"
                )
            if not self.residual_assumptions:
                raise ReceiptVerificationError(
                    "InvalidInvariant",
                    "PartialVerified requires explicit residual_assumptions",
                )
            residual_obs = sum(1 for ob in self.obligations if ob.status == "Residual")
            if residual_obs != len(self.residual_assumptions):
                raise ReceiptVerificationError(
                    "InvalidInvariant",
                    f"Residual obligations ({residual_obs}) must match "
                    f"residual_assumptions ({len(self.residual_assumptions)})",
                )
            if self.proved_count < 1 or self.proved_count >= self.total_count:
                raise ReceiptVerificationError(
                    "InvalidInvariant",
                    "PartialVerified must have 1 <= proved_count < total_count (never 100%)",
                )
            expected_ratio = round(self.proved_count / self.total_count, 6)
            if self.verified_ratio >= 1.0 or abs(self.verified_ratio - expected_ratio) > 1e-5:
                raise ReceiptVerificationError(
                    "InvalidInvariant",
                    f"PartialVerified verified_ratio ({self.verified_ratio}) must equal "
                    f"{expected_ratio} (< 1.0)",
                )

    def to_canonical_json(self) -> str:
        payload = dataclasses.asdict(self)
        payload["source_files"] = dict(sorted(self.source_files.items()))
        payload["obligations"] = [dataclasses.asdict(o) for o in self.obligations]
        payload["residual_assumptions"] = [
            dataclasses.asdict(r) for r in self.residual_assumptions
        ]
        return json.dumps(payload, sort_keys=True, separators=(",", ":"), ensure_ascii=True)

    def to_pretty_json(self) -> str:
        payload = json.loads(self.to_canonical_json())
        return json.dumps(payload, indent=2, sort_keys=True) + "\n"

    def receipt_sha256(self) -> str:
        return sha256_bytes(self.to_canonical_json().encode("utf-8"))

    def write(self, path: Path) -> None:
        self.validate_invariants()
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(self.to_pretty_json(), encoding="utf-8")

    @classmethod
    def from_dict(cls, data: dict[str, Any]) -> ProofReceipt:
        try:
            receipt = cls(
                schema_version=int(data.get("schema_version", 1)),
                target_name=str(data["target_name"]),
                language=str(data["language"]),
                assurance_level=str(data["assurance_level"]),
                source_files={str(k): str(v) for k, v in data["source_files"].items()},
                source_closure_sha256=str(data["source_closure_sha256"]),
                spec_path=str(data["spec_path"]),
                spec_sha256=str(data["spec_sha256"]),
                verifier_tool=str(data["verifier_tool"]),
                verifier_version=str(data["verifier_version"]),
                smt_seed=int(data.get("smt_seed", 42)),
                proved_count=int(data["proved_count"]),
                total_count=int(data["total_count"]),
                verified_ratio=float(data["verified_ratio"]),
                vacuity_passed=bool(data["vacuity_passed"]),
                anticheat_passed=bool(data["anticheat_passed"]),
                obligations=tuple(
                    ObligationRecord.from_dict(item) for item in data["obligations"]
                ),
                residual_assumptions=tuple(
                    ResidualAssumption.from_dict(item)
                    for item in data.get("residual_assumptions", ())
                ),
                artifact_path=(str(data["artifact_path"]) if data.get("artifact_path") else None),
                artifact_sha256=(str(data["artifact_sha256"]) if data.get("artifact_sha256") else None),
            )
        except (KeyError, TypeError, ValueError) as exc:
            raise ReceiptVerificationError("MalformedReceipt", f"invalid receipt JSON: {exc}") from exc
        receipt.validate_invariants()
        return receipt

    @classmethod
    def load(cls, path: Path) -> ProofReceipt:
        if not path.is_file():
            raise ReceiptVerificationError("MissingReceipt", f"receipt not found: {path}")
        try:
            raw = json.loads(path.read_text(encoding="utf-8"))
        except json.JSONDecodeError as exc:
            raise ReceiptVerificationError("MalformedReceipt", f"JSON error: {exc}") from exc
        if not isinstance(raw, dict):
            raise ReceiptVerificationError("MalformedReceipt", "receipt root must be an object")
        return cls.from_dict(raw)


def verify_receipt_freshness(
    receipt: ProofReceipt,
    root: Path,
    min_assurance: str | None = None,
    allow_partial: bool = False,
) -> None:
    """Verify structural invariants, live disk source hashes, spec hash, and assurance gate."""
    receipt.validate_invariants()
    root_resolved = root.resolve()

    live_map, live_closure = compute_closure_digest(root_resolved, receipt.source_files.keys())
    for rel_path, expected_hash in sorted(receipt.source_files.items()):
        actual_hash = live_map.get(rel_path)
        if actual_hash != expected_hash:
            raise ReceiptVerificationError(
                "StaleSource",
                f"source file drifted since proof: {rel_path} "
                f"(expected {expected_hash[:12]}…, got {(actual_hash or 'missing')[:12]}…)",
            )
    if live_closure != receipt.source_closure_sha256:
        raise ReceiptVerificationError(
            "StaleSource",
            "source_closure_sha256 does not match live source file map",
        )

    spec_full = (
        Path(receipt.spec_path)
        if Path(receipt.spec_path).is_absolute()
        else (root_resolved / receipt.spec_path)
    )
    if not spec_full.is_file():
        raise ReceiptVerificationError("MissingSpec", f"spec file missing: {receipt.spec_path}")
    live_spec_sha = sha256_file(spec_full)
    if live_spec_sha != receipt.spec_sha256:
        raise ReceiptVerificationError(
            "StaleSpec",
            f"spec file modified since proof: {receipt.spec_path} "
            f"(expected {receipt.spec_sha256[:12]}…, got {live_spec_sha[:12]}…)",
        )

    if receipt.assurance_level == "V4":
        artifact = Path(receipt.artifact_path) if Path(receipt.artifact_path).is_absolute() else root_resolved / receipt.artifact_path
        if not artifact.is_file():
            raise ReceiptVerificationError("MissingArtifact", f"V4 artifact missing: {receipt.artifact_path}")
        live_artifact_sha = sha256_file(artifact)
        if live_artifact_sha != receipt.artifact_sha256:
            raise ReceiptVerificationError(
                "StaleArtifact",
                f"V4 artifact drifted since proof: {receipt.artifact_path} "
                f"(expected {receipt.artifact_sha256[:12]}…, got {live_artifact_sha[:12]}…)",
            )

    if receipt.assurance_level == "PartialVerified" and not allow_partial:
        raise ReceiptVerificationError(
            "PartialNotAdmitted",
            f"target '{receipt.target_name}' is PartialVerified "
            f"({receipt.proved_count}/{receipt.total_count} proved, "
            f"{len(receipt.residual_assumptions)} residuals) and allow_partial=False",
        )

    if min_assurance is not None:
        if min_assurance not in ASSURANCE_ORDER:
            raise ReceiptVerificationError(
                "InvalidInvariant", f"unknown min_assurance: {min_assurance}"
            )
        if ASSURANCE_ORDER[receipt.assurance_level] < ASSURANCE_ORDER[min_assurance]:
            raise ReceiptVerificationError(
                "InsufficientAssurance",
                f"receipt level {receipt.assurance_level} < required {min_assurance}",
            )


def pack_elf_note(receipt: ProofReceipt) -> bytes:
    """Pack a validated ProofReceipt into a compact 64-byte `.note.cellproof` binary section."""
    receipt.validate_invariants()
    level_code = ASSURANCE_ORDER[receipt.assurance_level]
    flags = (
        (1 if receipt.anticheat_passed else 0)
        | (2 if receipt.vacuity_passed else 0)
        | (4 if bool(receipt.residual_assumptions) else 0)
    )
    if receipt.proved_count > 0xFFFF or receipt.total_count > 0xFFFF:
        raise ReceiptVerificationError("InvalidInvariant", "obligation count exceeds u16 cap")
    receipt_digest = bytes.fromhex(receipt.receipt_sha256())
    spec_prefix = bytes.fromhex(receipt.spec_sha256)[:16]
    packed = struct.pack(
        "<4sBBHHHI32s16s",
        NOTE_MAGIC,
        NOTE_VERSION,
        level_code,
        flags,
        receipt.proved_count,
        receipt.total_count,
        0,  # reserved u32 must be zero
        receipt_digest,
        spec_prefix,
    )
    assert len(packed) == NOTE_SIZE
    return packed


def unpack_elf_note(blob: bytes) -> dict[str, Any]:
    """Decode and validate a 64-byte `.note.cellproof` payload."""
    if len(blob) != NOTE_SIZE:
        raise ReceiptVerificationError(
            "MalformedNote", f"expected {NOTE_SIZE} bytes, got {len(blob)}"
        )
    (
        magic,
        version,
        level_code,
        flags,
        proved_u16,
        total_u16,
        reserved,
        receipt_digest,
        spec_prefix,
    ) = struct.unpack("<4sBBHHHI32s16s", blob)
    if magic != NOTE_MAGIC:
        raise ReceiptVerificationError("MalformedNote", "bad .note.cellproof magic")
    if version != NOTE_VERSION:
        raise ReceiptVerificationError("MalformedNote", f"unsupported note version {version}")
    if reserved != 0 or (flags & ~0x7) != 0:
        raise ReceiptVerificationError("MalformedNote", "non-zero reserved bits in .note.cellproof")
    if level_code not in _CODE_TO_LEVEL:
        raise ReceiptVerificationError("MalformedNote", f"unknown level code {level_code}")
    level = _CODE_TO_LEVEL[level_code]
    if level in _FULL_LEVELS:
        if (flags & 0x3) != 0x3 or (flags & 0x4) != 0 or total_u16 == 0 or proved_u16 != total_u16:
            raise ReceiptVerificationError(
                "MalformedNote", f"inconsistent flags/counts for {level} note"
            )
    elif level == "PartialVerified":
        if (flags & 0x7) != 0x7 or proved_u16 == 0 or proved_u16 >= total_u16:
            raise ReceiptVerificationError(
                "MalformedNote", "inconsistent flags/counts for PartialVerified note"
            )
    return {
        "version": version,
        "assurance_level": level,
        "anticheat_passed": bool(flags & 1),
        "vacuity_passed": bool(flags & 2),
        "has_residuals": bool(flags & 4),
        "proved_count": proved_u16,
        "total_count": total_u16,
        "receipt_sha256": receipt_digest.hex(),
        "spec_sha256_prefix": spec_prefix.hex(),
    }
