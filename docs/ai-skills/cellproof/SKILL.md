---
name: cellproof
description: "AI Agent Formal Verification Skill for Cellos (Rust, C, C++, Zig, Monty-Python, Lean 4). Enforces Spec-Guard immutability, Non-Vacuity, Anti-Cheat, and honest PartialVerified (<100%) manual fallback."
---

# CellProof AI Verification Skill

## 1. Core Mandate: OS-Enforced Proof Honesty

On Cellos, mathematical verification is enforced at both the proof-kernel layer and the operating-system capability layer:

1. **Never Tamper With Locked Specifications (`/data/hypha/specs/`):**
   - Specifications and `spec.lock` are owned by **`hypha-tool-spec` (`Spec-Guard`)** and require human operator approval (`y`).
   - `hypha-tool-fs` will hard-refuse any `write_file` to `/data/hypha/specs/*` with `ProtectedSpecNamespace`. If a specification itself is flawed, stop and present a clear natural-language + boundary-example amendment to the human operator.
2. **Zero-Cheat Policy (Layer-1 Lexical + Layer-2 Kernel Audit):**
   - **Forbidden everywhere:** `sorry`, `admit`, `sorryAx`, unapproved `axiom` (Lean 4); `admit()`, `assume()`, `#[verifier::external_body]` (Verus); `kani::assume(false)` (Kani); `__ESBMC_assume(0)`, `__builtin_unreachable()`, `/*@ admit */`, `/*$ trusted $*/` (C/C++); `@setRuntimeSafety(false)` (Zig); `eval()`, `exec()`, `# crosshair: off` (Python).
   - Every contract MUST pass the **Non-Vacuity Gate (`witness_sat`)** proving `exists input, requires(input) == true`.
3. **Out-of-Subset Code → Honest `PartialVerified (< 100%)` Fallback:**
   - Do NOT force undecidable constructs (C++ `try`/`catch`/`throw`, `reinterpret_cast`, Zig inline `asm`, dynamic Python) through fake mocks.
   - When `cellbox verify scan` or `subset_gate` reports `SubsetRefused`, pause automated certification, assist the developer in authoring a `.manual.lean` proof for the pure algorithmic core plus an explicit `residuals.toml` covering every out-of-subset line span, and submit with `--allow-partial`.

---

## 2. Iterative Self-Healing Proof Loop (`cellbox verify`)

Always consume structured `--json` records (`VerifyReportDto` / `verify inspect-reply --json`) rather than scraping terminal tables with regex:

1. `verify lock-spec specs/target.spec.toml --out /data/hypha/specs/spec.lock` (operator-approved)
2. `verify scan --json src/target.<ext>` (instant `< 1ms` local anti-cheat & subset preflight)
3. `verify pack-job src/target.<ext> --spec specs/target.spec.toml --lock /data/hypha/specs/spec.lock -o job.cpw1`
4. Dispatch `job.cpw1` to `cellproof-daemon` (`CPW1` over C2C/TCP) and inspect via `verify inspect-reply reply.cpw1 --json`.
5. On `verdict == "Counterexample"`, substitute the concrete `counterexample` variable assignments into the implementation/invariant, fix the root cause, and re-run without altering `spec.lock`.

---

## 3. Language-Specific Proof Tactics

### Rust (`Verus` + `Z3`)
- **Spec vs Exec Integer Promotion:** Arithmetic in `invariant` and `ensures` promotes to mathematical `int`; cast `usize` variables explicitly (`len as int`) in division/comparison expressions.
- **Loop Frame Rule:** Verus havocs facts not stated in `invariant`; always carry `len == slice@.len()` and bounds `0 <= idx <= len` into every `while` loop invariant, plus `decreases len - idx`.
- **Quantifier Triggers:** Mark quantifier triggers explicitly (`forall|k: int| 0 <= k < n ==> pred(#[trigger] seq[k])`).
- **Bitwise Lemmas:** Discharge bitwise mask properties (`(mask & !rights) == 0`) via `assert(...) by (bit_vector);`.
- **Completeness:** Always pair soundness (`res is Ok ==> Post`) with liveness/completeness (`ValidInput ==> res is Ok`) so trivial always-`Err` implementations fail verification.

### C & C++ (`CN` + `ESBMC v8.9`)
- Write C contracts inside `/*$ requires ...; ensures ...; $*/`.
- For C++ (`cpp-hosted`, `ADR-0034`), every `extern "C"` boundary MUST carry `noexcept` and pass zero `float`/`double`/SIMD vector types across the FFI seam.

### Zig (`Zig 0.13` + `Zean / Lean 4 bv_decide`)
- Keep Zig runtime safety enabled; model fixed-width modular operations (`+%`, `-%`, `&`, `|`, `^`) in Lean 4 using `BitVec 64` and close bit-exact proofs with `import Std.Tactic.BVDecide` (`by bv_decide`).

### Python (`Strict Typed Monty-Python` + `CrossHair`)
- Annotate 100% of parameters and return types (`def fn(x: int) -> int:`); attach `@icontract.require(...)` and `@icontract.ensure(...)`. Avoid `*args`, `**kwargs`, `global`, `async`, and reflection.
