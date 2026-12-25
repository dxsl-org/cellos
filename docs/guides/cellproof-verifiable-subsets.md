# CellProof Verifiable Subsets & Manual-Proof Governance

CellProof is packaged as a standalone 3-tier Pure Safe-Rust workspace under [`cellproof/`](../../cellproof/README.md) (`cellproof-core` `no_std`, `cellproof-engine` `std`, and `cellproof-cli` + Universal Agent Kit) supporting mathematical verification across **Rust, C, C++, Zig, Python (Monty), Pure TypeScript, and Intel x86-64 ELF64 (V4)**. Because undecidable or dynamically typed constructs cannot be automatically and soundly verified at 100%, CellProof enforces a two-tier discipline:

1. **Verifiable Language Subsets (`V1`..`V4` Auto-Verified):** Modules adhering to the strict subset below are mechanically verified end-to-end with zero residual assumptions (`verified_ratio == 1.0`).
2. **Human-Authored Proof Fallback (`PartialVerified < 100%`):** When code uses constructs outside the automatic subset, automatic certification is **refused (`SubsetRefused`)**. The developer must supply a machine-checked mathematical proof function in **Lean 4 (`--trust=0` + `leanchecker` `.olean` replay)** (or **Verus**) plus an explicit `residuals.toml` ledger covering every out-of-subset line span. CellProof verifies the developer's proof and stamps **`PartialVerified`** with an honest `< 100%` obligation ratio.

---

## Language Subset Matrix

| Language | Admitted Verifiable Subset | Out-of-Subset (Triggers Manual Fallback) | Primary Verifiers |
|---|---|---|---|
| **Rust** | Safe Rust (`#![forbid(unsafe_code)]`) and Verus-annotated linear/ghost specifications | Unproved `unsafe` blocks, inline `asm!`, `include!()` macro smuggling | **Verus + Z3** (`V2`/`V3`), **Kani**, **Lean 4** (`V3`/`V4`) |
| **C** (`posix-shim`/`mlibc`) | Fixed-bound arrays/pointers, structured loops, explicit integer widths, CN `/*$ requires/ensures $*/` contracts | `alloca()`, runtime VLAs, `setjmp`/`longjmp`, `goto`, inline `asm`, variadics | **CN (Cerberus) + ESBMC v8.9** (`V1`/`V2`) |
| **C++** (`cpp-hosted`, ADR-0034) | `extern "C" ... noexcept` FFI boundaries, integer/struct ABI (no float/vector across FFI), bounded templates/containers | `try`/`catch`/`throw`, `dynamic_cast`/`typeid`, `reinterpret_cast` | **ESBMC v8.9 (`--std c++17`)** (`V1`/`V2`) + Lean 4 Manual Fallback |
| **Zig** (`libs/zig-syscall`) | Explicit integer/slice arithmetic, runtime safety ON, bounded control flow | `@ptrCast`, `@ptrFromInt`, `@setRuntimeSafety(false)`, `asm volatile`, `undefined` memory | **Zig 0.13 + Zean/Lean 4 `bv_decide`** (`V3`) |
| **Python** (`monty` runtime) | 100% parameter & return type annotations, pure deterministic functions, `@icontract.require`/`@icontract.ensure` | Untyped functions, `*args`/`**kwargs`, `async`/`yield`, `global`/`nonlocal`, `eval`/`exec`/`setattr` | **CrossHair (Z3)** (`V2`) + Lean 4 Verified Codegen |
| **TypeScript (`ts_pure`)** | Soundness-locked integer-only core: **`bigint`, `boolean`, and bounded `SafeInt53`** (`[-2^53+1, 2^53-1]` with explicit precondition bounds), pure deterministic functions | Raw IEEE-754 `number` arithmetic, float literals, float division `/`, `NaN`/`Infinity`, `any`, `eval`/`Function`, `@ts-ignore` on contracts, `async`/DOM | **SMT-LIB2 `z3 -in`** (`V2`) via `cellproof-engine` |
| **x86-64 ELF64 (V4)** | System V AMD64 ELF64 (`e_machine == 62`), pure Safe-Rust `.symtab`/`.text` decoder with separated human-locked `v4_spec_file` (`v4_spec_sha256`) and untrusted `v4_proof_file` | Non-ELF64 targets (PE/COFF, Mach-O use `V1`–`V3`), ambiguous/missing symbols, unsupported opcodes (fail-closed `Instr.unsupported`) | **Lean 4 `CellProofX86`** (`lean --trust=0` + `leanchecker`, `V4`) |

---

## Hard Anti-Cheat Invariants

Every verification run passes two non-bypassable checks (implemented once in `cellproof-core` and shared by Cellos `/bin/cellbox`, Haily, and `cellproof-cli`):
- **Layer 1 (Code-only Lexical + Spec Comment Scan):** Blocks `sorry`, `admit`, user `axiom`, `debug.skipKernelTC` (Lean 4); `admit()`, `assume()`, `#[verifier::external_body]`, `kani::assume(false)` (Rust/Verus/Kani); `__ESBMC_assume(0)`, `/*@ admit */`, `/*$ trusted $*/` (C/C++); `@setRuntimeSafety(false)` (Zig); `eval()`, `# crosshair: off` (Python); `eval()`, `Function()`, `@ts-ignore` (TypeScript).
- **Layer 2 (Post-Kernel Audit, Non-Vacuity & WeakSpec Mutation Sanity):** Audits `lean --trust=0` `#print axioms` (`0 sorryAx`) + `leanchecker` `.olean` kernel replay, `clang -E` preprocessed output, BMC unwinding assertions, proves `exists x, requires(x)` (`witness_sat`) so vacuous preconditions (`requires false`) can never pass, and runs the **Mutation Sanity Gate** to flag trivial postconditions (`ensures true`, constant outputs) under `--strict-spec`.
