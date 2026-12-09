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
- [x] A1 check
- [x] target, events (+tests)
- [x] app loop, example, Linux run
- [x] CI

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

## Results (2026-12-09)
- `gui/libs/viui-winit` is an MIT, std crate with its own `[workspace]` and `Cargo.lock` (winit 0.30, softbuffer
  0.4). It is excluded from the gui workspace.
  - `run(title, size, root)` opens one window and runs one `ViApp` until the window closes. Errors come back as
    `Err(String)`.
  - `app.rs` (`ApplicationHandler`):
    - input is buffered as viUI events, and `about_to_wait` requests a redraw;
    - `RedrawRequested` ticks with `dt` from `Instant`, and a rendered frame requests one more redraw, so animations
      continue;
    - resize gives viUI a fresh back buffer and calls `mark_dirty`;
    - `Theme` and `ThemeChanged` go to `theme::set_system`;
    - the default font is Inter at `16 × scale_factor`.
  - `present.rs`: viUI draws into its own `BufferTarget`, because it repaints only dirty regions and softbuffer
    buffers may have `age() == 0`. Only the damaged rect is copied out, as BGRA → `0RGB` (alpha zeroed), plus a
    full copy when the buffer age is 0, then `present_with_damage`. Big-endian targets are a `compile_error!`.
  - `events.rs`: named keys map to `KeyPress`/`KeyRelease`, typed text to `Char` (not under Ctrl or Alt), and
    buttons and wheel carry the last cursor position. Wheel pixel deltas are converted at 20 px per line. The
    conventions are the same as `viui_cellos::input`.
- The example `examples/counter.rs` runs `counter.vi` (a copy of the Cellos demo's, compiled by `viui-build` in
  `build.rs`) above a Markdown pane.
- Checks:
  - `cargo test`: 7 unit tests plus 1 doc-test. Five are the event table; two are the `copy_rect` conversion and
    clipping, including a rect partly off the left edge.
  - `cargo clippy --all-targets -D warnings`: clean.
  - A1 holds: `cargo check --all-targets` for `x86_64-pc-windows-gnu` and `aarch64-apple-darwin` passes on the
    Linux host. Only the rust-std targets are needed (no SDK, no linker).
  - `cargo deny` (repo `deny.toml`) on the crate's lock file: advisories, bans, licenses and sources all OK.
  - Linux run under Xvfb (X11): the first frame shows `Count: 0`. Two clicks on Increment show `Count: 2` with
    the button focus ring and the Markdown pane rendered. Screenshots:
    `reports/phase04-winit-counter-start.png` and `reports/phase04-winit-counter.png`.
- CI:
  - the host-test job runs `cargo test --locked` for the crate, then `rustup target add` and `cargo check --locked`
    for Windows and macOS;
  - the cargo-deny job also checks the crate's lock file.
- gui README and LICENSE list the crate.

### Deviations
- There is no "example tree renders byte-for-byte like the Cellos path" test. Both paths are the same
  `TargetRenderer` + `BufferTarget` code in `viui`, so such a test would compare the code with itself. The
  adapter-specific pixel step (`copy_rect`) is tested instead.
- `PixelFormat::Xrgb8888` is not added. The conversion pass copies only damaged rows, and it is needed anyway
  because softbuffer requires the top byte to be 0.
- The example stacks the panes vertically. `row![counter, scroll(markdown)]` gave the scroll area zero width,
  and `FlexBox::child` does not take a `Box<dyn ViNode>` (the type a `.vi` component's `into_node` returns). Both
  are core layout/API gaps, recorded for later.

### Review fixes (phase 05 checkpoint review, 2026-12-09)
- `gui/.gitignore` now tracks `libs/viui-winit/Cargo.lock`. CI's `--locked` steps, cargo-deny and the standalone
  seed need it; it had been ignored.
- Core `ViApp::tick_with_dt` no longer adds the `dt` of the tick that delivers a `KeyPress`. Before the fix, a
  press after a ≥500 ms idle wait was repeated in the same tick (test
  `a_press_after_an_idle_wait_is_not_repeated_in_the_same_tick`).
- `present.rs`:
  - only `age() == 1` gets the damage-only copy; ages 0 and 2+ (Wayland double buffering) get the whole frame;
  - `present_all` serves a `RedrawRequested` that the adapter did not ask for, such as an X11 expose.
- `app.rs`:
  - `pre_present_notify` before presenting;
  - while `ViApp::has_timers()` (new: an animation is registered or a toast is counting down), ticks run every
    16 ms through `ControlFlow::WaitUntil`; otherwise the loop uses `Wait`. Measured idle CPU: 0 ticks over 3 s.
  - `CursorLeft` sends a `MouseMove` to (−1, −1), which ends hover.
- New `run_app(title, size, |renderer, scale| ViApp)` and core `ViApp::with_action_queue`. A tree with a `dropdown`
  can now share the app's queue, and an app can add animations or toasts or set its own theme or font.
- Text typed with Ctrl alone is a shortcut. Ctrl+Alt (AltGr) and Alt (macOS Option) still type.
- The example uses `vi_design!` (the same counter markup). `build.rs` and the `viui-build` build-dependency are gone,
  so users no longer build `vi-compiler`.
- Docs: Linux always uses the Light palette (X11 has no theme, and Wayland reports only one the app chose). The font
  size is set from the DPI scale when the window opens; a later scale change keeps it.
