---
phase: 5
title: "buttre settings on Lipos (trial branch, owner-gated)"
status: in-progress
priority: P2
effort: "1d"
dependencies: [1, 2, 3, 4]
tier: medium
checkpoint: true
---

# Phase 5: buttre settings on Lipos

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Overview
Prove the replacement on the real app: buttre's settings window rebuilt on Lipos in a buttre branch, same
behaviour contract as the Slint version, run on Windows, Linux and macOS. Whether buttre switches is the owner's
decision after this phase.

## Requirements
- Functional (contract from `crates/buttre-config/{ui/config.slint,src/lib.rs}`):
  - Same properties/callbacks; instant-apply: a user toggle saves once; the 1 s poll sets widgets without
    saving; `save_macro -> bool` clears the form only on `true`; learned words / macros refresh after edits.
  - Window: title "buttre", 600×420, min 460×360, centred, single instance kept, "Đóng" closes.
  - Four tabs via `TabWidget`; Vietnamese labels fit (wrap or width agreed with the owner).
- Non-functional: Lipos dependencies by path to `~/lipos` (or git) until 0.3.0 is published; buttre's Slint
  version stays on `main` untouched.
- Licensing: the `.lps` file is a derivative of GPL-3.0 `config.slint`; it lives only in buttre.

## Architecture
- Branch `lipos-settings` in buttre; `crates/buttre-config`: `ui/config.lps`, `build.rs` with
  `lipos_build::compile("ui/*.lps")`, `src/lib.rs` adapted (`lipos_winit::Window` options, `CloseHandle`,
  Timer callback for the poll, `ModelRc`/`VecModel` for rows).
- Headless tests in `crates/buttre-config/tests/` with `lipos::testing::Harness` for the contract above.

## Assumptions
- **Claim:** the owner allows a branch in `/mnt/d/buttre` (not `main`). **Confidence:** medium.
  **How to verify:** ask before creating the branch.
- **Claim:** buttre's `single-instance`, `buttre-autostart` and settings code need no change. **Confidence:** high.

## Related Files
- buttre (branch only): `crates/buttre-config/{Cargo.toml,build.rs,ui/config.lps,src/lib.rs,tests/settings_ui.rs}`;
  delete `ui/config.slint` on the branch.

## Implementation Steps
1. Ask the owner for the branch; create it.
2. Port `.lps` (start from `/tmp/buttre-port/config.lps`, switch to `TabWidget`, window options, close handle).
3. Adapt `src/lib.rs`; keep `open_in_editor`, `open_url`, `instance_lock_name`, settings merge logic unchanged.
4. Headless contract tests; build for Linux, `x86_64-pc-windows-gnu` (run via WSL interop) and let the owner
   run macOS.
5. Write a comparison note (binary size, startup time, look) Slint vs Lipos for the owner's decision.

## Success Criteria
- [ ] `cargo test -p buttre-config` (branch): contract tests pass (save-on-user-change only, poll no-save, macro
      form clear-on-true, delete/refresh, close).
- [ ] Windows run via WSL interop: window opens centred at 150% scaling, Vietnamese typing with buttre works
      (owner confirms).
- [ ] macOS run by the owner: same checks.
- [ ] Comparison note delivered; buttre `main` unchanged.

## Security Considerations
`open_url` keeps buttre's `explorer.exe`/`open`/`xdg-open` argv handling (no shell); only hardcoded URLs.

## Risk Notes
- Findings here may reopen phases 1–3; log them and fix in Lipos before publishing.
- Rollback: delete the branch.

## Deviation Log
None.
- Done (code only, as asked; the owner builds and tests): branch `lipos-settings` in /mnt/d/buttre, files
  `crates/buttre-config/{Cargo.toml,build.rs,ui/config.lps,src/lib.rs,src/tests.rs}`, `ui/config.slint`
  removed, `deny.toml` (OFL exception for lipos-fonts, allow-git for dxsl-org/lipos), Slint mentions in
  comments/README updated. Lipos pinned to git rev 1d00624.
- Verified outside buttre: `ui/config.lps` compiles with lipos-compiler; the five tests in `src/tests.rs`
  pass against it in a scratch crate (deleted); frames at 1× and 1.5× reviewed.
- Deviation: default text 14 px (`TEXT_PX`) so the longest checkbox label fits 600 px as under Slint.
- Deviation: "✎" → "Sửa" (bundled Inter has no ✎ glyph).
