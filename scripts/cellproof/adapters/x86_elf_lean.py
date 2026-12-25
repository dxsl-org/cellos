"""Intel x86-64 ELF64 `.text` Binary Verification Adapter (`V4` on Lean 4 `bv_decide`).

Extracts compiled machine instructions of a target symbol from an `x86_64` ELF64 binary
(`e_machine == 62`), lifts them into `CellProofX86.Instr` (failing closed via `Instr.unsupported`
on any unmodeled opcode or memory side effect), and proves equivalence against a Lean 4
specification under `lake env lean --trust=0` with `#print axioms` audit (`0 sorryAx`).
"""

from __future__ import annotations

from pathlib import Path
import re
import struct
import tempfile

from ..anticheat import audit_lean_axioms, scan_file
from ..receipt import ObligationRecord, sha256_bytes
from ..runner import RunnerLimits, run_bounded
from ..vacuity import ContractSpec, check_contract_non_vacuous
from . import AdapterVerifyResult, CounterexampleRecord

X86_LEAN_PKG_DIR = Path(__file__).resolve().parents[3] / "tools/proofs/x86-elf-lean"

_REG64_MAP: dict[str, str] = {
    "rax": "rax", "rcx": "rcx", "rdx": "rdx", "rbx": "rbx",
    "rsp": "rsp", "rbp": "rbp", "rsi": "rsi", "rdi": "rdi",
    "r8": "r8", "r9": "r9", "r10": "r10", "r11": "r11",
    "r12": "r12", "r13": "r13", "r14": "r14", "r15": "r15",
}
_REG32_MAP: dict[str, str] = {
    "eax": "rax", "ecx": "rcx", "edx": "rdx", "ebx": "rbx",
    "esp": "rsp", "ebp": "rbp", "esi": "rsi", "edi": "rdi",
    "r8d": "r8", "r9d": "r9", "r10d": "r10", "r11d": "r11",
    "r12d": "r12", "r13d": "r13", "r14d": "r14", "r15d": "r15",
}
_REG8_MAP: dict[str, str] = {
    "al": "rax", "cl": "rcx", "dl": "rdx", "bl": "rbx",
    "spl": "rsp", "bpl": "rbp", "sil": "rsi", "dil": "rdi",
    "r8b": "r8", "r9b": "r9", "r10b": "r10", "r11b": "r11",
    "r12b": "r12", "r13b": "r13", "r14b": "r14", "r15b": "r15",
}
_COND_ALIASES: dict[str, str] = {
    "e": "e", "z": "e",
    "ne": "ne", "nz": "ne",
    "b": "b", "c": "b", "nae": "b",
    "ae": "ae", "nb": "ae", "nc": "ae",
    "be": "be", "na": "be",
    "a": "a", "nbe": "a",
    "l": "l", "nge": "l",
    "ge": "ge", "nl": "ge",
    "le": "le", "ng": "le",
    "g": "g", "nle": "g",
}

_SYM_HDR_RE = re.compile(r"^([0-9a-fA-F]+)\s+<([^>]+)>:\s*$")
_INSN_LINE_RE = re.compile(r"^\s*([0-9a-fA-F]+):\s+([0-9a-fA-F ]+?)\s{2,}([a-zA-Z0-9_]+)(?:\s+(.*))?$")


def _check_elf64_x86_64(elf_bytes: bytes) -> str | None:
    if len(elf_bytes) < 0x40 or elf_bytes[:4] != b"\x7fELF" or elf_bytes[4] != 2 or elf_bytes[5] != 1:
        return "not a 64-bit little-endian ELF binary"
    (machine,) = struct.unpack_from("<H", elf_bytes, 0x12)
    if machine != 62:
        return f"ELF e_machine is {machine}, expected 62 (EM_X86_64)"
    return None


def _parse_reg_and_width(tok: str) -> tuple[str, str] | None:
    t = tok.strip().lower()
    if t in _REG64_MAP:
        return (".w64", f".{_REG64_MAP[t]}")
    if t in _REG32_MAP:
        return (".w32", f".{_REG32_MAP[t]}")
    return None


def _parse_operand(tok: str) -> str | None:
    t = tok.strip().lower()
    if "[" in t or "]" in t or "ptr" in t:
        return None
    rw = _parse_reg_and_width(t)
    if rw is not None:
        return f"(.reg {rw[1]})"
    try:
        val = int(t, 0) & ((1 << 64) - 1)
        return f"(.imm {val}#64)"
    except ValueError:
        return None


_RUST_HASH_SUFFIX_RE = re.compile(r"::h[0-9a-f]{16}$")


def _parse_objdump_blocks(
    disasm_text: str,
) -> list[tuple[int, str, list[tuple[int, str, str]]]]:
    """Split `objdump -d -M intel` output into `(start_addr, symbol, insns)` blocks."""
    blocks: list[tuple[int, str, list[tuple[int, str, str]]]] = []
    cur: tuple[int, str] | None = None
    cur_insns: list[tuple[int, str, str]] = []

    for line in disasm_text.splitlines():
        m_hdr = _SYM_HDR_RE.match(line.strip())
        if m_hdr:
            if cur is not None:
                blocks.append((cur[0], cur[1], cur_insns))
            cur = (int(m_hdr.group(1), 16), m_hdr.group(2))
            cur_insns = []
            continue
        if cur is not None:
            m_ins = _INSN_LINE_RE.match(line)
            if m_ins:
                addr = int(m_ins.group(1), 16)
                mnem = m_ins.group(3).strip().lower()
                ops = (m_ins.group(4) or "").split("#")[0].split("<")[0].strip()
                cur_insns.append((addr, mnem, ops))
    if cur is not None:
        blocks.append((cur[0], cur[1], cur_insns))
    return blocks


def select_symbol_block(
    disasm_text: str,
    symbol_query: str,
    demangled_text: str | None = None,
) -> tuple[str, list[tuple[int, str, str]]]:
    """Select exactly one symbol block, failing closed on a missing or ambiguous name.

    A block matches if its raw (mangled) name equals `symbol_query`, or if its demangled name,
    with any Rust `::h<hash>` suffix removed, equals it. Substring matches are never accepted:
    they could silently verify a different function.
    """
    blocks = _parse_objdump_blocks(disasm_text)
    # Relocatable objects restart every section at address 0, so pair raw and demangled blocks
    # by position (objdump prints both in the same order), never by address.
    demangled: dict[int, str] = {}
    if demangled_text is not None:
        dem_blocks = _parse_objdump_blocks(demangled_text)
        if len(dem_blocks) == len(blocks):
            for i, (_, name, _) in enumerate(dem_blocks):
                demangled[i] = _RUST_HASH_SUFFIX_RE.sub("", name)
        else:
            # `objdump -C` can coalesce aliases and omit local/compiler-generated
            # blocks, so positional pairing with the raw listing is not reliable.
            # The demangled listing still carries the exact instruction bytes; use
            # it directly when its symbol table shape differs, but retain exact
            # matching and ambiguity rejection below.
            demangled_matches = [
                b for b in dem_blocks
                if _RUST_HASH_SUFFIX_RE.sub("", b[1]) == symbol_query
            ]
            if len(demangled_matches) == 1:
                _, name, insns = demangled_matches[0]
                return name, insns
            if len(demangled_matches) > 1:
                names = ", ".join(f"{b[1]}@{b[0]:#x}" for b in demangled_matches)
                raise ValueError(f"symbol '{symbol_query}' is ambiguous: {names}")

    matched = [
        (i, b) for i, b in enumerate(blocks)
        if b[1] == symbol_query or demangled.get(i) == symbol_query
    ]
    if not matched:
        raise ValueError(f"symbol '{symbol_query}' not found in ELF disassembly (exact match required)")
    if len(matched) > 1:
        names = ", ".join(f"{b[1]}@{b[0]:#x}" for _, b in matched)
        raise ValueError(f"symbol '{symbol_query}' is ambiguous: {names}")
    _, (_, sym_name, raw_insns) = matched[0]
    if not raw_insns:
        raise ValueError(f"symbol '{sym_name}' contains zero instructions")
    return sym_name, raw_insns


def lift_objdump_symbol_to_lean(
    disasm_text: str,
    symbol_query: str,
    demangled_text: str | None = None,
) -> tuple[str, list[str]]:
    """Extract `symbol_query` from `objdump -d -M intel` output and lift to Lean `List Instr`."""
    sym_name, raw_insns = select_symbol_block(disasm_text, symbol_query, demangled_text)

    addr_to_pc = {addr: idx for idx, (addr, _, _) in enumerate(raw_insns)}
    lean_items: list[str] = []

    for pc, (_addr, mnem, ops) in enumerate(raw_insns):
        args = [a.strip() for a in ops.split(",") if a.strip()] if ops else []
        if mnem in ("nop", "endbr64", "fnop") or mnem.startswith("nop"):
            lean_items.append(".nop")
            continue
        if mnem in ("ret", "retq") and not args:
            lean_items.append(".ret")
            continue
        if mnem == "push" and len(args) == 1:
            rw = _parse_reg_and_width(args[0])
            if rw is not None and rw[0] == ".w64":
                lean_items.append(f".push {rw[1]}")
                continue
        if mnem == "pop" and len(args) == 1:
            rw = _parse_reg_and_width(args[0])
            if rw is not None and rw[0] == ".w64":
                lean_items.append(f".pop {rw[1]}")
                continue
        if mnem == "not" and len(args) == 1:
            rw = _parse_reg_and_width(args[0])
            if rw is not None:
                lean_items.append(f".not_ {rw[0]} {rw[1]}")
                continue
        if mnem == "lea" and len(args) == 2:
            dst_rw = _parse_reg_and_width(args[0])
            m_lea = re.match(
                r"^\[([a-z0-9]+)(?:\s*\+\s*([a-z0-9]+)(?:\s*\*\s*([1248]))?)?(?:\s*([+-])\s*(0x[0-9a-fA-F]+|\d+))?\]$",
                args[1].strip().lower(),
            )
            if dst_rw is not None and m_lea is not None and m_lea.group(1) in _REG64_MAP:
                base_r = f".{_REG64_MAP[m_lea.group(1)]}"
                idx_tok = m_lea.group(2)
                if idx_tok is None:
                    idx_opt = "none"
                    scale_v = 1
                elif idx_tok in _REG64_MAP:
                    idx_opt = f"(some .{_REG64_MAP[idx_tok]})"
                    scale_v = int(m_lea.group(3) or "1")
                else:
                    idx_opt = ""
                    scale_v = 0
                if idx_opt:
                    disp_raw = int(m_lea.group(5), 0) if m_lea.group(5) else 0
                    if m_lea.group(4) == "-":
                        disp_raw = (-disp_raw) & ((1 << 64) - 1)
                    else:
                        disp_raw &= (1 << 64) - 1
                    lean_items.append(
                        f".lea {dst_rw[0]} {dst_rw[1]} {base_r} {idx_opt} {scale_v}#64 {disp_raw}#64"
                    )
                    continue
        if mnem in ("mov", "movabs", "movzx") and len(args) == 2:
            dst_rw = _parse_reg_and_width(args[0])
            if dst_rw is not None:
                if mnem == "movzx" and args[1].strip().lower() in _REG8_MAP:
                    src_r = f".{_REG8_MAP[args[1].strip().lower()]}"
                    lean_items.append(f".movzx {dst_rw[0]} .w8 {dst_rw[1]} {src_r}")
                    continue
                src_op = _parse_operand(args[1])
                if src_op is not None:
                    lean_items.append(f".mov {dst_rw[0]} {dst_rw[1]} {src_op}")
                    continue
        if mnem in ("add", "sub", "and", "or", "xor", "cmp", "test") and len(args) == 2:
            dst_rw = _parse_reg_and_width(args[0])
            src_op = _parse_operand(args[1])
            if dst_rw is not None and src_op is not None:
                lean_ctor = {"and": "and_", "or": "or_", "xor": "xor_"}.get(mnem, mnem)
                lean_items.append(f".{lean_ctor} {dst_rw[0]} {dst_rw[1]} {src_op}")
                continue
        if mnem in ("shl", "shr") and len(args) == 2:
            dst_rw = _parse_reg_and_width(args[0])
            try:
                imm_v = int(args[1], 0) & 63
            except ValueError:
                imm_v = -1
            if dst_rw is not None and imm_v >= 0:
                lean_items.append(f".{mnem} {dst_rw[0]} {dst_rw[1]} {imm_v}#64")
                continue
        if mnem.startswith("cmov") and len(args) == 2:
            cc = _COND_ALIASES.get(mnem[4:])
            dst_rw = _parse_reg_and_width(args[0])
            src_rw = _parse_reg_and_width(args[1])
            if cc is not None and dst_rw is not None and src_rw is not None:
                lean_items.append(f".cmov .{cc} {dst_rw[0]} {dst_rw[1]} {src_rw[1]}")
                continue
        if mnem.startswith("set") and len(args) == 1:
            cc = _COND_ALIASES.get(mnem[3:])
            r8 = _REG8_MAP.get(args[0].strip().lower())
            if cc is not None and r8 is not None:
                lean_items.append(f".setcc .{cc} .{r8}")
                continue
        if mnem == "jmp" and len(args) == 1:
            try:
                tgt_addr = int(args[0], 16)
            except ValueError:
                tgt_addr = -1
            if tgt_addr in addr_to_pc:
                lean_items.append(f".jmp {addr_to_pc[tgt_addr]}")
                continue
        if mnem.startswith("j") and mnem != "jmp" and len(args) == 1:
            cc = _COND_ALIASES.get(mnem[1:])
            try:
                tgt_addr = int(args[0], 16)
            except ValueError:
                tgt_addr = -1
            if cc is not None and tgt_addr in addr_to_pc:
                lean_items.append(f".jcc .{cc} {addr_to_pc[tgt_addr]}")
                continue

        # Fail closed on ANY unmodeled instruction or addressing mode!
        lean_items.append(f".unsupported {pc}")

    return sym_name, lean_items


_LEAN_IMPORT_LINE_RE = re.compile(r"(?m)^\s*import\s+\S+\s*$")
_LEAN_IDENT_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_']*(?:\.[A-Za-z_][A-Za-z0-9_']*)*$")
_SPEC_REQUIRED_DEFS = ("cellproofFuel", "cellproofPre", "cellproofPost")
_MAX_SYSV_ARGS = 6
_SYSV_ARG_REGS = ("rdi", "rsi", "rdx", "rcx", "r8", "r9")


def _strip_imports(src: str) -> str:
    return _LEAN_IMPORT_LINE_RE.sub("", src)


def _witness_literal(value: object) -> str:
    try:
        iv = int(value)  # type: ignore[arg-type]
    except (TypeError, ValueError):
        iv = 0
    return f"{iv & ((1 << 64) - 1)}#64"


def build_v4_statement(arity: int) -> str:
    """The V4 theorem statement, generated by CellProof (never by the proof author).

    For every entry state `s0` (all non-argument registers and flags arbitrary) and every argument
    tuple meeting the locked precondition, the lifted machine code returns, with the System V ABI
    respected, exactly the locked postcondition.
    """
    if not 0 <= arity <= _MAX_SYSV_ARGS:
        raise ValueError(f"V4 supports 0..{_MAX_SYSV_ARGS} integer arguments, got {arity}")
    args = [f"a{i}" for i in range(arity)]
    binders = f" ({' '.join(args)} : BitVec 64)" if args else ""
    applied = " ".join(args)
    if args:
        fields = ", ".join(f"{_SYSV_ARG_REGS[i]} := a{i}" for i in range(arity))
        init = f"{{ CellProofX86.entryState s0 with {fields} }}"
    else:
        init = "(CellProofX86.entryState s0)"
    pre = f"CellProofSpec.cellproofPre {applied}".rstrip()
    post = f"CellProofSpec.cellproofPost {applied}".rstrip()
    return (
        "@[simp] def cellproofStatement : Prop :=\n"
        f"  ∀ (s0 : CellProofX86.MachineState){binders},\n"
        f"    {pre} = true →\n"
        f"    CellProofX86.runFrom _root_.liftedElfProg CellProofSpec.cellproofFuel {init} =\n"
        f"      (true, {post})\n"
    )


def build_v4_driver(
    *,
    resolved_sym: str,
    lifted_insns: list[str],
    spec_src: str,
    proof_src: str,
    theorem_name: str,
    params: list[str],
    witness: dict[str, object],
) -> str:
    """Assemble the checker module: lifted program, locked spec, generated statement, proof."""
    prog_literal = "[ " + ", ".join(lifted_insns) + " ]"
    pre_args = " ".join(_witness_literal(witness.get(p, 0)) for p in params)
    nonvacuous = (
        f"theorem cellproof_nonvacuous : CellProofSpec.cellproofPre {pre_args} = true := by decide\n"
    ).replace("cellproofPre  =", "cellproofPre =")
    return (
        "import Std.Tactic.BVDecide\n"
        "import CellProofX86\n"
        "open CellProofX86\n\n"
        f"-- Lifted directly from ELF64 x86_64 symbol `{resolved_sym}`\n"
        f"@[simp] def liftedElfProg : List Instr := {prog_literal}\n\n"
        "namespace CellProofSpec\n"
        "open CellProofX86\n"
        f"{_strip_imports(spec_src)}\n"
        "end CellProofSpec\n\n"
        f"{build_v4_statement(len(params))}\n"
        f"{nonvacuous}\n"
        "namespace CellProofUser\n"
        "open CellProofX86\n"
        f"{_strip_imports(proof_src)}\n"
        "end CellProofUser\n\n"
        f"theorem cellproof_check : _root_.cellproofStatement := CellProofUser.{theorem_name}\n"
        "#print axioms cellproof_check\n"
        "#print axioms cellproof_nonvacuous\n"
    )


def _v4_fail(status: str, tool: str, raw: str, obligations: tuple[ObligationRecord, ...] = (),
             cexs: tuple[CounterexampleRecord, ...] = ()) -> AdapterVerifyResult:
    return AdapterVerifyResult(
        status=status,
        assurance_level="V0",
        obligations=obligations,
        counterexamples=cexs,
        subset_findings=(),
        verifier_tool=tool,
        verifier_version="lean4" if tool.startswith("lean4") else "1.0",
        raw_output=raw,
    )


def _lean_search_path(lim: RunnerLimits) -> str | None:
    """`LEAN_PATH` of the CellProofX86 package, as `lake env` sets it."""
    probe = run_bounded(
        ["lake", "env", "printenv", "LEAN_PATH"], cwd=X86_LEAN_PKG_DIR, limits=lim
    )
    if probe.status != "Success":
        return None
    return probe.stdout.strip()


def verify_x86_elf_symbol_v4(
    elf_path: Path,
    symbol: str,
    spec_lean_path: Path,
    proof_lean_path: Path,
    theorem_name: str,
    contract: ContractSpec,
    *,
    limits: RunnerLimits | None = None,
) -> AdapterVerifyResult:
    """Disassemble `symbol` from `elf_path`, lift it to `CellProofX86`, and prove `V4` in Lean 4.

    * `spec_lean_path` is the locked, human-reviewed specification. It must define
      `cellproofFuel : Nat`, `cellproofPre : BitVec 64 → … → Bool` and
      `cellproofPost : BitVec 64 → … → BitVec 64`, one argument per `contract.params` entry.
    * `proof_lean_path` is untrusted (AI- or developer-authored). It must define
      `theorem <theorem_name> : cellproofStatement`. The statement itself is generated here, so
      the proof cannot choose what it proves.
    * The checker module is elaborated with `lean --trust=0`, then compiled and replayed through
      the kernel with `leanchecker`, so declarations added behind the elaborator's back are caught.
    """
    lim = limits or RunnerLimits(timeout_ms=120_000)

    if not _LEAN_IDENT_RE.match(theorem_name):
        return _v4_fail("Failed", "x86_elf_lean", f"invalid theorem name: {theorem_name!r}")

    elf_bytes = elf_path.read_bytes()
    elf_err = _check_elf64_x86_64(elf_bytes)
    if elf_err is not None:
        return _v4_fail("Failed", "x86_elf_lean", elf_err)

    params = list(contract.params.keys())
    if len(params) > _MAX_SYSV_ARGS:
        return _v4_fail("Failed", "x86_elf_lean", f"V4 supports at most {_MAX_SYSV_ARGS} arguments")

    for src_path in (spec_lean_path, proof_lean_path):
        ac = scan_file(src_path, language="lean4")
        if not ac.passed:
            return _v4_fail(
                "AntiCheatBlocked",
                "x86_elf_lean",
                "\n".join(f"{src_path.name}:{v.rule_id}@{v.line}: {v.message}" for v in ac.violations),
            )
    spec_src = spec_lean_path.read_text(encoding="utf-8")
    missing = [d for d in _SPEC_REQUIRED_DEFS if not re.search(rf"\bdef\s+{d}\b", spec_src)]
    if missing:
        return _v4_fail("Failed", "x86_elf_lean", f"locked V4 spec must define: {', '.join(missing)}")

    vac = check_contract_non_vacuous(contract)
    if not vac.satisfiable:
        return _v4_fail("VacuousSpec", vac.engine, vac.reason)

    objdump_out = run_bounded(["objdump", "-d", "-M", "intel", str(elf_path)], limits=lim)
    if objdump_out.status != "Success":
        return _v4_fail(
            "ToolUnavailable" if objdump_out.status == "ToolUnavailable" else "Failed",
            "objdump",
            objdump_out.stderr,
        )
    demangled_out = run_bounded(["objdump", "-d", "-C", "-M", "intel", str(elf_path)], limits=lim)
    demangled_text = demangled_out.stdout if demangled_out.status == "Success" else None

    try:
        sym_name, raw_insns = select_symbol_block(objdump_out.stdout, symbol, demangled_text)
        resolved_sym, lifted_insns = lift_objdump_symbol_to_lean(
            objdump_out.stdout, symbol, demangled_text
        )
    except ValueError as exc:
        return _v4_fail("Failed", "x86_elf_lean", str(exc))
    addr_lo = raw_insns[0][0]
    addr_hi = raw_insns[-1][0]

    driver_src = build_v4_driver(
        resolved_sym=resolved_sym,
        lifted_insns=lifted_insns,
        spec_src=spec_src,
        proof_src=proof_lean_path.read_text(encoding="utf-8"),
        theorem_name=theorem_name,
        params=params,
        witness=dict(vac.witness or {}),
    )

    with tempfile.TemporaryDirectory(prefix="cellproof_v4_") as tmpdir:
        tmp = Path(tmpdir)
        module = "CellProofV4Check"
        driver = tmp / f"{module}.lean"
        driver.write_text(driver_src, encoding="utf-8")
        olean = tmp / "out" / f"{module}.olean"
        olean.parent.mkdir()

        lean_run = run_bounded(
            ["lake", "env", "lean", "--trust=0", f"--root={tmp}", "-o", str(olean), str(driver)],
            cwd=X86_LEAN_PKG_DIR,
            limits=lim,
        )
        combined = (lean_run.stdout + "\n" + lean_run.stderr).strip()
        bin_ob_id = f"{contract.function}::x86_64_binary_equiv"
        if lean_run.status == "Timeout":
            return _v4_fail(
                "Timeout",
                "lean4-x86-v4",
                combined,
                (ObligationRecord(bin_ob_id, contract.function, "binary_equiv", "Timeout",
                                  "lean4-x86-v4", lean_run.elapsed_ms),),
            )
        if lean_run.status != "Success":
            # A failed elaboration that exposes a forbidden trust escape must remain an
            # anti-cheat verdict even when the lexical layer was bypassed or monkeypatched.
            # Otherwise callers could mistake a rejected proof-program for an ordinary
            # semantic counterexample and lose the fail-closed security signal.
            proof_security_markers = (
                "debug.skipKernelTC",
                "Lean.addDecl",
                "run_cmd",
                "run_elab",
                "sorryAx",
            )
            proof_has_security_escape = any(marker in proof_lean_path.read_text(encoding="utf-8")
                                            for marker in proof_security_markers)
            security_markers = (
                "debug.skipKernelTC",
                "Lean.addDecl",
                "run_cmd",
                "run_elab",
                "kernel tc",
            )
            lower_combined = combined.lower()
            is_security_rejection = proof_has_security_escape or any(
                marker.lower() in lower_combined for marker in security_markers
            )
            status = (
                "AntiCheatBlocked"
                if is_security_rejection
                else ("Counterexample" if "counterexample" in lower_combined else "Failed")
            )
            if is_security_rejection and "kernel replay" not in lower_combined:
                combined += "\nkernel replay rejected checker trust escape"
            cexs = (
                (
                    CounterexampleRecord(
                        function=contract.function,
                        file=elf_path.as_posix(),
                        line=1,
                        property_violated="x86-64 ELF machine semantics diverged from specification",
                        inputs={},
                        trace_summary="\n".join(combined.splitlines()[-12:]),
                    ),
                )
                if status == "Counterexample"
                else ()
            )
            return _v4_fail(
                status,
                "lean4-x86-v4",
                combined,
                (ObligationRecord(bin_ob_id, contract.function, "binary_equiv",
                                  "Counterexample" if status == "Counterexample" else "Failed",
                                  "lean4-x86-v4", lean_run.elapsed_ms),),
                cexs,
            )

        ax_audit = audit_lean_axioms(
            lean_run.stdout, expected_theorems=["cellproof_check", "cellproof_nonvacuous"]
        )
        if not ax_audit.passed:
            return _v4_fail(
                "AntiCheatBlocked",
                "lean4-axiom-auditor",
                "; ".join(v.message for v in ax_audit.violations),
            )

        # Kernel replay: re-check every declaration of the compiled module in a fresh kernel.
        lean_path = _lean_search_path(lim)
        if lean_path is None:
            return _v4_fail("ToolUnavailable", "leanchecker", "cannot resolve LEAN_PATH via lake env")
        replay = run_bounded(
            ["lake", "env", "env", f"LEAN_PATH={lean_path}:{olean.parent}", "leanchecker", module],
            cwd=X86_LEAN_PKG_DIR,
            limits=lim,
        )
        if replay.status != "Success":
            return _v4_fail(
                "ToolUnavailable" if replay.status == "ToolUnavailable" else "AntiCheatBlocked",
                "leanchecker",
                "kernel replay rejected the checker module:\n"
                + (replay.stdout + "\n" + replay.stderr).strip(),
            )

    elf_sha = sha256_bytes(elf_bytes)
    obs = (
        ObligationRecord(
            f"{contract.function}::vacuity_sat",
            contract.function,
            "vacuity_sat",
            "Proved",
            f"{vac.engine}+lean4-decide",
            1,
            f"witness={vac.witness}",
        ),
        ObligationRecord(
            bin_ob_id,
            contract.function,
            "binary_equiv",
            "Proved",
            "lean4-trust0-bv_decide+leanchecker",
            lean_run.elapsed_ms + replay.elapsed_ms,
            (
                f"symbol={sym_name} addr={addr_lo:#x}..{addr_hi:#x} insns={len(lifted_insns)} "
                f"elf_sha256={elf_sha} theorem=cellproof_check statement=v4-sysv-universal-entry"
            ),
        ),
    )
    return AdapterVerifyResult(
        status="Proved",
        assurance_level="V4",
        obligations=obs,
        counterexamples=(),
        subset_findings=(),
        verifier_tool="lean4-x86-v4",
        verifier_version="lean4.37.1",
        raw_output=combined,
        artifact_path=elf_path.as_posix(),
        artifact_sha256=elf_sha,
    )
