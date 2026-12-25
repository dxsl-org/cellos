---
phase: 20
title: "Platform parity: IME, Wayland, Intel mac"
status: in-progress
priority: P2
effort: "4d"
dependencies: [13, 14]
tier: medium
checkpoint: true
---

# Phase 20: Platform parity: IME, Wayland, Intel mac

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On a divergent edge case choose the smallest reversible option, log four lines, continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- Plan: [plan.md](./plan.md) · Gap: [scout-report.md](./scout-report.md) P1-13 · Evidence: [HostScout](./research/HostScout.md) §P1-13 · Brief: [phase-outline](./research/phase-outline.md) §20

## Overview
Fix IME gating that can drop Vietnamese input from Unikey/EVKey, add Wayland and Intel-mac CI smoke, enable Wayland clipboard. Checkpoint F: all smoke examples on 4 targets.

## Key Insights
- `libs/lipos-winit/src/embedded.rs:172`: `event.text.as_deref().filter(|_| !self.ime)`; `:177` sets `self.ime = !matches!(ime, Ime::Disabled)` ⇒ after any `Ime::Enabled`, all `KeyboardInput.text` is dropped even without preedit. Unikey/EVKey inject keys without IMM/TSF [INFERENCE, HostScout].
- `arboard = { version = "3", default-features = false }` (`libs/lipos-winit/Cargo.toml:18`) — no `wayland-data-control`.
- CI `desktop-smoke` matrix `[ubuntu-24.04, windows-latest, macos-latest]` (`.github/workflows/ci.yml:56-63`), runs only `smoke` under Xvfb on Linux (`:72-84`).
- IME events `Event::ImePreedit`/`ImeCommit` (`libs/lipos/src/event.rs:173-180` per HostScout).

## Requirements
- Functional: accept `KeyboardInput.text` unless a non-empty preedit is active (track `preedit_active` from `Ime::Preedit(text, _)`: non-empty ⇒ true, empty/Commit/Disabled ⇒ false); no double insertion when an IME sends both Commit and key text.
- Wayland: CI job running `smoke`, `two_windows --smoke`, `composer --smoke` under headless weston (or cage); arboard `wayland-data-control` enabled on Linux.
- macOS Intel: `macos-13` added to smoke matrix.
- Manual IME matrix documented: Windows (Unikey, EVKey, MS Telex), macOS (Vietnamese Telex), Linux X11+Wayland (IBus-Bamboo, fcitx5-unikey).
- Non-functional: no core changes.

## Architecture
- `Embedded`: replace `ime: bool` with `preedit_active: bool`; `input::key` unchanged. Dedupe: if `Ime::Commit(s)` arrives and the immediately preceding key event text in the same tick equals `s`, drop the commit (test-driven).
- CI: new job `desktop-smoke-wayland` on ubuntu-24.04: `weston --backend=headless --socket=wayland-1 &`, `WAYLAND_DISPLAY=wayland-1 WINIT_UNIX_BACKEND=wayland` run examples, grep log markers like existing job.
- Docs: `docs/platform-matrix.md` with IME results table (Lipos repo; requested by brief).

## Assumptions
- **Claim:** phases 13/14 add `--smoke` modes to `two_windows`/`composer`. **Confidence:** medium. **How to verify:** read phase-13/14 files; else add here.
- **Claim:** weston headless backend renders softbuffer (`wl_shm`) windows on GitHub ubuntu-24.04. **Confidence:** medium. **How to verify:** spike job; fallback `cage` with `WLR_BACKENDS=headless`.
- **Claim:** `macos-13` runner still available. **Confidence:** medium. **How to verify:** GitHub runner images docs; fallback `macos-13-large`/`macos-15-intel`.
- **Claim:** some IMEs send Commit plus key text for same char. **Confidence:** low. **How to verify:** manual matrix logs with `LIPOS_LOG_INPUT=1`.

## Related Code Files
- Create: `docs/platform-matrix.md`
- Modify: `libs/lipos-winit/src/embedded.rs`, `libs/lipos-winit/src/input_tests.rs` (or new `embedded_tests.rs`), `libs/lipos-winit/Cargo.toml`, `.github/workflows/ci.yml`, `CHANGELOG.md`

## Implementation Steps
1. Extract IME/key text gating into a pure fn `accept_key_text(preedit_active, text)` for testability; switch state to `preedit_active`.
2. Commit/key dedupe + tests.
3. arboard `wayland-data-control` (Linux cfg); `cargo deny` check.
4. Wayland CI job + `macos-13` matrix entry; run smoke, two_windows, composer, skill_ui (if phase 18 merged).
5. Manual IME matrix; fill `docs/platform-matrix.md`.

## Todo List
- [x] IME gating fix + tests (`ime_gate.rs`)
- [x] Wayland clipboard (arboard `wayland-data-control`, Linux)
- [x] Wayland CI (`desktop-smoke-wayland`, headless sway) — first run pending (PR)
- [x] Intel mac CI (`macos-15-intel`) — first run pending (PR)
- [x] IME matrix doc (`docs/platform-matrix.md`)
- [ ] Manual IME matrix runs (Unikey, EVKey, MS Telex, macOS Telex, IBus-Bamboo, fcitx5-unikey on X11+Wayland)
- [x] PR (CI), Cellos sync — PR #23 merged (fe74c65), Cellos 297b8fcafc

## Success Criteria
- `cargo test -p lipos-winit`: `key_text_accepted_when_ime_enabled_without_preedit`, `key_text_dropped_during_preedit`, `commit_after_matching_key_text_not_duplicated`, existing `input_tests.rs` IME test still passes.
- CI green: `desktop-smoke-wayland` (log markers `smoke: painted`/`smoke: closing`), `desktop-smoke (macos-13)`.
- **Checkpoint F:** all smoke examples pass on Windows, macOS arm, macOS Intel, X11, Wayland; `cargo test --workspace`; `cargo deny check`; IME matrix rows all "OK" for Vietnamese "Đã xong" typed in TextEdit, or failures logged with issue links; hc-review.

## Risk Assessment
- Unlocking key text may double-insert with TSF IMEs → dedupe + manual matrix. Wayland CI flakiness → retry once, then mark job non-blocking with logged deviation.
- Rollback: revert PR (host-only; no API change, no Cellos sync).

## Security Considerations
Wayland data-control lets clipboard managers read; same as other platforms. No secrets logged by `LIPOS_LOG_INPUT` (debug builds only).

## Next Steps
Phase 21 manual screen-reader runs reuse the 4-target matrix.

## Deviation Log
- No commit/key dedupe (plan step 2 dropped): winit 0.30.13 never delivers one keystroke as both key text and a commit on any backend (reviewer traced Windows IMM, macOS `had_ime_input`, X11 XIM, Wayland text-input-v3), and every backend sends an empty `Preedit` before `Commit`, so the planned dedupe never fired and its reverse direction could only drop real characters. Test `commit_after_matching_key_text_not_duplicated` replaced by `key_text_dropped_during_preedit` (real sequence) and `the_method_going_away_ends_the_composition`.
- Windows already delivered Unikey/EVKey key text (winit sends `Ime::Enabled` only when a composition starts); the fix matters for X11/Wayland (Enabled with focus) and macOS (Enabled latched).
- Wayland CI uses headless sway (wlroots: has data-control + screencopy for grim) instead of weston (no data-control → composer's clipboard check would fall back).
- Intel mac runner `macos-15-intel` (macos-13 retired).
- `LIPOS_LOG_INPUT=1` added (debug builds only) for the manual matrix.
- Surprise (first Wayland CI run): after a frame that drew nothing the window never redrew again under sway — `Embedded::frame` called `pre_present_notify` (asks a Wayland frame callback) even when nothing was committed, so winit waited for a callback that never came; timers and close stalled (two_windows, composer timed out). Fixed: presenters call it only right before a commit. Reproduced and verified locally under headless sway (smoke, two_windows, composer, tokio_events, screencast, skill_ui ×5 all pass). WSLg's compositor had hidden it.
- Accepted risk: arboard's Wayland data-control read blocks without timeout if the clipboard owner hangs (X11 path times out at 4 s); same call sites as before.
- Review (reviewer): 0 blocker, 1 major (dedupe ineffective/lossy → removed), 5 minor — fixed: Windows credit corrected, socket wait ignores `.lock` and prints sway.log on failure (log uploaded), runner OS named right, Intel GPU noted; clipboard blocking accepted (above).

## Evidence
- Local WSLg Wayland: `smoke` painted+closing, `two_windows --smoke` window created: true, `composer --smoke` clipboard image Some((2, 1)) (data-control), all rc=0.
- `cargo test -p lipos-winit --lib`: 38 passed incl. `key_text_accepted_when_ime_enabled_without_preedit`, `key_text_dropped_during_preedit`.

