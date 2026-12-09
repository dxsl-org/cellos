# Phase 04: `viui-winit` desktop adapter

## Context Links
- [plan.md](plan.md) D3, A1 · [phase-03](phase-03-viui-cellos.md)
- Research §Kiến trúc đích (winit `ApplicationHandler`, softbuffer), §Gotchas (pixel format, DPI)

## Overview
Add a std crate that runs any `IntoNode` tree in a desktop window:
- winit 0.30 `ApplicationHandler` owns the loop;
- softbuffer presents the CPU frame;
- events are translated to `viui::event::Event`.

It ships with an example (the counter from `counter.vi` plus a Markdown pane). This is the first proof that the
core runs outside Cellos.

## Key Insights
- **Pixel format.** softbuffer takes `0RGB u32`, and the core draws `Bgra8888`. On little-endian targets these are
  the same bytes as `Xrgb8888`, so the frame may be usable without conversion. Verify; otherwise convert the
  damaged rows only.
- **DPI.** Layout is in physical pixels. This phase scales the font (`FontContext::size_px × scale_factor`) and
  leaves widget metrics unscaled; full HiDPI scaling is out of scope (plan §Scope).
- **Timing.** `ViApp::tick_with_dt` gets `dt` from `Instant`. Redraw is requested only when `tick` returns true.
- **Workspace.** The crate is std-only with its own `[workspace]`, excluded from the no_std gui workspace (as
  `vi-compiler` is). It keeps its own `Cargo.lock`.

## Requirements
- `gui/libs/viui-winit` (MIT OR Apache-2.0 like the tools, or MIT like `viui`; pick MIT for consistency with the
  core it wraps):
  - `run(title, size, root: impl FnOnce() -> Box<dyn ViNode>)`;
  - `softbuffer` target implementing `PixelTarget`;
  - event translation: mouse, wheel, keys, text input → `Event`;
  - theme from `winit::window::Theme` → `theme::set_system`.
- Example `examples/counter.rs`: uses `viui_build`/`include!` of `counter.vi` and a `markdown()` pane.
- Tests (headless, no display):
  - event translation table (winit event → `Event`);
  - rendering the example tree into a `BufferTarget` matches the Cellos path byte for byte (same core, same
    fonts).
- CI:
  - `cargo test` for the crate on x86_64 Linux;
  - `cargo check --target x86_64-pc-windows-gnu` and `--target aarch64-apple-darwin` (A1).
- Manual: run the example on Linux (X11/Wayland) and record a screenshot in the phase results.

## Architecture
```mermaid
sequenceDiagram
  participant W as winit event loop
  participant A as viui-winit App
  participant V as viui::ViApp
  participant S as softbuffer
  W->>A: window_event(..)
  A->>V: tick_with_dt([Event], dt)
  V-->>A: needs redraw
  A->>W: request_redraw
  W->>A: RedrawRequested
  A->>S: buffer_mut() as PixelTarget
  A->>V: render(target)
  A->>S: present()
```

## Related Code Files
- New: `gui/libs/viui-winit/{Cargo.toml, Cargo.lock, src/{lib.rs, target.rs, events.rs, app.rs}, examples/counter.rs, tests/*.rs}`
- Edit: `gui/Cargo.toml` (`exclude`), `.github/workflows/ci.yml` (host step + check targets), `gui/README.md`

## Implementation Steps
1. Verify A1 with a throwaway `cargo check` of winit + softbuffer for both foreign targets; record the outcome.
2. Target + event translation with tests.
3. App loop + example; run it on Linux.
4. CI steps.

## Todo List
- [ ] A1 check
- [ ] target, events (+tests)
- [ ] app loop, example, Linux run
- [ ] CI

## Success Criteria
- Crate tests pass; the example renders the same bytes as the Cellos renderer for the same tree and size.
- `cargo check` passes for Windows and macOS targets (or the hosted-runner fallback is in place).
- The example window opens on Linux and the counter increments (screenshot in results).

## Risk Assessment
- Medium-low; this is a new crate with no Cellos consumers.
  - Risk: winit/softbuffer API churn. Mitigation: pin versions in `Cargo.lock`.
  - Risk: CI without a display. Mitigation: tests are headless; the window run is manual.
- Rollback: delete the crate and its CI step.

## Security Considerations
- New third-party dependencies (winit, softbuffer, raw-window-handle and their trees) enter only the excluded std
  workspace, never the Cellos images. `cargo deny` should cover the crate's lock file if the repo's deny config
  scans excluded workspaces; otherwise add it.

## Next Steps
Phase 05 proves the viUI crates build on their own, outside the Cellos tree.
