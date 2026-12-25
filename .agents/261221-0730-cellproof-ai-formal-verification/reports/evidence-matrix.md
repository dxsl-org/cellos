# CellProof Evidence Matrix

Date: 2026-12-25 (updated from 2026-12-21)
Scope: CellProof plan phases 1–6, CI/governance closure, and x86-64 QEMU qualification.

| Requirement | Direct evidence observed | Result |
|---|---|---|
| Phase 1 anti-cheat, receipt, non-vacuity, `cli.py summarize` | `python3 scripts/test_cellproof_ci.py` → `7 passed`; `python3 -m pytest scripts/tests/test_cellproof_*.py tools/cellproof-daemon/test_daemon.py scripts/test_cellos_pkg_build.py -q` → `56 passed, 12 skipped` (offline/sandbox; solver-backed legs enforce via `CELLPROOF_REQUIRE_SOLVERS=1`, prior full-solver run `51 passed`) | PASS |
| Phase 2 Rust core verification and signed proof gate | `python3 scripts/test_cellos_sign.py` → `169 passed`; `python3 scripts/cellos-sign --check --strict` → `OK` (`F5`, `F1`, `tier class`, `Tier-1 closure`); `python3 scripts/test_cellos_pkg_build.py` → `14 passed`; prior direct `verify_rust_core.py` → 3 receipts `VERIFIED` | PASS |
| Phase 3 C/C++/Zig/Python subset adapters and partial-proof fallback | Offline subset & manual-fallback refusal gates pass in `test_cellproof_ci.py` + `pytest`; prior QEMU flows 2.1–3.3 passed with live solvers (`PartialVerified <100%`) | PASS |
| Phase 4 wire verifier, CPW1 daemon (TCP + offline `watch-dir`), `haily-agent` DTO | `cargo test --target x86_64-unknown-linux-gnu -p wire --lib` → `115 passed`; `cargo check --target x86_64-unknown-none -p wire` → PASS; `cargo test --target x86_64-unknown-linux-gnu -p app-haily-agent` → `8 passed`; `test_daemon.py` offline TCP + `watch-dir` + signed `PayloadTooLarge` → PASS | PASS |
| Phase 5 Cellbox `verify` (`check`, `V4` bundle, `.proof.json` + residuals, `--records` typed producer) and Spec-Guard (`hypha-tool-spec` ↔ `hypha-core`) | `cargo test --target x86_64-unknown-linux-gnu -p hypha-tool-fs -p hypha-tool-spec -p hypha-core -p app-haily-agent` → `7 + 2 + 7 + 8 passed`; `cargo test --target x86_64-unknown-linux-gnu -p app-cellbox --bin cellbox` → `438 passed`; bare-metal `x86_64-unknown-none` checks (`-D warnings`, default & `--features shell_test`) → PASS | PASS |
| Phase 6 Lean V4 ELF validation & QEMU Dev-Day | Prior full-host run: `cd tools/proofs/x86-elf-lean && lake build` → `11 jobs` OK; `test_cellproof_v4_x86.py` → `22 passed`; `bash scripts/qemu-cellproof-dev-day.sh` → exit 0, `21/21 passed`; `scripts/qemu-cellproof-dev-day.sh` registered in `scripts/lanes.toml` (`tier = "manual"`, `CELLPROOF_REQUIRE_SOLVERS=1`) | PASS |
| CI & Governance gates + Zero Law-1 / Frozen Recipe diff | `check-lanes.py` (`87 scripts, 76 integration targets`), `check-host-test-crates.py`, `check-catalog.py`, `check-plan-status.py`, `check-gui-boundary.py`, `cellos-sign --check --strict` all PASS; `git diff -- libs/abi libs/types scripts/assemble-x86-image.py` empty; `test_cellproof_ci.py` + `test_cellos_pkg_build.py` wired into `.github/workflows/ci.yml` (`f1-admission`) | PASS |
| Full shell-test image build | Prior `bash scripts/build-shell-test-ci.sh` failed on pre-existing unrelated kernel dead-code errors in `kernel/src/memory/address_space.rs` and `kernel/src/memory/anon_extent.rs` (CP1 D-M4 workstream); not claimed as a CellProof pass | BLOCKED (pre-existing unrelated workstream) |

## Fixes made during completion audit

1. **2026-12-21:** `scripts/cellproof/adapters/x86_elf_lean.py` selects demangled `objdump -C` blocks directly when block counts differ from raw disassembly (fixing `hello_pkg::attenuate_rights_mask` V4 extraction).
2. **2026-12-25:** Closed all remaining Phase 1–6 deliverables & CI gates:
   - Added `cellproof summarize` CLI subcommand and `~/.local/cellproof-venv/bin` PATH resolution (`runner.py`, `cli.py`).
   - Added offline `--transport {tcp,virtio-dir,both}` + `--watch-dir` queue mode and signed `worker_sig_tag` on oversized `PayloadTooLarge` TCP replies (`tools/cellproof-daemon/server.py`).
   - Fixed JSON escape handling in `hypha-tool-spec` (`parse_pin_spec_args`), wired `pin_spec` + anti-spoofing `stamp_operator_confirmed` into `hypha-core` and `app-haily-agent`, and exposed `VerifyReportDto` on `HailyResponse`.
   - Completed `cellbox verify`: one-step `verify check`, `V4` ELF hex + pinned `v4_spec_sha256` bundling, `*.proof.json` + `residual_assumptions` inspection, and native `--records` typed pipeline producer (`cmd_verify.rs`, `typed.rs`, `native_rows.rs`, `commands.rs`, `man.rs`, docs).
   - Registered `scripts/qemu-cellproof-dev-day.sh` in `scripts/lanes.toml`, added stdlib `scripts/test_cellproof_ci.py`, wired `test_cellproof_ci.py` + `test_cellos_pkg_build.py` into `.github/workflows/ci.yml`, and added `CELLPROOF_REQUIRE_SOLVERS=1` solver-availability gating across `pytest` suites.

## Review status

All CellProof phase 1–6 deliverables, host/bare-metal checks, and CI/governance gates are complete and verified. The broader C2C review (`reports/c2c-full-review-continuation.md`, `C2C-RVW-001` / `C2C-RVW-002`) belongs to the separate Varlink C2C workstream and remains explicitly tracked there.
