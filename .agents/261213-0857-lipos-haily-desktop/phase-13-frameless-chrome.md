---
phase: 13
title: "Frameless chrome + Win11 snap"
status: in-progress
priority: P1
effort: "6d"
dependencies: [12]
tier: thinking
checkpoint: false
---

# Phase 13: Frameless chrome + Win11 snap

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- [plan](./plan.md) D7 · [scout-report](./scout-report.md) (P0-5) · [HostScout](./research/HostScout.md) §P0-5 · [outline](./research/phase-outline.md) §13 · [phase 12](./phase-12-multi-window-host.md)

## Overview
Self-drawn window chrome: frameless + shadow builder options, core `DragRegion`/`ResizeBorder`/`TitleBarButtons` widgets, and Windows 11 snap layouts through a Win32 subclass answering `WM_NCHITTEST`.

## Key Insights
- `Window` builder (`libs/lipos-winit/src/window.rs:24-128`) has no decorations option; attributes built in `attributes()` (`:116`).
- Phase 12 supplies `Platform::begin_window_drag/begin_window_resize/set_window_state/window_state` and diagonal cursors.
- winit 0.30 has no `WM_NCHITTEST` hook ⇒ `SetWindowSubclass` with unsafe FFI in `lipos-winit` (crate allows unsafe; precedent `system_appearance/macos.rs`).
- `windows = 0.62.2` is optional, cfg(windows), features `["UI_ViewManagement"]` only (`lipos-winit/Cargo.toml:21`), enabled by `system-appearance` (`:42`).

## Requirements
- Functional: `Window::decorations(bool)`, `Window::shadow(bool)` (Windows `with_undecorated_shadow`; macOS default; X11/Wayland compositor-dependent, documented). Core widgets: `DragRegion` (press → `begin_window_drag`, double-click → toggle maximize), `ResizeBorder` (8 hit zones, cursors, `begin_window_resize`; hidden when maximized), `TitleBarButtons` (min/max-restore/close drawn with Look, reflect `App::window_state()`). `Platform::set_chrome_regions(ChromeRegions{caption: Vec<Rect>, maximize_button: Option<Rect>, minimize_button, close_button, resize_border: f32})` default no-op. Windows: subclass returns HTCAPTION/HTMAXBUTTON/HT*edges from reported regions; HTMAXBUTTON hover/press forwarded back as `Event::MouseMove/MousePress` so the widget paints its state. macOS: transparent titlebar + full-size content view option (traffic lights kept), documented.
- Non-functional: core no_std/forbid(unsafe); unsafe limited to `windows_chrome.rs` with `// SAFETY:` comments; regions in physical px (scaled by host).

## Architecture
- `TitleBarButtons`/`DragRegion` report their rects each layout into a per-App `ChromeRegions` collector, pushed via `set_chrome_regions` when changed (no per-frame FFI).
- `windows_chrome.rs` (cfg(windows)): `install(hwnd, Rc<RefCell<Regions>>)` → `SetWindowSubclass(proc, id, ptr)`; proc handles `WM_NCHITTEST` (screen → client coords), `WM_NCMOUSEMOVE/WM_NCLBUTTONDOWN/UP` on HTMAXBUTTON → synthesized events queued into `Embedded`; `WM_NCDESTROY` → `RemoveWindowSubclass` + drop box. HWND from `raw-window-handle` via winit.
- New `windows` features: `Win32_Foundation`, `Win32_UI_Shell`, `Win32_UI_WindowsAndMessaging`, `Win32_Graphics_Gdi` (if needed for ScreenToClient); new cargo feature `win-chrome` default-on for Windows.

## Assumptions
- **Claim:** `WindowAttributesExtWindows::with_undecorated_shadow` and macOS `with_titlebar_transparent`/`with_fullsize_content_view` exist in winit 0.30. **Confidence:** high. **How to verify:** `rg "fn with_undecorated_shadow|fn with_fullsize_content_view" ~/.cargo/registry/src/*/winit-0.30*`.
- **Claim:** returning HTMAXBUTTON from a subclass on a winit undecorated window shows the Win11 snap flyout. **Confidence:** medium (known pattern from Electron/Tauri). **How to verify:** manual on Windows 11 22H2+.
- **Claim:** HTMAXBUTTON suppresses client mouse messages, hence the forward. **Confidence:** high. **How to verify:** manual hover test.
- **Claim:** `DragRegion` double-click maps from existing click counting. **Confidence:** medium. **How to verify:** `rg "double|click_count" libs/lipos/src/event.rs`.
- **Claim:** `raw-window-handle` already in tree via winit. **Confidence:** high. **How to verify:** `cargo tree -p lipos-winit -i raw-window-handle`.

## Related Code Files
- Create: `libs/lipos/src/widgets/window_chrome.rs` (DragRegion, ResizeBorder, TitleBarButtons), `widgets/window_chrome_tests.rs`, `libs/lipos-winit/src/windows_chrome.rs`
- Modify: `libs/lipos/src/platform.rs` (`ChromeRegions`, `set_chrome_regions`), `widgets.rs`, `prelude.rs`; `libs/lipos-winit/src/{window.rs,platform.rs,embedded.rs,lib.rs}`, `Cargo.toml`, `examples/two_windows.rs`, `.github/workflows/ci.yml`, `CHANGELOG.md`, docs page on chrome

## Implementation Steps
1. Builder options `decorations`, `shadow`, macOS `transparent_titlebar`; tests in `window.rs` test module.
2. Core `ChromeRegions` + `set_chrome_regions` default.
3. Widgets with Harness tests (press on DragRegion calls fake platform drag; edge zones choose correct `ResizeEdge` + cursor; buttons render per state).
4. `windows_chrome.rs` subclass + forward; wire install in `Embedded::new` when decorations off.
5. `two_windows`: first window frameless with custom title bar, second framed.
6. CI: run `two_windows --smoke` in `desktop-smoke` on 3 OS; Wayland manual on WSLg until phase 20.

## Todo List
- [x] builder options
- [x] ChromeRegions
- [x] widgets + tests
- [x] Win32 subclass
- [x] example + CI (`two_windows --smoke` on 3 OS)
- [x] independent review (0 blocker, 1 major, 3 minor — fixed)
- [x] PR #15 (merged 934a029; CI `two_windows --smoke` printed `window created: true` and closed on Linux, Windows, macOS), Cellos sync (gui 41a0417)
- [x] Manual on Windows 11 (build 26220, 125 %): drag/edge resize/double-click maximize/buttons/open-close ×10 OK (user); snap flyout on max-button hover failed while not maximized → fixed in PR #28 (38fa271, Cellos gui 59ef684), verified on the same machine
- [x] User report: self-drawn caption larger than the system one → `TitleBarButtons` moved to WinUI 3 Fluent metrics (32/48 tall, 10-px glyphs, strokes round(scale) device px; PR #29 284a3c3, Cellos gui 3fb3d6e), measured on the same machine at 125 %: glyphs 13×1 / 13×13 / 13×13 px, 1-px strokes, restore crisp
- [ ] Manual on macOS: drag + resize (X11 automated: `scripts/x11-frame.sh`)

## Success Criteria
- `cargo test -p lipos window_chrome`: `drag_region_press_begins_drag`, `drag_region_double_click_toggles_maximize`, `resize_border_corner_picks_nwse`, `resize_border_hidden_when_maximized`, `title_buttons_reflect_state` (golden, PNG reviewed), `chrome_regions_reported_on_layout_change_only`.
- `cargo clippy -p lipos-winit --target x86_64-pc-windows-msvc --all-features` clean (CI check job).
- CI `desktop-smoke`: `two_windows --smoke` exit 0 on ubuntu (Xvfb), windows-latest, macos-latest.
- Manual (recorded in PR): Win11 snap flyout on max-button hover; drag, edge resize, double-click maximize on Windows/macOS/X11; WSLg Wayland.

## Risk Assessment
- Subclass lifetime bugs (use-after-free on close): box freed only in `WM_NCDESTROY`; manual close/reopen loop test.
- DPI mismatch in hit-test: regions stored physical, recomputed on ScaleFactorChanged.
- Rollback: revert PR; features additive; disable via `win-chrome` feature off without revert.

## Security Considerations
Unsafe FFI confined to one module, reviewed; no external input reaches it except window messages.

## Next Steps
Phase 20 adds Wayland CI for `two_windows`; Haily builds its title bar on these widgets.

## Deviation Log
- Decision: chrome widgets report their parts from `collect_dirty_handles` (fresh bounds) into `DirtyRect` keyed by node path (`report_chrome`; cleared per subtree on scoped resubscribe); the App pushes `ChromeRegions` to the platform only when they changed (and again after `set_platform`).
- Decision: `TitleBarButtons::new()` takes no state signal: it finds `App::window_state` through the `DirtyRect` when it joins a tree; close via `on_close(f)`.
- Decision: `ResizeBorder` fills the room it gets (the window), whatever its content's size.
- Decision: the subclass is installed lazily on the first `set_chrome_regions` (only apps using chrome widgets get it), regions read live at each `WM_NCHITTEST`, scaled by `GetDpiForWindow`. Non-client mouse over `HTMAXBUTTON` is sent back as client `WM_MOUSEMOVE/LBUTTONDOWN/UP` (no `Embedded` queue needed); winit's immediate client `WM_MOUSELEAVE` while over the button is swallowed; moving onto the caption sends a leave.
- Decision: `win-chrome` cargo feature (default on); `windows` features + Win32_Foundation/Gdi/HiDpi/Input_KeyboardAndMouse/Shell/WindowsAndMessaging; `WM_MOUSELEAVE` defined locally (would need Win32_UI_Controls).
- Deviation: on Windows the caption is non-client (HTCAPTION): widgets placed inside a `DragRegion` get no presses there — documented: put interactive widgets beside it.
- Deviation: no golden frame for the buttons; reviewed PNG (restored □, maximized ⧉ glyph, hover band) and a frame-equality test.
- Surprise: the gate showed Cellos mirrors `tools/lipos-{build,compiler,eject-tests}`; sync now rsyncs their sources too (Cargo.toml/lock excluded).
- Surprise (Win11 manual run): the snap layouts flyout never opened over the self-drawn maximize button while the window was not maximized, though `WM_NCHITTEST` answered `HTMAXBUTTON` correctly (probed). Cause: winit's undecorated-shadow `WM_NCCALCSIZE` leaves a 1-px non-client strip on top; with it Windows skips the flyout (A/B on the machine: no strip → flyout but no shadow; strip at bottom → flyout + shadow + border). Fix: `windows_frame.rs` moves the strip to the bottom, client moved up 1 px so client = outer (review: a shorter client drifted sizes through winit's client = outer maths).
- Note: the decorated second window's blue title bar is the user's "accent colour on title bars" setting (DWM `ColorPrevalence=1`); the self-drawn bar does not follow it.
- Surprise: local WSLg runs of `smoke`/`two_windows --smoke` paint but never close (timers stop without focus); CI is the check.

## Evidence
- `cargo test -p lipos --lib window_chrome` (6): drag_region_press_begins_drag, drag_region_double_click_toggles_maximize, resize_border_corner_picks_nwse, resize_border_hidden_when_maximized, title_buttons_reflect_state, chrome_regions_reported_on_layout_change_only; `window::tests` decorations attribute.
- clippy lipos-winit `--all-targets` windows-gnu, aarch64-apple-darwin, host: clean. `scripts/check.sh` OK.
- Win11 fix evidence (native build on the machine): flyout opens over the maximize button both normal and maximized (cursor driven by SetCursorPos, screenshots); client 450×350 for a 360×280 logical window at 125 %; `WM_NCHITTEST` scan: caption/client/HTMAXBUTTON/client/HTRIGHT across the bar, HTTOP top rows, HTBOTTOM bottom rows incl. the strip; `windows_frame` unit tests 2/2 on Windows.
- X11 (2026-12-15): `scripts/x11-frame.sh` drags the first `two_windows` window by its title bar (+150,+100 exactly) and resizes it by the corner (+100×+80) with xdotool under openbox; without a window manager it fails as it should. CI runs it on ubuntu-24.04. macOS drag + resize still manual.
