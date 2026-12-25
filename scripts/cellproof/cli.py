#!/usr/bin/env python3
"""Command-line interface for CellProof core operations (JSON-structured output)."""

from __future__ import annotations

import argparse
import dataclasses
import json
from pathlib import Path
import sys

from .anticheat import scan_file
from .receipt import (
    ProofReceipt,
    ReceiptVerificationError,
    pack_elf_note,
    unpack_elf_note,
    verify_receipt_freshness,
)
from .vacuity import ContractSpec, check_contract_non_vacuous


def _emit(payload: dict, as_json: bool) -> None:
    if as_json:
        print(json.dumps(payload, sort_keys=True))
    else:
        print(json.dumps(payload, indent=2, sort_keys=True))


def cmd_scan(args: argparse.Namespace) -> int:
    violations = []
    for raw in args.paths:
        p = Path(raw)
        targets = [f for f in sorted(p.rglob("*")) if f.is_file()] if p.is_dir() else [p]
        for target in targets:
            try:
                res = scan_file(
                    target,
                    language=args.language,
                    allow_unsafe_rust=args.allow_unsafe_rust,
                )
            except ValueError:
                if p.is_dir() and args.language is None:
                    continue
                raise
            violations.extend(dataclasses.asdict(v) for v in res.violations)
    passed = len(violations) == 0
    _emit({"passed": passed, "violation_count": len(violations), "violations": violations}, args.json)
    return 0 if passed else 1


def cmd_check_vacuity(args: argparse.Namespace) -> int:
    params = json.loads(args.params)
    spec = ContractSpec(
        function=args.function,
        params=params,
        requires_expr=args.requires,
    )
    res = check_contract_non_vacuous(spec)
    _emit(dataclasses.asdict(res), args.json)
    return 0 if res.satisfiable else 1


def cmd_verify_receipt(args: argparse.Namespace) -> int:
    try:
        receipt = ProofReceipt.load(Path(args.receipt))
        verify_receipt_freshness(
            receipt,
            Path(args.root),
            min_assurance=args.min_assurance,
            allow_partial=args.allow_partial,
        )
    except ReceiptVerificationError as exc:
        _emit(
            {"passed": False, "error_code": exc.code, "message": exc.detail},
            args.json,
        )
        return 1
    _emit(
        {
            "passed": True,
            "target_name": receipt.target_name,
            "language": receipt.language,
            "assurance_level": receipt.assurance_level,
            "proved_count": receipt.proved_count,
            "total_count": receipt.total_count,
            "verified_ratio": receipt.verified_ratio,
            "residual_count": len(receipt.residual_assumptions),
            "receipt_sha256": receipt.receipt_sha256(),
        },
        args.json,
    )
    return 0


def cmd_pack_note(args: argparse.Namespace) -> int:
    receipt = ProofReceipt.load(Path(args.receipt))
    blob = pack_elf_note(receipt)
    Path(args.out).write_bytes(blob)
    _emit({"written_bytes": len(blob), "out": args.out, **unpack_elf_note(blob)}, args.json)
    return 0


def cmd_unpack_note(args: argparse.Namespace) -> int:
    blob = Path(args.note).read_bytes()
    _emit(unpack_elf_note(blob), args.json)
    return 0


def cmd_summarize(args: argparse.Namespace) -> int:
    try:
        receipt = ProofReceipt.load(Path(args.receipt))
        if args.check_fresh:
            verify_receipt_freshness(
                receipt,
                Path(args.root),
                allow_partial=args.allow_partial,
            )
    except ReceiptVerificationError as exc:
        _emit(
            {"passed": False, "error_code": exc.code, "message": exc.detail},
            args.json,
        )
        return 1
    _emit(
        {
            "passed": True,
            "target_name": receipt.target_name,
            "language": receipt.language,
            "assurance_level": receipt.assurance_level,
            "verifier_tool": receipt.verifier_tool,
            "verifier_version": receipt.verifier_version,
            "proved_count": receipt.proved_count,
            "total_count": receipt.total_count,
            "verified_ratio": receipt.verified_ratio,
            "vacuity_passed": receipt.vacuity_passed,
            "anticheat_passed": receipt.anticheat_passed,
            "artifact_path": receipt.artifact_path,
            "artifact_sha256": receipt.artifact_sha256,
            "receipt_sha256": receipt.receipt_sha256(),
            "obligations": [dataclasses.asdict(o) for o in receipt.obligations],
            "residual_assumptions": [
                dataclasses.asdict(r) for r in receipt.residual_assumptions
            ],
        },
        args.json,
    )
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(prog="cellproof", description="CellProof verification core")
    parser.add_argument("--json", action="store_true", help="Emit compact single-line JSON record")
    sub = parser.add_subparsers(dest="subcmd", required=True)

    p_scan = sub.add_parser("scan", help="Run Layer-1 Anti-Cheat lexical scan")
    p_scan.add_argument("paths", nargs="+")
    p_scan.add_argument("--language", default=None)
    p_scan.add_argument("--allow-unsafe-rust", action="store_true")
    p_scan.set_defaults(func=cmd_scan)

    p_vac = sub.add_parser("check-vacuity", help="Verify precondition is satisfiable (non-vacuous)")
    p_vac.add_argument("--function", required=True)
    p_vac.add_argument("--params", default="{}", help='JSON map e.g. \'{"idx":"usize","len":"usize"}\'')
    p_vac.add_argument("--requires", required=True)
    p_vac.set_defaults(func=cmd_check_vacuity)

    p_ver = sub.add_parser("verify-receipt", help="Verify ProofReceipt invariants and freshness")
    p_ver.add_argument("receipt")
    p_ver.add_argument("--root", default=".")
    p_ver.add_argument("--min-assurance", default=None)
    p_ver.add_argument("--allow-partial", action="store_true")
    p_ver.set_defaults(func=cmd_verify_receipt)

    p_pack = sub.add_parser("pack-note", help="Pack 64-byte .note.cellproof binary payload")
    p_pack.add_argument("receipt")
    p_pack.add_argument("--out", required=True)
    p_pack.set_defaults(func=cmd_pack_note)

    p_unpack = sub.add_parser("unpack-note", help="Unpack 64-byte .note.cellproof binary payload")
    p_unpack.add_argument("note")
    p_unpack.set_defaults(func=cmd_unpack_note)

    p_sum = sub.add_parser(
        "summarize", help="Summarize a ProofReceipt including obligations and residuals"
    )
    p_sum.add_argument("receipt")
    p_sum.add_argument("--root", default=".")
    p_sum.add_argument("--check-fresh", action="store_true")
    p_sum.add_argument("--allow-partial", action="store_true")
    p_sum.set_defaults(func=cmd_summarize)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return int(args.func(args))


if __name__ == "__main__":
    sys.exit(main())
