# CellProof — 3-Tier Pure Safe-Rust Formal Verification Library

CellProof is a standalone, zero-C-FFI (`#![forbid(unsafe_code)]`) formal verification library and toolchain orchestrator built for **Cellos**, **Haily Desktop**, and **universal AI coding agents** (Claude Code, Cursor, Codex, OpenCode, Antigravity).

---

## 3-Tier Architecture

| Tier | Crate | Environment | Purpose |
|---|---|---|---|
| **Tier 1** | `cellproof-core` | `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`, `default = []` (**0 external deps**) | `CPW1` v1 binary codec, 6-language line-preserving lexer + Layer-1/2 Anti-Cheat, `< 1 ms` Verifiable Subset preflight, AST Non-Vacuity & `WeakSpec` preflight, 64B `.note.cellproof` (`CPRF`) ELF note codec, configurable `SpecRoot` + `spec.lock`. Optional features: `receipt-json` (`ProofReceipt` canonical ASCII JSON & SHA-256), `signing` (`SignedSpecLock` Ed25519 / HMAC-SHA256). |
| **Tier 2** | `cellproof-engine` | `std`, Pure Safe Rust, Linux / macOS / Windows, **0 static C/C++ FFI** | Cross-platform `CommandRunner` (`LocalSandboxedRunner`, `WslRunner`, `ContainerRunner`), `RT-03` `bundle_guard`, SMT-LIB2 `z3 -in` Non-Vacuity + `WeakSpec` Mutation Sanity Gate, filesystem Merkle freshness verification, `lean --trust=0` + `leanchecker` replay, manual fallback (`residuals.toml`), and 7 multi-language verifier adapters. |
| **Tier 3** | `cellproof-cli` | Standalone static binary (`cellproof`) | CLI-First workflow (`init`, `keygen`, `lock-spec --sign`, `verify-lock`, `scan`, `verify`, `explain-spec`, `receipt`), Rust `CPW1` worker `daemon` (TCP + `--watch-dir`), Universal Agent Kit (`skills/cellproof/`), and optional host-pinned stdio JSON-RPC server (`--features mcp`). |

---

## Supported Languages & Binary V4 Matrix

| Language / Target | Admitted Subset | Primary Verifiers | Max Assurance |
|---|---|---|---|
| **Rust** | Safe Rust (`#![forbid(unsafe_code)]`) + Verus contracts | Verus + Z3, Kani | `V2` / `V3` |
| **Python (Monty)** | 100% type-annotated pure deterministic functions + `@icontract` | CrossHair (Z3) | `V2` |
| **C** | Fixed-bound arrays/pointers, structured loops, CN `/*$ ... $*/` contracts | CN (Cerberus) + ESBMC v8.9 | `V1` / `V2` |
| **C++** | `extern "C" ... noexcept` FFI boundaries (ADR-0034), integer/struct ABI | ESBMC v8.9 (`--std c++17`) + `clang -E` | `V1` / `V2` |
| **Zig** | Explicit integer/slice arithmetic, runtime safety ON | Zig 0.13 + Zean / Lean 4 `bv_decide` | `V3` |
| **TypeScript (`ts_pure`)** | Soundness-locked integer-only core: **`bigint`, `boolean`, and bounded `SafeInt53`** (hard-rejects IEEE-754 float `number` / `/` / `NaN` / `Infinity`) | SMT-LIB2 `z3 -in` | `V2` |
| **x86-64 ELF64 (V4)** | System V AMD64 ELF64 (`e_machine == 62`), pure Safe-Rust `.symtab`/`.text` decoder (0 `objdump`, 0 C FFI) | Lean 4 `CellProofX86` (`lean --trust=0` + `leanchecker`) | `V4` |

> **Platform note for V4:** Machine-code equivalence (`V4`) targets ELF64 System V AMD64 (`e_machine == 62`). On Windows (PE/COFF) and macOS (Mach-O ARM64), native builds use `V1`–`V3`; cross-built ELF64 binaries can be verified at `V4` via `WslRunner` or `ContainerRunner`.

---

## Consumer Integration Models

1. **Cellos (Bare-Metal OS):** Embeds `cellproof-core` with `default-features = false` (0 extra third-party crates in Tier-1 closure) in `libs/wire`, `/bin/cellbox`, and `hypha-tool-spec`, and talks `CPW1` to `cellproof daemon` (no MCP).
2. **Haily Desktop:** Embeds `cellproof-core` + `cellproof-engine` directly in `haily-tools` / `haily-core` (no MCP, no C FFI), enforces `Spec-Guard` in `tool_call/gates.rs` + shadow-git post-check auto-revert, and routes heavy solvers via `ShellEnvironment` (`host` / `wsl` / `container`).
3. **External AI Agents (Claude Code, Cursor, Codex, OpenCode, Antigravity):**
   - **CLI-First CEGIS loop:** Agents call `cellproof scan`, `cellproof verify --json`, and `cellproof explain-spec` without MCP schema bloat or short RPC timeouts.
   - **Anti-Bypass Spec-Guard (Same-UID Threat Model):** `cellproof lock-spec --sign` signs `spec.lock` using either a **passphrase-encrypted Ed25519 key** (`Argon2id` + `AES-256-GCM` + `zeroize`, stored outside the repo at `~/.config/cellproof/signing.key.enc` mode `0600`) or **OpenSSH/FIDO2 (`ssh-keygen -Y sign`)** — never relying on `/dev/tty` (`y/n`) or auto-unlocked OS keyrings.
   - **Independent Harness & Git Gates:** Enforcement lives outside the AI's own CLI flags in `skills/cellproof/hooks/`:
     - `claude-code-pre-tool-use.sh` (`PreToolUse` blocking writes to `.agents/specs/**`, `.cellproof/**`, `.git/hooks/**`, `.claude/**`)
     - `agent-stop-verify-gate.sh` (`Stop` / `TaskCompleted` gate invoking `cellproof verify-lock` + `cellproof receipt --require V2` with pinned `--pubkey` and no `--allow-partial`)
     - `git-pre-commit.sh` (Git pre-commit refusal on invalid signatures or `StaleSource` receipts)
     - `haily-hooks.json` (Haily hook template)
   - **Optional Host-Pinned MCP (`--features mcp`):** For MCP-only IDEs, compile with `--features mcp` and launch `cellproof mcp --project-root <DIR> --lock <SPEC_LOCK> --pubkey <PUBKEY> --strict-spec`. Only 4 read/verify tools are exposed (`proof_scan`, `proof_verify`, `proof_check_receipt`, `proof_explain_spec`); `lock-spec` is never exposed and AI callers cannot inject `allow_partial`, `pubkey`, `lock_path`, or `strict_spec`.

---

## 3-Tier Progressive Installation

1. **Tier 0 (0 MB external deps, `< 1 ms`):**
   ```bash
   cargo build --release -p cellproof-cli
   cellproof scan src/lib.rs --json
   ```
2. **Tier 1 (SMT Non-Vacuity, WeakSpec Mutation Sanity & Monty-Python):**
   Install `z3` and optionally `crosshair-tool` (`pip install crosshair-tool icontract`).
3. **Tier 2 (Full Multi-Language Provers — Verus, Lean 4, ESBMC, CN, Zig/Zean):**
   Run solvers natively on Linux or transparently from Windows/macOS via `cellproof verify --runner wsl` or `--runner docker` (using a `cellproof-toolchains` container image with `--network=none`).

---

## Standalone Repository Split (`git subtree split`)

CellProof is developed in-tree under `cellproof/` and continuously gated out-of-tree by `scripts/check-cellproof-standalone.sh`. To publish `cellproof/` as an independent Git repository:

```bash
git subtree split --prefix=cellproof -b cellproof-standalone
git push git@github.com:dxsl-org/cellproof.git cellproof-standalone:main
```

After publishing a tagged release (e.g., `v0.1.0`), Cellos consumers can switch `path = "../../cellproof/crates/cellproof-core"` to the pinned Git tag or crates.io version without changing any Rust source code.

---

## Licensing

Dual-licensed under **Apache-2.0 OR MIT** ([LICENSE-APACHE](LICENSE-APACHE), [LICENSE-MIT](LICENSE-MIT)).
`cellproof-core/src/wire.rs` preserves its upstream `SPDX-License-Identifier: Apache-2.0` notice from Cellos `libs/wire/src/verify.rs`.
