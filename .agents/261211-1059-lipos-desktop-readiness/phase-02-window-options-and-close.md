---
phase: 2
title: "Window options and closing from UI code"
status: completed
priority: P1
effort: "1d"
dependencies: [1]
tier: medium
checkpoint: false
---

# Phase 2: Window options and closing from UI code

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Overview
Give desktop apps what buttre's settings window uses from Slint: a minimum size, centring on the monitor, a
resizable flag, and a "Đóng" button that ends the event loop — without exposing winit types in Lipos' API.

## Requirements
- Functional:
  - `lipos_winit::Window` options (builder, logical px): `Window::new(title, (w, h))`, `.min_size((w, h))`,
    `.max_size(..)`, `.resizable(bool)`, `.centered(bool)`. Entry points: `Window::run(root)` and
    `Window::run_app(make)`; `run(title, size, root)` / `run_app(title, size, make)` stay as one-line shorthands.
  - Centring: after the first presented frame (real outer size known), centre on the window's current monitor in
    winit physical coordinates; no-op where positioning is unsupported (Wayland) — same contract as buttre's
    `center_on_screen`.
  - Close from UI: `lipos::CloseHandle` (cloneable, `!Send`), from `App::close_handle()`; `handle.close()` asks
    the runner to close. `App::take_close_request() -> bool` for runners. `lipos-winit` exits the loop after the
    tick that saw it; `run`/`run_app` return `Ok(())`.
  - `.lps`: no new syntax — a component raises a callback (`close_window()`) and the app connects it to the
    handle (`ui.on_close_window(move || close.close())`), as buttre's Rust does with `quit_event_loop`.
    Document this pattern in `slint-to-lipos.md` (`slint::quit_event_loop` row).
- Non-functional: no winit type in any public signature (semver isolation).

## Architecture
- `CloseHandle(Rc<Cell<bool>>)` lives in `libs/lipos/src/app_close.rs` (+ waker call so a sleeping loop wakes).
- `lipos-winit`: `Window` struct in `src/window.rs`; `Handler` gets `centre_pending: bool`, applied on the first
  `RedrawRequested` after present; `about_to_wait` checks `app.take_close_request()` → `event_loop.exit()`.

## Assumptions
- **Claim:** winit 0.30 `Window::set_outer_position` works on Windows and X11 and is ignored on Wayland.
  **Confidence:** medium. **How to verify:** winit 0.30 docs; phase 4 smoke on Windows/macOS; Linux X11 via Xvfb.
- **Claim:** `with_min_inner_size` with `LogicalSize` honours the scale factor on all three platforms.
  **Confidence:** high. **How to verify:** winit docs; phase 4 screenshot shows the window not smaller than min.

## Related Files
- Create: `libs/lipos/src/app_close.rs`, `libs/lipos-winit/src/window.rs`
- Modify: `libs/lipos/src/{lib.rs,app_runner.rs}`, `libs/lipos-winit/src/{lib.rs,app.rs}`, `docs/slint-to-lipos.md`,
  `libs/lipos-winit/README.md`, `CHANGELOG.md`, `examples/src/bin/app_settings.rs` (uses min size + close)

## Implementation Steps
1. `CloseHandle` + `App::close_handle/take_close_request`; unit test: close() from a button handler makes the
   next `take_close_request()` true once.
2. `lipos_winit::Window` builder mapping to `WindowAttributes` (title, inner, min/max, resizable).
3. Centring after first present; close check in `about_to_wait`.
4. Shorthands delegate to `Window`; docs (README, slint table rows for `min-width`, `preferred-width`,
   `quit_event_loop`); CHANGELOG.
5. Use them in `examples/src/bin/app_settings.rs` (min size, centred, a Close button).

## Success Criteria
- [x] `lipos` test: a `.lps` component's `close_window` callback wired to a `CloseHandle` sets the request
      (Harness click on the button), and only once. — `examples/tests/apps.rs` (settings app: Close button → `take_close_request` once)
- [x] `lipos-winit` unit test: `Window` options produce the expected `WindowAttributes` (min/max/resizable). — `window::tests::options_become_window_attributes`
- [x] `cargo build -p lipos-examples --bins` and the gate pass; cross-target type-check (windows-gnu, darwin)
      passes.
- [x] Manual or phase-4 evidence: window opens centred (X11/Windows/macOS) and closes on the button. — centred: CI 48712814285 screenshots; close: the apps.rs test above (no manual click on a real window)

## Security Considerations
N/A.

## Risk Notes
- Centring on multi-monitor setups with mixed DPI: winit physical coordinates only (buttre's lesson: mixing in
  OS metrics breaks under DPI virtualisation).
- Rollback: revert; shorthands keep their current signatures except the phase-1 maker change.

## Deviation Log
None.
- Decision: apps get the close handle after `App::new`, so a tree built before it reaches it through a
  `Callback` (smoke example, buttre) or a `.lps` callback wired in the maker (settings example).
  Why: the root is built before the App exists. Impact: docs/examples only. Revert: n/a.
