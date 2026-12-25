# CellProof Verifiable Subsets & Manual-Proof Governance

Cellos supports mathematical verification across **Rust, C, C++, Zig, and Python**. Because undecidable or dynamically typed constructs cannot be automatically and soundly verified at 100%, CellProof enforces a two-tier discipline:

1. **Verifiable Language Subsets (`V1`..`V4` Auto-Verified):** Modules adhering to the strict subset below are mechanically verified end-to-end with zero residual assumptions (`verified_ratio == 1.0`).
2. **Human-Authored Proof Fallback (`PartialVerified < 100%`):** When code uses constructs outside the automatic subset, automatic certification is **refused (`SubsetRefused`)**. The developer must supply a machine-checked mathematical proof function in **Lean 4 (`--trust=0`)** (or **Verus**) plus an explicit `residuals.toml` ledger covering every out-of-subset line span. CellProof verifies the developer's proof and stamps **`PartialVerified`** with an honest `< 100%` obligation ratio.

---

## Language Subset Matrix

| Language | Admitted Verifiable Subset | Out-of-Subset (Triggers Manual Fallback) | Primary Verifiers |
|---|---|---|---|
| **Rust** | Safe Rust (`#![forbid(unsafe_code)]`) and Verus-annotated linear/ghost specifications | Unproved `unsafe` blocks, inline `asm!`, `include!()` macro smuggling | **Verus + Z3** (`V2`/`V3`), **Lean 4** (`V3`/`V4`) |
| **C** (`posix-shim`/`mlibc`) | Fixed-bound arrays/pointers, structured loops, explicit integer widths, CN `/*$ requires/ensures $*/` contracts | `alloca()`, runtime VLAs, `setjmp`/`longjmp`, `goto`, inline `asm`, variadics | **CN (Cerberus) + ESBMC v8.9** (`V1`/`V2`) |
| **C++** (`cpp-hosted`, ADR-0034) | `extern "C" ... noexcept` FFI boundaries, integer/struct ABI (no float/vector across FFI), bounded templates/containers | `try`/`catch`/`throw`, `dynamic_cast`/`typeid`, `reinterpret_cast` | **ESBMC v8.9 (`--std c++17`)** (`V1`/`V2`) + Lean 4 Manual Fallback |
| **Zig** (`libs/zig-syscall`) | Explicit integer/slice arithmetic, runtime safety ON, bounded control flow | `@ptrCast`, `@ptrFromInt`, `@setRuntimeSafety(false)`, `asm volatile`, `undefined` memory | **Zig 0.13 + Zean/Lean 4 `bv_decide`** (`V3`) |
| **Python** (`monty` runtime) | 100% parameter & return type annotations, pure deterministic functions, `@icontract.require`/`@icontract.ensure` | Untyped functions, `*args`/`**kwargs`, `async`/`yield`, `global`/`nonlocal`, `eval`/`exec`/`setattr` | **CrossHair (Z3)** (`V2`) + Lean 4 Verified Codegen |

---

## Hard Anti-Cheat Invariants

Every verification run passes two non-bypassable checks:
- **Layer 1 (Code-only Lexical + Spec Comment Scan):** Blocks `sorry`, `admit`, user `axiom` (Lean 4); `admit()`, `assume()`, `#[verifier::external_body]` (Verus); `__ESBMC_assume(0)`, `/*@ admit */`, `/*$ trusted $*/` (C/C++); `@setRuntimeSafety(false)` (Zig); `eval()`, `# crosshair: off` (Python).
- **Layer 2 (Post-Kernel Audit & Non-Vacuity):** Audits `lean --trust=0` `#print axioms` (`0 sorryAx`), `clang -E` preprocessed output, BMC unwinding assertions, and proves `exists x, requires(x)` (`witness_sat`) so vacuous preconditions (`requires false`) can never pass.
