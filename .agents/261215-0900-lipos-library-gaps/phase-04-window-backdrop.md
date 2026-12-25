---
phase: 4
title: "Native message box + live window backdrop"
status: completed
branch: feat/window-backdrop
checkpoint: true
---

# Phase 4: Native message box + live window backdrop

## Context Links
- Plan: `plan.md` (D7). Earlier NO-GO: `../261212-2154-lipos-design-tokens-platform-integration/phase-06-window-backdrop.md`.

## Overview
`lipos_winit::dialog::MessageDialog` over rfd; the theme's `Backdrop` (Mica, Acrylic) drawn live by Windows 11 behind the window.

## Key Insights
- softbuffer is still 0.4.8 (no `AlphaMode`), but on Windows it BitBlts a 32-bit DIB: the top byte reaches DWM once the window has an empty blur-behind region. Spike (winit 0.30.13 + softbuffer 0.4.8 + DWM): alpha 0 shows the backdrop, `0x80202020` blends as premultiplied.
- Lipos's raster assumes an opaque destination (writes alpha 255), so the alpha is not rendered: the presenter keys it. Pixels exactly equal to the window fill (`Backdrop::solid(bg)`) go out transparent, the rest opaque. Edges anti-aliased against the fill keep the fill's colour (close to the material's own).
- macOS softbuffer uses `kCGImageAlphaNoneSkipFirst` (alpha ignored); X11/Wayland use XRGB: no live material there yet.

## Requirements
- `MessageDialog::new().level().title().message().buttons().show(Sender<MessageAnswer>)`, off the event loop; a box that fails answers `Cancel`.
- Windows 11 (DWMWA_SYSTEMBACKDROP_TYPE accepted): Mica/Acrylic live, tint follows the theme's lightness, switches at run time with the theme. Elsewhere / GPU presenter: solid fill as before.

## Architecture
`Embedded::frame` → `App::window_backdrop()` → `WindowBackdrop::sync` → `Present::set_backdrop_key` + `windows_backdrop::show/hide` (DWM) → whole frame re-presented on a key change.

## Related Code Files
- lipos: `app_theme.rs` (`App::window_backdrop`), `app_runner.rs` (field visibility), `theme/backdrop.rs` (docs).
- lipos-winit: `backdrop.rs`, `windows_backdrop.rs`, `present.rs`, `embedded.rs`, `message_dialog.rs`, `dialog.rs`, `lib.rs`, `Cargo.toml` (feature `backdrop`).
- examples: `showcase/pages/windows.rs`, `windows/messages.rs`, `windows/apps.rs`.

## Implementation Steps
1. Spike on Windows 11 (alpha through softbuffer + DWM). GO.
2. Keyed copy in the soft presenter; `Present::set_backdrop_key`.
3. `WindowBackdrop::sync` + Windows DWM module; reset on presenter change.
4. `MessageDialog`; showcase sections; CHANGELOG.

## Todo List
- [x] Spike: alpha reaches DWM on Windows 11
- [x] Keyed presenter + test
- [x] Backdrop sync + DWM attributes, verified light and dark on Windows 11
- [x] MessageDialog, verified on Windows 11 (Yes/No/Cancel, answer No)
- [x] Showcase sections, CHANGELOG
- [x] Review findings fixed (reviewer: 1 P2, 3 P3)
- [x] Gate green, PR merged (PR #34, `9fb4197`)

## Success Criteria
- Fluent showcase on Windows 11: window background pixels follow the wallpaper tint (light (249,241,237), dark (38,30,26) on the test machine) instead of F3F3F3/202020; Material stays FEF7FF.
- check.sh, cross clippy, cargo deny green.

## Risk Assessment
- Relies on softbuffer's Windows backend copying the top byte (true in 0.4.8). A softbuffer upgrade must recheck it; rollback = feature `backdrop` off.
- Colour key: a widget filled with exactly the window fill shows the material too (same colour as intended).

## Security Considerations
None (window attributes, system dialogs with app text).

## Next Steps
- macOS vibrancy: needs alpha in the presenter (softbuffer with `AlphaMode`, or the Metal presenter with a non-opaque alpha mode) and a Mac to verify.

## Deviation Log
- Decision: GO for Windows only (spike 2026-12-15, Windows 11 of the user's machine driven from WSL). macOS/Linux keep the NO-GO.
- Decision: colour key in the presenter instead of rendering alpha (the raster writes alpha 255 everywhere).
- Decision: no custom button labels in `MessageButtons`: rfd ignores them on Windows without Common Controls 6, so they would differ by system.
- Surprise: without an exe manifest asking for Common Controls 6 the Windows message box has classic buttons (documented).
- Review fix (P2): winit resets the window's dark mode to the system's on every settings change without an event; `SystemBackdrop::keep` re-asserts the app's tint each frame while live (read, write only if it differs).
- Review fix (P3): `hide` and a failed `show` give the dark mode back to winit's (`window.theme()`), not the app's last.
- Review fix (P3): MessageDialog docs: macOS uses a CFUserNotification alert, labels are English on macOS/Linux, closing an OK-only box answers what the system reports.
- Review fix (P3): `sync` takes a `SystemBackdrop` trait; `backdrop_tests.rs` covers going live, re-tint, keep/reset, hide once, presenter or system refusing (no keyed frame).

## Evidence
- Spike captures `D:\lipos-probe\sp-{none,mica,acrylic}.png`; Fluent `fl-mica.png` (light), `fl-dark.png` (dark), `mat.png`; message box `msg.png` + log `answer No`.
