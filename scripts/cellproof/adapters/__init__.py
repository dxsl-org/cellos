"""Multi-language verification adapters returning typed obligation & counterexample records."""

from __future__ import annotations

from dataclasses import dataclass
from typing import Any

from ..receipt import ObligationRecord
from ..subsets import OutOfSubsetFinding


@dataclass(frozen=True)
class CounterexampleRecord:
    function: str
    file: str
    line: int
    property_violated: str
    inputs: dict[str, Any]
    trace_summary: str


@dataclass(frozen=True)
class AdapterVerifyResult:
    status: str  # "Proved" | "Counterexample" | "SubsetRefused" | "AntiCheatBlocked" | "VacuousSpec" | "Timeout" | "ToolUnavailable" | "Failed"
    assurance_level: str  # "V0" | "V1" | "V2" | "V3"
    obligations: tuple[ObligationRecord, ...]
    counterexamples: tuple[CounterexampleRecord, ...]
    subset_findings: tuple[OutOfSubsetFinding, ...]
    verifier_tool: str
    verifier_version: str
    raw_output: str = ""
    # Binary adapters bind their receipt to the exact artifact they verified.
    artifact_path: str | None = None
    artifact_sha256: str | None = None
