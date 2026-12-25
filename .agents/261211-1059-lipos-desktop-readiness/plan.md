---
title: "Lipos desktop readiness: logical pixels, window options, TabWidget, Windows/macOS"
description: "Make Lipos able to replace Slint for a desktop settings window (buttre) on Windows, Linux and macOS before 0.3.0 is published"
status: in-progress
priority: P1
effort: 5-7d
branch: main (dxsl-org/lipos); buttre trial on a buttre branch
tags: [lipos, desktop, dpi, winit, widgets]
blockedBy: []
blocks: [261211-0551-lipos-feature-parity phase 10 publish]
created: 2026-12-11
---

# Lipos desktop readiness

## Overview
A trial port of buttre's settings window (`crates/buttre-config/ui/config.slint`) showed that `.lps` can express
the screen and its behaviour, but Lipos cannot yet replace Slint on the desktop:
1. Layout is in physical pixels. On a 150% or 200% display everything except the default text size stays small.
2. `lipos-winit` has no window options (minimum size, centring) and UI code cannot close the window.
3. Lipos has never run on Windows or macOS (CI only type-checks them).
4. There is no `TabWidget`.

Phases 01–03 change public API, so they land **before** 0.3.0 is published. Accessibility (AccessKit) stays out of
scope (desktop-readiness follow-up). Orientation: [scout-report.md](scout-report.md).

## Phases
| Phase | Name | Status | Checkpoint |
|-------|------|--------|------------|
| 1 | [Logical pixels: one scale factor for layout, paint and input](phase-01-logical-pixels.md) | done | ✓ |
| 2 | [Window options and closing from UI code](phase-02-window-options-and-close.md) | done | |
| 3 | [TabWidget in Rust and `.lps`](phase-03-tab-widget.md) | done | ✓ |
| 4 | [Windows and macOS smoke runs in CI](phase-04-windows-macos-smoke.md) | done (CI 48712814285) | ✓ |
| 5 | [buttre settings on Lipos (trial branch, owner-gated)](phase-05-buttre-trial.md) | code written; owner builds and tests | ✓ |

## Dependencies
- 01 first: 02 and 04 use the scale factor; 03 can run in parallel with 02 (separate files).
- 04 needs 01 and 02 (the smoke app uses window options and closes itself).
- 05 needs 01–04 and owner authority to branch buttre. buttre is GPL-3.0: the port stays in the buttre repository,
  never in Lipos' examples (MIT OR Apache-2.0).
- Publishing 0.3.0 waits for 04 (and, by owner choice, 05).

## Breaking changes (all before the first publish)
- `lipos_winit::run_app` maker loses its `scale` argument; the ratio rescale of the default font added on
  2026-12-11 is removed (the App owns the scale).
- `TabNavigator` (unused in Lipos and Cellos) is replaced by `TabWidget`.
- Cellos switch: `lipos-cellos` passes scale 1 and honours a close request; robot-dashboard port unchanged.

## Gates
`scripts/check.sh` (stable + 1.88, riscv64 no_std, publish dry-run) and `cargo deny check` at every phase;
frame tests re-recorded only after looking at the frames.
