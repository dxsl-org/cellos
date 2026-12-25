---
phase: 18
title: "Webview window (wry)"
status: in-progress
priority: P1
effort: "5d"
dependencies: [12]
tier: thinking
checkpoint: true
---

# Phase 18: Webview window (wry)

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On a divergent edge case choose the smallest reversible option, log four lines, continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- Plan: [plan.md](./plan.md) D8 · Gap: [scout-report.md](./scout-report.md) P0-8 · Evidence: [HostScout](./research/HostScout.md) §P0-8 · Brief: [phase-outline](./research/phase-outline.md) §18
- Depends on [phase-12](./phase-12-multi-window-host.md) (`Host`, `WindowOpener`)

## Overview
New std crate `libs/lipos-webview` (wry 0.57): on-demand top-level webview window for Haily's SkillUi sandbox, fully released on close, with CSP, navigation lockdown and a postMessage bridge. Checkpoint.

## Key Insights
- No wry anywhere in the repo (HostScout §summary); `Embedded` docs anticipate "windows drawn by other means beside it" (`libs/lipos-winit/src/embedded.rs:34-47`).
- winit 0.30 (`libs/lipos-winit/Cargo.toml:16`) uses raw-window-handle 0.6, matching wry 0.5x.
- Workspace members list (`Cargo.toml:3-11`) needs the new crate; MSRV 1.89 (`libs/lipos-winit/Cargo.toml:5`).
- Linux wry needs GTK main context; macOS WKWebView main thread.

## Requirements
- Functional: `WebviewWindow::builder().title().size().html(&str) | .dir(path).csp(&str).allow_origin(&str).on_message(Fn(String)).open(&opener) -> WebviewHandle{ post(String), eval(&str), close(), id() }`. Folder content served by custom protocol `lipos://localhost/…` with `Content-Security-Policy` header; navigation outside protocol/allow-list denied; new-window requests denied; devtools only `cfg(debug_assertions)`.
- Bridge: JS `window.ipc.postMessage(s)` → `on_message`; Rust `post(s)` → `window.dispatchEvent(new MessageEvent('message',{data}))` with JSON-escaped data.
- Release: drop handle or close button ⇒ drop `WebView` then winit window; Host forgets id.
- Non-functional: core crates untouched; no Lipos dependency on GTK unless `lipos-webview` used.

## Architecture
- `lipos-webview` registers a window kind with phase-12 `Host` (trait `HostWindow { handle_event, about_to_wait, close }` or equivalent extension point added there); holds `wry::WebView` + `Rc<winit::Window>`.
- Messages from wry IPC thread → `App::channel` sender of the opener app (cross-thread safe).
- Linux: Host `about_to_wait` pumps `gtk::main_iteration_do(false)` while any webview open (feature `gtk-pump`); fallback documented: helper process.
- Path resolution for `dir`: canonicalize, reject `..`/symlinks escaping root, MIME by extension.

## Assumptions
- **Claim:** phase 12 exposes a Host extension point for non-`Embedded` windows. **Confidence:** medium. **How to verify:** read phase-12 file / merged `lipos-winit/src/host.rs`; if absent, add it here and log deviation.
- **Claim:** wry 0.57 builder APIs `with_custom_protocol`, `with_navigation_handler`, `with_new_window_req_handler`, `with_ipc_handler`, `build(&window)` exist. **Confidence:** medium. **How to verify:** `~/.cargo/registry/src/*/wry-0.57*/src/lib.rs`.
- **Claim:** wry dep tree passes `cargo deny` (licences, no unmaintained gtk3 advisories). **Confidence:** low. **How to verify:** `cargo deny check` on branch; gtk-rs 0.18 has RUSTSEC unmaintained notices → may need deny exception scoped to Linux.
- **Claim:** gtk pumping from winit loop works with winit 0.30 X11/Wayland. **Confidence:** low. **How to verify:** spike example on ubuntu CI first day.

## Related Code Files
- Create: `libs/lipos-webview/{Cargo.toml,src/lib.rs,src/protocol.rs,src/bridge.rs,src/protocol_tests.rs,examples/skill_ui.rs}`
- Modify: `Cargo.toml` (workspace members), `libs/lipos-winit/src/host.rs` (extension point if missing), `.github/workflows/ci.yml` (webview smoke + Windows process count), `deny.toml`, `CHANGELOG.md`

## Implementation Steps
1. Day-1 spike: wry window on Host on Linux/Windows/macOS CI; decide GTK pump vs helper (log).
2. Crate skeleton, builder, open/close via opener, drop order.
3. `lipos://` protocol (dir + html), CSP header, path sanitising.
4. Navigation + new-window deny; devtools gating.
5. IPC bridge both directions through `App::channel`.
6. `examples/skill_ui.rs` (mirrors SkillUiTab: list → open sandbox → message round-trip) with `--smoke N` mode doing N open/close cycles.
7. CI: Windows job counts `msedgewebview2.exe` children after 20 cycles; Linux job under Xvfb.

## Todo List
- [x] Spike + decision (GTK pumped from `HostWindow::about_to_wait` every 16 ms while open; GDK forced to X11; ran locally under X11: echo ok ×3)
- [x] Builder/open/close (`lipos-webview` crate; lipos-winit `HostWindow`, `WindowOpener::open_window/close`)
- [x] Protocol + CSP (`protocol.rs`)
- [x] Nav lockdown (`nav.rs`; new windows, downloads, permissions denied; devtools debug only)
- [x] Bridge (`bridge.rs`; posts wait for page load; IPC only from own origin, ≤1 MiB)
- [x] Example + CI (`examples/skill_ui.rs`; CI smoke 3 OS, Windows WebView2 process gate)
- [ ] PR (CI), Cellos sync (not needed: Cellos does not use lipos-webview; lipos-winit host change synced)
- [ ] Manual run on Windows 11, macOS and Ubuntu with screenshot

## Success Criteria
- `cargo test -p lipos-webview`: `protocol_rejects_parent_traversal`, `protocol_rejects_symlink_escape`, `protocol_sets_csp_header`, `nav_denies_https_external`, `post_escapes_quotes_and_newlines`.
- CI Windows: `skill_ui --smoke 20` then process count of `msedgewebview2.exe` with our parent PID == 0 (within 5 s).
- CI Linux/macOS: `skill_ui --smoke 5` exits 0, log contains `skill_ui: echo ok`.
- **Checkpoint:** `cargo test --workspace`, `cargo deny check`, riscv64 no_std build of core unchanged, manual run on Windows 11 + macOS + Ubuntu with screenshot, hc-review.

## Risk Assessment
- GTK loop conflict on Linux (high) → helper-process fallback. WebView2 runtime missing on Windows 10 → error `Error::WebviewUnavailable`, Haily shows message. Leaked processes → CI gate.
- Rollback: revert PR; new crate only, nothing depends on it except Haily. Host extension point revert needs Cellos sync only if Cellos uses lipos-winit (it does not).

## Security Considerations
- Untrusted skill HTML: strict default CSP (`default-src lipos:; script-src lipos: 'unsafe-inline'` configurable), no remote navigation, no new windows, no file:// access, devtools off in release.
- IPC messages are untrusted strings: app must validate; size cap 1 MiB per message, dropped beyond.
- Path traversal blocked in protocol handler (tests above).

## Next Steps
Haily SkillUiTab migration; phase 20 adds Wayland run of the webview smoke.

## Deviation Log
- Messages: wry's IPC handler already runs on the loop's thread, so `on_message` is called directly (no `App::channel`); the Host runs every window on that thread.
- Host extension point added here (phase 12 had none): `HostWindow` trait + `WindowOpener::open_window(|event_loop, opener| …)` (maker may return `None` to decline) and `WindowOpener::close(id)`. Host now closes before opening in a turn (macOS panicked when a new window became key while a closing webview window was torn down).
- Linux: the webview sits in a GTK window the crate owns (wry `build_gtk`), known to the host by a synthetic `WindowId` counting down from `u64::MAX`; GTK advanced from its `about_to_wait` every 16 ms while open. First tried wry `build()` on winit's X11 window: WebKitGTK's foreign GtkWindow outlived the X window → `BadWindow` on close in CI. Works on X11 and Wayland (WSLg Wayland run: echo ok ×3).
- No `Error::WebviewUnavailable` variant: failure is reported on the handle (`WebviewHandle::error()`) and the window is not made; the host's loop goes on.
- Own origin per platform (`http://lipos.localhost` on Windows, `lipos://localhost` elsewhere); `with_html` content is served through the protocol too, so CSP applies uniformly.
- deny: RUSTSEC-2024-0370 (proc-macro-error via gtk-rs 0.18 macros) ignored with reason; CI installs `libwebkit2gtk-4.1-dev` for the check job and Linux smoke (`WEBKIT_DISABLE_DMABUF_RENDERER=1` under Xvfb).
- Review (reviewer): 0 blocker, 6 major, 6 minor — all fixed: downloads and permissions denied; posts queued until page load; IPC from own origin only; drop/close before creation cancels the window; no `set_bounds` on a top-level webview; own origin narrowed per platform; no stand-in window on failure (maker declines); invalid CSP header reported; stale close ignored; docs narrowed (frames/fetch by CSP, WebRTC not governed); interactive example no longer closes itself.

## Evidence
- PR #21 CI green on 3 OS: Linux (Xvfb) and macOS `skill_ui --smoke 5` → echo ok ×5 + cycles done; Windows 20 cycles → `WebView2 processes left: 0`.
- Delta review (reviewer): 0 blocker/major, 2 minor fixed — queued maker held an opener (cycle leaking the host state; now the host passes the opener; test `a_window_never_made_frees_its_callbacks_with_the_host`), hidden GTK window leaked on invalid CSP (configure first); GTK init on another thread is an error, not a panic.
- `cargo test -p lipos-webview`: protocol_rejects_parent_traversal, protocol_rejects_symlink_escape, protocol_sets_csp_header, nav_denies_https_external, post_escapes_quotes_and_newlines, handle drop cancels, posts wait for load; `cargo test -p lipos-winit --lib host` incl. close by id.
- Local X11 (WSLg, `env -u WAYLAND_DISPLAY`): `skill_ui --smoke 3` → `echo ok` ×3, `cycles done`, exit 0.

- Windows 11 desktop (2026-12-15, release): `skill_ui --smoke 5` printed 5× `echo ok` + `cycles done`; the Skill window shows its page (screenshot `D:\lipos-probe\skill-web.png`). macOS and Ubuntu runs still manual.
