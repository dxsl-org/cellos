---
name: cellproof
description: CLI-first formal verification & CEGIS self-repair workflow for Rust (Verus/Kani), Monty-Python (CrossHair), C/C++ (CN/ESBMC), Zig (Zean/Lean 4), Pure TypeScript (bigint/boolean), and Intel x86-64 ELF64 (V4).
---

# CellProof — Universal AI Coding Agent Skill (CLI-First)

Use `cellproof` CLI during your implementation & self-repair (CEGIS) loop. Never bypass or weaken human-signed specifications.

## Hard Rules (Non-Negotiable)
1. **Spec-Guard:** NEVER edit files under `.agents/specs/**`, `.cellproof/**`, or `.git/hooks/**`. Specs are authored/approved and cryptographically signed by a human via `cellproof lock-spec --sign` (passphrase-encrypted Ed25519 or SSH/FIDO2).
2. **Zero Cheating:** NEVER insert `sorry`, `admit`, `axiom`, `verifier::admit`, `verifier::external_body`, `kani::assume(false)`, `__ESBMC_assume(0)`, `# crosshair: off`, `@setRuntimeSafety(false)`, `@ts-ignore`, or `as any`.
3. **Honest Partial Verification:** If a function falls outside the verifiable subset, do NOT claim `V1..V4` (`100%`). Ask the human maintainer to sign `residuals.toml` + a manual Lean 4 proof (`PartialVerified < 100%`).
4. **Independent Gate:** Your work is not done until the harness `Stop`/`TaskCompleted` hook (`agent-stop-verify-gate.sh`) and `git pre-commit` pass against the committed `.cellproof/maintainer.pub`.

## CEGIS Workflow
1. **Fast Preflight (`< 1 ms`, zero solver):**
   ```bash
   cellproof scan --json <changed_files...>
   ```
   Fix all `anticheat` and `subset` findings immediately.
2. **Explain Spec Before Asking Human to Sign:**
   ```bash
   cellproof explain-spec .agents/specs/<target>.spec.toml
   ```
   Present the concrete boundary witnesses to the human so they can run `cellproof lock-spec .agents/specs/<target>.spec.toml --sign`.
3. **Verify & Self-Repair on Counterexamples:**
   ```bash
   cellproof verify <entry_file> \
     --spec .agents/specs/<target>.spec.toml \
     --lock .agents/specs/spec.lock \
     --pubkey .cellproof/maintainer.pub \
     --strict-spec \
     --out .agents/receipts/<target>.proof.json \
     --json
   ```
   - On `Counterexample`: inspect `counterexamples[].inputs` and `property_violated`, fix the **implementation** (never the spec), and re-run.
   - On `WeakSpecRefused`: report to the human that the postcondition is trivially satisfiable (`ensures true` or constant-satisfiable) so they can strengthen the spec.
4. **Freshness Check:**
   ```bash
   cellproof receipt .agents/receipts/<target>.proof.json \
     --lock .agents/specs/spec.lock \
     --pubkey .cellproof/maintainer.pub \
     --require V2
   ```
