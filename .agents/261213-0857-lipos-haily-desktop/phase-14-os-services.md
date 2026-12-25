---
phase: 14
title: "OS services: dialogs, clipboard image, DnD, open"
status: in-progress
priority: P1
effort: "6d"
dependencies: [12]
tier: medium
checkpoint: true
---

# Phase 14: OS services: dialogs, clipboard image, DnD, open

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- [plan](./plan.md) · [scout-report](./scout-report.md) (P0-7) · [HostScout](./research/HostScout.md) §P0-7 · [outline](./research/phase-outline.md) §14 · [phase 12](./phase-12-multi-window-host.md)

## Overview
OS integration Haily's composer needs: non-blocking file dialogs, clipboard images, file drag-and-drop into widgets, open URL. Checkpoint D (phases 12–14).

## Key Insights
- `Platform` (`libs/lipos/src/platform.rs:15-29`) only has text clipboard/IME/cursor; extend with defaulted methods (no_std).
- `Event` is `#[non_exhaustive]` (`event.rs:100-190`); pointer events get scaled in `app_scale::logical_event` (`app_scale.rs:36`) — new `pos`-carrying variants must be added there.
- `embedded.rs:184` `_ => {}` drops `HoveredFile/DroppedFile/HoveredFileCancelled`.
- arboard is `default-features = false` (`lipos-winit/Cargo.toml:18`); zbus 6 optional Linux dep (`:30`).
- Async delivery exists: `App::channel` (`app_input.rs:153`), waker → proxy; phase 10 coalesces wakes.
- `Bitmap` = `Arc` BGRA (`canvas/bitmap.rs:32`), ctor `Bitmap::from_bgra(w, h, Vec<u8>) -> Option<Self>` (`:37`).

## Requirements
- Functional: core `Platform::open_url(&str) -> bool`, `clipboard_image() -> Option<Bitmap>`, `set_clipboard_image(&Bitmap)`; `Event::FileHover{pos, paths: Vec<String>}`, `FileDrop{pos, paths}`, `FileHoverCancel`, routed BottomUp to widget under last known pointer pos (documented limitation); `DropArea` widget (`on_drop(Vec<String>)`, hover highlight via Look). `lipos_winit::dialog`: `open_file`, `open_files`, `pick_folder`, `save_file` with filters/title/start dir, result into a `Sender<Option<…>>`; never blocks loop. Host: arboard `image-data` (+ `wayland-data-control`), `open` crate for URLs; winit file events batched per drop (winit sends one event per path).
- Non-functional: core no_std; `cargo deny` clean, single zbus version; dialogs run on rfd's async executor thread / main-thread where the OS requires (macOS).

## Architecture
- Core: `FileDrop` routing reuses mouse BottomUp path with stored `last_pointer` in App. `DropArea` consumes `FileHover` (sets hover), `FileDrop` (callback), `FileHoverCancel`.
- Host `embedded.rs`: accumulate `HoveredFile`/`DroppedFile` paths within one event-loop turn, emit one core event at `about_to_wait`; paths via `to_string_lossy`.
- `dialog.rs`: builder `FileDialog::new().filter(name, exts).title(..)`; `.open_file(sender)` spawns `rfd::AsyncFileDialog` future on a `std::thread` with `pollster`-style block_on (or rfd's own), sends `Option<String>`. macOS requires main thread: use rfd's `set_parent` + async on main via winit proxy if needed.
- `WinitPlatform`: arboard `get_image`/`set_image` (RGBA) ⇄ `Bitmap::from_bgra` (channel swizzle); `open::that_detached(url)` restricted to http/https/mailto/file schemes.

## Assumptions
- **Claim:** rfd 0.16 `xdg-portal` feature pulls ashpd with zbus 5 vs our zbus 6 ⇒ duplicate. **Confidence:** medium. **How to verify:** `cargo tree -p lipos-winit -d --features dialogs`; if duplicate, accept (deny `multiple-versions = warn`) or use rfd `gtk3` backend; log decision.
- **Claim:** `open` crate is MIT and maintained. **Confidence:** high. **How to verify:** `cargo deny check`.
- **Claim:** arboard `image-data` pulls `image` (MIT/Apache) with acceptable footprint. **Confidence:** high. **How to verify:** `cargo tree -e features -i image`.
- **Claim:** winit 0.30 gives no cursor pos during OLE drag on Windows; last known pos may be stale. **Confidence:** medium. **How to verify:** manual drag test; documented.
- **Claim:** winit 0.30 has no Wayland file DnD. **Confidence:** medium. **How to verify:** winit source `platform_impl/linux/wayland`; documented gap, phase 20 revisits.
- Create: `libs/lipos/src/widgets/drop_area.rs`, `widgets/drop_area_tests.rs`, `libs/lipos-winit/src/dialog.rs`, `libs/lipos-winit/examples/composer.rs`
- Modify: `libs/lipos/src/{platform.rs,event.rs,app_scale.rs,app_runner.rs,widgets.rs,prelude.rs}`, `libs/lipos-winit/src/{platform.rs,embedded.rs,lib.rs}`, `Cargo.toml` (rfd, open, arboard features, feature `dialogs`), `deny.toml` only if a licence exception is required (justify in PR), `.github/workflows/ci.yml`, `CHANGELOG.md`

## Implementation Steps
1. Core Platform defaults + file events + `logical_event` scaling + routing; `DropArea`.
2. Host DnD mapping/batching; clipboard image via arboard; `open_url` with scheme allow-list.
3. `dialog.rs` on rfd async + `App::channel`.
4. `composer.rs`: TextEdit + DropArea (file chips), Ctrl+V image thumbnail, open/save dialog buttons, link opens browser; `--smoke` mode.
5. `cargo deny`, duplicate review; CHANGELOG; Cellos sync.
6. Checkpoint D.

## Todo List
- [x] core API + DropArea (`Platform::open_url/clipboard_image/set_clipboard_image`, `Event::FileHover/FileDrop{pos: Option<Point>}/FileHoverCancel`, `App::platform` handle)
- [x] host DnD (`files.rs` ordered batch) / clipboard image (arboard image-data) / open (`open` 5, http/https/mailto, off UI thread)
- [x] dialogs (`lipos_winit::dialog::FileDialog`, rfd 0.17 xdg-portal, thread + catch_unwind)
- [x] composer example + CI `composer --smoke` on 3 OS
- [x] deny + checkpoint D (reviewer: 2 blocker/3 major/4 minor, all fixed)
- [x] PR #16 (merged 86a2252; CI `composer --smoke` printed `clipboard image: Some((2, 1))` on Linux, Windows, macOS), Cellos sync (gui 3663c6e)
- [ ] Manual: drop files from Explorer/Finder onto composer, paste screenshot, open/save dialogs on Windows/macOS/Linux

## Success Criteria
- `cargo test -p lipos drop_area`: `file_drop_routes_to_widget_under_pointer`, `file_hover_cancel_clears_highlight`, `file_events_scaled_logical`; `platform_defaults_return_none`.
- `cargo test -p lipos-winit`: `dropped_files_batched_into_one_event`, `open_url_rejects_unknown_scheme`, `clipboard_image_roundtrip_bgra` (`#[ignore]` where no display).
- `cargo deny --all-features check` clean (warnings reviewed); riscv64 core build.
- Checkpoint D: `scripts/check.sh`, `cargo test --workspace`, CI `desktop-smoke` runs `smoke`, `two_windows --smoke`, `composer --smoke` on ubuntu/windows/macos; manual composer pass (drop, paste image, each dialog, link) on Windows + one other OS recorded; `hc-review` over 12–14 diff; Cellos gate.

## Risk Assessment
- Dialog thread vs macOS main-thread rule: verify on macOS CI manual run; fallback to main-thread async via proxy.
- Large clipboard images: cap to e.g. 8192² else `None`.
- Rollback: revert PR; core API additive; dialogs behind `dialogs` feature.

## Security Considerations
- `open_url` scheme allow-list (no `javascript:`/custom handlers); paths passed as data, never executed.
- Clipboard image size cap prevents memory exhaustion; dropped paths are untrusted strings for the app.

## Next Steps
Phase 15 shows pasted/dropped images; phase 20 adds Wayland DnD/clipboard parity.

## Deviation Log
None.
- rfd 0.18 needs rustc 1.92 (> MSRV 1.89): rfd 0.17.2 used (same API; 0.17 portal wait can spin if D-Bus drops — upstream, fixed in 0.18).
- winit 0.30 never reports a drag position (and the pointer is outside the window when a drag starts elsewhere): `FileHover/FileDrop.pos` is `Option<Point>`; `None` → first DropArea in event order takes it.
- `file:` URLs dropped from the allow-list (ShellExecute runs programs / SMB credential leak); `open_url` returns true once handed to a launcher thread.
- `App::platform()` returns a handle following `set_platform` (adapters install their platform after the app is built).
- App sends `FileHoverCancel` before each FileHover and after each FileDrop so only one DropArea stays lit.

## Evidence
- Tests: `drop_area_tests` (6: routing, single highlight, None pos, scaled, platform defaults, late platform handle), lipos-winit `files` (batching, order), `services` (URL allow-list incl. file:/UNC, RGBA⇄BGRA, size cap).
- CI first run: smoke checks ran inside `run_app`'s closure before the adapter installed its platform (clipboard `None`); fixed 53fccb5 by checking from a timer after the first frame.
- Windows 11 desktop (2026-12-15, release, driven over UI Automation): clipboard image paste shows the image; Attach opens the system dialog with its title and Images filter. Drop from Explorer and the dialog round trip on macOS/Linux still manual (`docs/platform-matrix.md`).
- Windows 11 (2026-12-15): files dropped from Explorer onto the composer attach (user run). macOS/Linux dialogs and drop still manual.
