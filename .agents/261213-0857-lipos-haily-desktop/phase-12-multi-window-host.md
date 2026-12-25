---
phase: 12
title: "Multi-window host + window control"
status: completed
priority: P1
effort: "6d"
dependencies: []
tier: thinking
checkpoint: false
---

# Phase 12: Multi-window host + window control

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- [plan](./plan.md) D7 · [scout-report](./scout-report.md) (P0-5) · [HostScout](./research/HostScout.md) §P0-5, §Architecture · [outline](./research/phase-outline.md) §12

## Overview
A crate-level multi-window runner (`lipos_winit::Host`), runtime window opening from UI code, and window control (drag, resize, min/max, state, geometry) via `Platform` default methods. Unblocks 13, 14, 18, 19.

## Key Insights
- Single-window runner: `Handler` (`libs/lipos-winit/src/app.rs:19`) with `EventLoopProxy<()>` (`:23`); any `CloseRequested` exits the loop (`:79-81`); `user_event(.., (): ())` (`:97`). `start()` builds `EventLoop::new()` (`lib.rs:74-85`).
- `Embedded` is already per-window: `new` (`embedded.rs:87`), `id` (`:129`), `handle_event` (`:136`), `wake` (`:191`), `about_to_wait` (`:199`), `take_close_request` (`:213`). `examples/two_windows.rs` hand-rolls a `HashMap<WindowId, Embedded>` host.
- `Platform` (`libs/lipos/src/platform.rs:15-29`) has 4 methods; `CursorIcon` is `#[non_exhaustive]` (`:35-51`), mapped in `lipos-winit/src/platform.rs:69` `shape`. Widgets reach it via `EventCx::platform()` (`event.rs:260`).
- `ScaleFactorChanged` handled at `embedded.rs:144`, `inner_size_writer` ignored; `Resized` at `:138`.
- `Window::attributes()` (`window.rs:116`); only `centre_on_monitor` (`app.rs:119`) touches position.

## Requirements
- Functional: `Host` with `HashMap<WindowId, Embedded>`, `enum HostEvent { Wake(WindowId), Open(Box<Pending>), Exit }`; exit on last close or `Host::exit`; `run_app`/`Window::run` thin wrappers. `WindowOpener` (Clone, main-thread, std) `open(Window, impl FnOnce() -> App + 'static) -> WindowHandle` (id resolves on next loop turn; see Assumptions). Core `Platform` defaults: `begin_window_drag()`, `begin_window_resize(ResizeEdge)`, `set_window_state(WindowState)`, `window_state() -> WindowState`; `CursorIcon::{ResizeNwse, ResizeNesw}`; `App::window_state() -> Signal<WindowState>` fed by host from Resized/Occluded. `Window::position`, `Window::maximized`; `Embedded::geometry() -> WindowGeometry{pos, size, maximized, monitor}` + `Embedded::on_geometry`. Honour `inner_size_writer`.
- Non-functional: core stays no_std (defaults no-op/`Restored`); Wayland ignores position (documented); no serde.

## Architecture
- `host.rs`: `Host { windows, pending: Rc<RefCell<VecDeque<Pending>>>, proxy: EventLoopProxy<HostEvent> }` implements `ApplicationHandler<HostEvent>`; `about_to_wait` drains pending opens, min deadline over windows.
- `WindowOpener` = clone of `Rc<RefCell<VecDeque>>` + proxy; given to the startup closure and stored in each window's `WinitPlatform`; apps get it via `lipos_winit::opener(cx.platform())` downcast helper (`Platform::as_any` default returning `None`) or captured at startup.
- `WinitPlatform` holds `Rc<winit::window::Window>` → `drag_window()`, `drag_resize_window(dir)`, `set_minimized`, `set_maximized`, `is_maximized`.
- `ResizeEdge`, `WindowState` in core `platform.rs` (`#[non_exhaustive]`).

## Assumptions
- **Claim:** `WindowOpener::open` cannot create synchronously (needs `ActiveEventLoop`), so it returns a `WindowHandle` whose `WindowId` resolves after the next `about_to_wait`; outline's "`-> WindowId`" refined to that. **Confidence:** high. **How to verify:** winit 0.30 `ActiveEventLoop::create_window` signature.
- **Claim:** `Platform::as_any` downcast is acceptable in core (no_std `core::any::Any`). **Confidence:** high. **How to verify:** builds for riscv64.
- **Claim:** winit 0.30 `inner_size_writer.request_inner_size` works on Windows/macOS. **Confidence:** medium. **How to verify:** host test with synthetic `ScaleFactorChanged`.
- **Claim:** Cellos implements `Platform`; new defaulted methods compile unchanged there. **Confidence:** high. **How to verify:** `rg "impl Platform for" /home/dmin/cellos`; Cellos gate.

## Related Code Files
- Create: `libs/lipos-winit/src/host.rs`, `host_tests.rs`, `geometry.rs`
- Modify: `libs/lipos-winit/src/{app.rs,lib.rs,embedded.rs,platform.rs,window.rs}`, `examples/two_windows.rs`
- Modify: `libs/lipos/src/platform.rs`, `app_runner.rs`/`app_input.rs` (window_state signal), `lib.rs`, `CHANGELOG.md`

## Implementation Steps
1. Core: `ResizeEdge`, `WindowState`, Platform defaults, diagonal cursors, `App::window_state`/`set_window_state_signal`.
2. `Host` + `HostEvent`; port `Handler` users (`run`, `run_app`, `Window::run`) onto it; delete `Handler`.
3. `WindowOpener` + pending queue; per-window `CloseHandle` closes only its window.
4. `WinitPlatform` window control + cursor mapping; Resized/Occluded → state signal.
5. Geometry builder options, `Embedded::geometry`/`on_geometry`; `inner_size_writer`.
6. Rework `two_windows.rs`: button opens second window at runtime, each closes independently; smoke mode flag (`--smoke`) for CI.

## Todo List
- [x] core Platform/WindowState
- [x] Host runner, remove Handler
- [x] WindowOpener
- [x] window control + cursors
- [x] geometry + DPI writer
- [x] two_windows rework

## Success Criteria
- [x] `cargo test -p lipos-winit host_`: `host_exits_after_last_window`, `host_close_one_keeps_other`, `opener_queues_and_creates_on_next_turn` (logic tested without a display via a fake window factory), `scale_change_resizes_buffer`.
- [x] `cargo test -p lipos platform_defaults_are_noop`, `window_state_signal_updates`; `window.rs` test covers `position`/`maximized` attributes.
- [~] (Linux X11 proven locally; Windows/macOS only `cargo check`ed) `cargo run -p lipos-winit --example two_windows -- --smoke` exits 0 on Linux X11 (Xvfb), Windows, macOS (CI job extended in phase 13).
- [~] `cargo build -p lipos --target riscv64gc-unknown-none-elf` passes; Cellos gate not run (out of contract; Cellos `Platform` impls only gain defaulted methods).

## Risk Assessment
- Replacing `Handler` regresses single-window exit/centring: `smoke` example in CI unchanged must pass.
- Rollback: revert PR; additive core API (defaults); `lipos_winit` public API only grows (`Host`, `WindowOpener`).

## Security Considerations
None new; window control only acts on own windows.

## Next Steps
13 (frameless chrome), 14 (OS services), 18 (webview window on Host), 19 (GPU present in Embedded).

## Deviation Log
- Decision: `WindowOpener` has `open(Window, root)` (like `Window::run`) and `open_app(Window, FnOnce(Box<dyn Renderer>) -> App)` (like `run_app`); an App needs the window's renderer, so the plan's `FnOnce() -> App` is not possible.
- Deviation: no `HostEvent::{Open, Exit}` user events and no proxy in `WindowOpener`. Openers run on the loop thread inside a handler, which is always followed by `about_to_wait`, where the shared queue / exit flag (`Rc<Shared>`) is drained. The only user event is the internal `Wake(WindowId)`. `Pending` holds `Rc` closures and is not `Send`, so it could not travel in an event anyway.
- Deviation: `Host::exit` is `WindowOpener::exit` (`Host::run(self)` consumes the host). `Host::new()` is infallible; the event loop is built in `run`.
- Decision: open/close/exit rules live in `host_windows.rs` (`Windows<S: Slot>`), tested with fake slots and `WindowId::from(u64)`; `host.rs` is the winit glue. Test named `host_opener_queues_and_creates_on_next_turn` so the `host_` filter selects it; extra test `host_exit_ends_with_windows_open`.
- Decision: `WindowGeometry.position` is physical outer position (what winit reports and `Window::position` restores); `size` is logical inner size. `Window::position` overrides `centered`.
- Decision: DPI change keeps the logical size: requests `old_physical / old_scale * new_scale` through `inner_size_writer` and resizes the buffer before the following `Resized`. `scale_change_resizes_buffer` tests the size rule (an `InnerSizeWriter` cannot be built outside winit).
- Decision: `lipos_winit::opener(&dyn Platform)` downcasts via the new `Platform::as_any` (default `None`). `Embedded::new` (custom hosts) has no opener.
- Surprise: on WSLg's Wayland the loop stops receiving `RedrawRequested` after a couple of frames, so timers never fire; baseline `origin/main` `smoke` hangs the same way (`LIPOS_SMOKE=300` and `1000`). With `WAYLAND_DISPLAY=` (X11, as CI's Xvfb) both `smoke` and `two_windows --smoke` exit 0. Not in scope here (phase 20 Wayland parity).
