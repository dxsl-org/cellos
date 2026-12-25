"""Command line for `cellos-sign`. See the package docstring for the threat model.

Exit codes: 0 ok · 1 policy violation (F1, tier class, Tier-1 closure or F5) ·
2 usage/config error · 3 signing refused or signature invalid.

Modes: `--check` (CI runs `--check --strict`), `--sign ELF...` (always strict,
plus the ELF tier gate; tightening findings are NOTEs) and `--write-baseline`
(lower the closure ceilings to the tree; never raises one).
"""

from __future__ import annotations

import argparse
import datetime as _dt
import os
import sys
from pathlib import Path

from . import allowlist as allowlist_mod
from . import policy, signing, tcb, tier_class, toolchain

EXIT_OK, EXIT_POLICY, EXIT_USAGE, EXIT_SIGNING = 0, 1, 2, 3


def _repo_root() -> Path:
    """The repo root, derived from this file's location (scripts/cellos_sign/)."""
    return Path(__file__).resolve().parent.parent.parent


def _report(result: policy.Result, status: toolchain.ToolchainStatus, quiet: bool) -> None:
    for tree in result.absent_trees:
        print(f"NOTE: {tree}/ is not checked out (CLI-only tree); its cells and reviewed "
              "records are not checked — `git submodule update --init --recursive`")
    if result.stale_entries:
        print("NOTE: allowlist entries overdue for re-review (past `review_by`, or "
              "older than `max_age_days` when they set none):")
        for line in result.stale_entries:
            print(f"  {line}")
    for key in result.unused_file_entries:
        print(f"NOTE: [[file]] {key} no longer contains unsafe — tighten the allowlist")
    for key in result.unused_crate_entries:
        print(f"NOTE: [[crate]] {key} is no longer needed — tighten the allowlist")
    if result.tier is not None:
        for label in result.tier.unused_exceptions:
            print(f"NOTE: [[tier_exception]] {label} covers no mismatch — delete or correct it")
    for note in result.tcb_notes:
        print(f"NOTE: Tier-1 closure: {note}")

    if status.skipped:
        print(f"SKIP: F5 — {status.detail}")
    elif not status.ok:
        print(f"FAIL: F5 — {status.detail}")
    elif not quiet:
        print(f"OK:   F5 — {status.detail}")

    f1 = [v for v in result.violations if v.layer not in ("tier-class", "tcb", "proof-receipt")]
    tier = [v for v in result.violations if v.layer == "tier-class"]
    closure = [v for v in result.violations if v.layer == "tcb"]
    proofs = [v for v in result.violations if v.layer == "proof-receipt"]
    if proofs:
        print("FAIL: proof-receipt — allowlist entry carries a missing, stale, or insufficient")
        print("      mathematical ProofReceipt:")
        for violation in sorted(proofs, key=lambda v: (v.crate, v.path)):
            print(f"  {violation}")
    if f1:
        print("FAIL: F1 — Cells must be #![forbid(unsafe_code)] (Spec 16 §6). Either")
        print("      remove the unsafe / add the attribute, or add a reviewed entry to")
        print("      scripts/unsafe-allowlist.toml with reason, approver and date:")
        for violation in sorted(f1, key=lambda v: (v.layer, v.path)):
            print(f"  {violation}")
    elif not quiet:
        print(f"OK:   F1 — {result.crates_scanned} crates and {result.files_scanned} files "
              f"scanned; unsafe confined to {len(result.unsafe_files)} allowlisted files")
    if tier:
        print("FAIL: tier class — a crate with a `c-ffi` or `legacy-raw-ptr` allowlist entry")
        print("      must declare manifest class FFI or UNTRUSTED (Tier 2), or carry a")
        print("      reviewed [[tier_exception]] in scripts/unsafe-allowlist.toml; a file")
        print("      with an `extern` block needs class `c-ffi`; cells/ package names are unique:")
        for violation in sorted(tier, key=lambda v: (v.crate, v.detail)):
            print(f"  {violation}")
    elif not quiet and result.tier is not None:
        gated = [r for r in result.tier.records.values() if r.triggers]
        print(f"OK:   tier class — {len(gated)} crates hold c-ffi/legacy-raw-ptr entries: "
              f"{sum(r.tier == 2 for r in gated)} Tier 2, "
              f"{len(result.tier.used_exceptions)} signed tier exception(s)")
    if closure:
        print("FAIL: Tier-1 closure — code linked into Tier-1 cells exceeds or no longer")
        print(f"      matches its reviewed ceilings in {tcb.BASELINE_PATH} /")
        print(f"      {tcb.CLOSURE_PATH} (regenerate with scripts/gen-tier1-closure.py;")
        print("      lower ceilings with `cellos-sign --write-baseline`):")
        for violation in sorted(closure, key=lambda v: (v.crate, v.path)):
            print(f"  {violation}")
    elif not quiet and result.tcb is not None:
        r = result.tcb
        print(f"OK:   Tier-1 closure — {len(r.per_package)} in-tree crates, "
              f"{len(r.per_file)} files at their ceilings; Tier-1 total "
              f"{r.total.unsafe} unsafe / {r.total.attrs} attrs (cells {r.cells.unsafe}/"
              f"{r.cells.attrs} + closure {r.closure.unsafe}/{r.closure.attrs}); "
              f"{r.thirdparty_pins} third-party pins")


def _check(args: argparse.Namespace, signing_run: bool = False
           ) -> tuple[int, policy.Result | None, allowlist_mod.Allowlist | None]:
    """F1, tier class, closure and F5. Pure source parsing: no build, no network
    (the closure file is generated and drift-checked in CI)."""
    repo = args.repo
    try:
        allow = allowlist_mod.load(repo, args.allowlist)
    except allowlist_mod.AllowlistError as exc:
        print(f"FAIL: {exc}", file=sys.stderr)
        return EXIT_USAGE, None, None
    try:
        closure = tcb.load_closure(repo)
        baseline = tcb.load_baseline(repo)
    except tcb.TcbError as exc:
        print(f"FAIL: {exc}", file=sys.stderr)
        return EXIT_USAGE, None, None

    result = policy.check(repo, allow, today=_dt.date.today(),
                          strict=getattr(args, "strict", False),
                          closure=closure, baseline=baseline, signing=signing_run)
    status = toolchain.check(repo)
    _report(result, status, args.quiet)

    if not result.ok:
        return EXIT_POLICY, result, allow
    if not status.ok:
        return EXIT_POLICY, result, allow
    if status.skipped and args.strict:
        print("FAIL: --strict requires F5 to be verified, but it was skipped",
              file=sys.stderr)
        return EXIT_POLICY, result, allow
    return EXIT_OK, result, allow


def run_check(args: argparse.Namespace) -> int:
    """F1, tier class, closure and F5 with no signing."""
    return _check(args)[0]


def _check_before_signing(args: argparse.Namespace, targets: list[Path],
                          aliases: dict[Path, str] | None = None) -> int:
    """The strict tree check, then the tier gate on each target's own manifest.

    Strictness is imposed here rather than left to the caller: the signature is
    defined as attesting that the pipeline enforced F1 *and* F5, so a host that
    cannot verify F5 must refuse to sign instead of printing `SKIP` and signing
    anyway. A build script cannot forget a flag it does not have to pass.
    """
    args.strict = True
    code, result, allow = _check(args, signing_run=True)
    if code == EXIT_OK:
        refusals = tier_class.elf_gate(targets, result.crates, result.tier, allow, aliases)
        if result.absent_trees:
            refusals += _unattributed(targets, result.crates, aliases, result.absent_trees)
        if refusals:
            print("FAIL: tier class (binary) — the manifest in the ELF, which the kernel "
                  "reads, puts a gated or unattributable binary in Tier 1:")
            for refusal in refusals:
                print(f"  {refusal}")
            code = EXIT_POLICY
    if code != EXIT_OK:
        sys.stdout.flush()  # keep the refusal below the findings it refers to
        print("REFUSED: not signing — the F1/F5 check above did not pass.", file=sys.stderr)
    return code


def _unattributed(targets: list[Path], crates: list, aliases: dict[Path, str] | None,
                  absent: list[str]) -> list[str]:
    """Targets no checked-out cell crate builds, on a tree missing `absent`.

    The ELF gate passes a Tier-2 manifest without attributing the binary; on a
    full tree F1 has scanned every crate that could have built it. Without the
    gui/ submodule its crates were never scanned, so here every target, Tier 2
    included, must be a binary of a crate that is on disk.
    """
    names = {name for crate in crates for name in crate.bins}
    aliases = aliases or {}
    refusals = []
    for target in targets:
        name = aliases.get(Path(target).resolve()) or os.path.basename(target)
        if name not in names and name.removesuffix(".elf") not in names:
            refusals.append(
                f"{target}: no checked-out cells/ crate builds `{name}` and "
                f"{', '.join(t + '/' for t in absent)} is not checked out, so F1 never "
                "scanned its source — `git submodule update --init --recursive`")
    return refusals


def _parse_aliases(pairs: list[str] | None, targets: list[Path]) -> dict[Path, str] | None:
    """`--as ELF=BIN` values keyed by resolved path; None (after a message) if one
    is malformed or names no `--sign` target, since an alias that attributes
    nothing would let the caller believe a renamed copy was held to its crate."""
    resolved = {t.resolve() for t in targets}
    aliases: dict[Path, str] = {}
    for pair in pairs or ():
        elf, sep, name = pair.rpartition("=")
        path = Path(elf).resolve() if elf else None
        if not sep or not name or path is None:
            print(f"error: --as expects ELF=BIN, got {pair!r}", file=sys.stderr)
            return None
        if path not in resolved:
            print(f"error: --as {pair!r} names no --sign target", file=sys.stderr)
            return None
        if aliases.setdefault(path, name) != name:
            print(f"error: --as gives {elf} two names", file=sys.stderr)
            return None
    return aliases


def run_sign(args: argparse.Namespace) -> int:
    """Check, then sign. There is no path to the signing call that skips the check."""
    targets = [Path(p) for p in args.targets]
    aliases = _parse_aliases(getattr(args, "aliases", None), targets)
    if aliases is None:
        return EXIT_USAGE
    check_code = _check_before_signing(args, targets, aliases)
    if check_code != EXIT_OK:
        return check_code
    try:
        signing.sign_and_verify(args.repo, targets, args.objcopy, args.seed_hex)
    except signing.SigningRefused as exc:
        print(f"REFUSED: {exc}", file=sys.stderr)
        return EXIT_SIGNING
    except (OSError, AssertionError) as exc:
        print(f"FAIL: signing failed — {exc}", file=sys.stderr)
        return EXIT_SIGNING
    key = "prod" if args.seed_hex else "dev"
    print(f"OK:   signed {len(args.targets)} cell(s) with the {key} key after a passing F1/F5 check")
    return EXIT_OK


def sign_route(repo: Path, route: str, candidate_root: Path, targets: list[Path],
               objcopy: str) -> int:
    """Check, then dev-key sign a batch on a named candidate route (Phase 10 S10-2a).

    Python API only: the command line has no route option, so the CLI cannot reach
    a route. The same strict check and ELF tier gate as `run_sign` run first; the
    route itself is authenticated by `signing.route_admits` (table, recipe binding,
    pin, root).
    """
    args = argparse.Namespace(repo=repo, allowlist=allowlist_mod.DEFAULT_PATH, quiet=True,
                              strict=True)
    targets = [Path(t) for t in targets]
    check_code = _check_before_signing(args, targets)
    if check_code != EXIT_OK:
        return check_code
    try:
        signing.sign_and_verify(repo, targets, objcopy, None,
                                route=signing.Route(route, Path(candidate_root)))
    except signing.SigningRefused as exc:
        print(f"REFUSED: {exc}", file=sys.stderr)
        return EXIT_SIGNING
    except (OSError, AssertionError) as exc:
        print(f"FAIL: signing failed — {exc}", file=sys.stderr)
        return EXIT_SIGNING
    print(f"OK:   signed {len(targets)} cell(s) with the dev key on route {route} "
          "after a passing F1/F5 check")
    return EXIT_OK


def run_write_baseline(args: argparse.Namespace) -> int:
    """Lower every closure ceiling that sits above the tree; never raise one."""
    repo = args.repo
    absent = policy.absent_trees(repo)
    if absent:
        print(f"FAIL: --write-baseline needs the full tree; not checked out: "
              f"{', '.join(t + '/' for t in absent)} (`git submodule update --init "
              "--recursive`) — lowering the ceilings without it would fail the full tree",
              file=sys.stderr)
        return EXIT_USAGE
    try:
        allow = allowlist_mod.load(repo, args.allowlist)
        closure = tcb.load_closure(repo)
        baseline = tcb.load_baseline(repo)
    except (allowlist_mod.AllowlistError, tcb.TcbError) as exc:
        print(f"FAIL: {exc}", file=sys.stderr)
        return EXIT_USAGE
    result = policy.check(repo, allow, closure=closure, baseline=baseline)
    path = repo / tcb.BASELINE_PATH
    before = path.read_text(encoding="utf-8")
    after = tcb.lowered_baseline(before, result.tcb)
    if after == before:
        print(f"{tcb.BASELINE_PATH}: no ceiling is above the tree; nothing to lower")
        return EXIT_OK
    path.write_text(after, encoding="utf-8")
    try:  # the rewrite must parse and be no looser than the reviewed file
        problems = tcb.never_raised(baseline, tcb.load_baseline(repo))
    except tcb.TcbError as exc:
        problems = [str(exc)]
    if problems:
        path.write_text(before, encoding="utf-8")
        print(f"FAIL: --write-baseline would loosen {tcb.BASELINE_PATH}; left unchanged: "
              + "; ".join(problems), file=sys.stderr)
        return EXIT_USAGE
    print(f"wrote {tcb.BASELINE_PATH}: ceilings lowered to the tree; review and commit the diff")
    return EXIT_OK


def build_parser() -> argparse.ArgumentParser:
    from . import __doc__ as package_doc

    parser = argparse.ArgumentParser(
        prog="cellos-sign",
        description=package_doc,
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument("--repo", type=Path, default=_repo_root(),
                        help="repository root (default: inferred from this script)")
    parser.add_argument("--allowlist", default=allowlist_mod.DEFAULT_PATH,
                        help=f"allowlist path, repo-relative (default: {allowlist_mod.DEFAULT_PATH})")
    parser.add_argument("--quiet", action="store_true",
                        help="print only warnings and failures")
    parser.add_argument("--strict", action="store_true",
                        help="treat an unverifiable F5 check as a failure "
                             "(always on for --sign)")
    parser.add_argument("--check", action="store_true",
                        help="run the F1 + F5 check and exit without signing")
    parser.add_argument("--sign", dest="targets", nargs="+", metavar="ELF",
                        help="check, then sign these ELFs in place and re-verify")
    parser.add_argument("--as", dest="aliases", action="append", metavar="ELF=BIN",
                        help="with --sign: hold a renamed ELF to the cells/ binary target "
                             "BIN (a Tier-1 ELF whose file name is no such target is refused "
                             "without one); repeatable")
    parser.add_argument("--write-baseline", action="store_true",
                        help=f"lower the ceilings in {tcb.BASELINE_PATH} to the tree "
                             "(never raises one) and exit")
    parser.add_argument("--objcopy", default=os.environ.get("OBJCOPY", "objcopy"),
                        help="cross objcopy for the target architecture ($OBJCOPY)")
    parser.add_argument("--seed-hex", default=None,
                        help="32-byte hex seed for a production key (CI only; "
                             "default: the reproducible dev key)")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if [bool(args.check), bool(args.targets), args.write_baseline].count(True) != 1:
        print("error: pass exactly one of --check, --sign ELF... or --write-baseline",
              file=sys.stderr)
        return EXIT_USAGE
    if args.aliases and not args.targets:
        print("error: --as applies only to --sign", file=sys.stderr)
        return EXIT_USAGE
    if args.write_baseline:
        return run_write_baseline(args)
    return run_check(args) if args.check else run_sign(args)
