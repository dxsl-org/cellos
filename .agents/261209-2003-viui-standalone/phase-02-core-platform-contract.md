# Phase 02: Core platform contract

## Context Links
- [plan.md](plan.md) A2 · [scout-report.md](scout-report.md) "pixel target", "protocol types"
- Research §Kiến trúc đích (`PixelTarget`, `Platform`)

## Overview
Give the core its own platform-neutral types and one pixel-target trait, so that drawing code no longer names
`ViSurface`, `wire` or `display_proto`. Behaviour does not change: `ViSurface` keeps working through a temporary
in-crate impl until phase 03 moves it out.

## Key Insights
- Orphan rule: `viui-cellos` cannot `impl viui::PixelTarget for ostd::ViSurface`, because both are foreign to it.
  Phase 03 therefore wraps it in a newtype (`CellosSurface(ViSurface)`, `Deref` to `ViSurface` for
  move/raise/title/icon).
  In this phase a private impl inside `viui` bridges the gap, and phase 03 deletes it.
- Callers draw with `surface::fill_rect(&mut surf, ..)`. Switching the parameter to `&mut dyn PixelTarget` keeps
  call sites unchanged once the newtype derefs.
- `app_runner` only uses `wire::input::KeyState`. The core `Event` already has its own key types, so only the
  press/release state needs a core enum.
- The theme's `display_proto::AppearancePalette` mapping (`theme.rs:646`) belongs to the adapter. The core keeps
  `SystemPalette` plus a setter that the adapter calls (A2).

## Requirements
- `viui::target::PixelTarget`: `pixels_mut`, `stride`, `size`, `format`, `damage(Rect)`.
- `viui::target::PixelFormat`: `Bgra8888` today; add `Xrgb8888` (softbuffer `0RGB u32`) if phase 04's
  measurement shows the conversion pass matters. This phase adds only what Cellos uses.
- These modules take `&mut dyn PixelTarget` instead of `ViSurface`:
  - `renderer.rs` (`ViSurfaceRenderer` → `TargetRenderer<T: PixelTarget>`);
  - `executor.rs`;
  - `surface.rs`, `surface/components.rs`, `surface/icons.rs`.
- `app_runner.rs` uses a core `KeyState`; `theme.rs` drops `AppearancePalette`.
- `theme::system_palette`/`system_serial` are fed by `theme::set_system(palette, serial)`.
- Tests:
  - render through a test `PixelTarget` (a `Vec<u8>` buffer) gives the same bytes as before (existing frame tests);
  - a damage test for the generic renderer.

## Architecture
- `src/target.rs` (trait + format + a `BufferTarget` for tests and headless use).
- The temporary `impl PixelTarget for ViSurface` sits in `src/cellos_bridge.rs` and is deleted in phase 03.

## Related Code Files
- New: `gui/libs/viui/src/{target.rs, cellos_bridge.rs}`
- Edit: `gui/libs/viui/src/{renderer.rs, surface_renderer.rs, executor.rs, surface.rs, surface/components.rs,
  surface/icons.rs, app_runner.rs, theme.rs, theme/system.rs, lib.rs, prelude.rs}`, plus callers that name
  `ViSurfaceRenderer`.

## Implementation Steps
1. Add `target.rs` and the bridge impl; port `renderer.rs`/`executor.rs` to the trait.
2. Port `surface::*` helpers; fix callers (compile errors guide it).
3. Core `KeyState`; palette setter; keep `system_*` reads.
4. Typecheck the gui workspace (rv64 clippy); run viui host tests.

## Todo List
- [ ] `PixelTarget`, `PixelFormat`, `BufferTarget`
- [ ] renderer, executor, surface helpers on the trait
- [ ] core `KeyState`, palette setter
- [ ] tests green

## Success Criteria
- `rg 'ViSurface' gui/libs/viui/src` matches only `cellos_bridge.rs` and the adapter-bound modules (`input_bridge`,
  `managed_surface`, `window_lifecycle`).
- viui host tests pass unchanged; clippy for the gui workspace on rv64 is clean.

## Risk Assessment
- Low-medium. The trait has one implementation; call sites recompile.
- Risk: a dyn call per helper on hot paths. The helpers already go through `Canvas`; measure with the phase 02
  bench of the previous plan (`bench_retained`), with a ±5 % budget.
- Rollback: revert; no behaviour change.

## Security Considerations
- `pixels_mut` length vs `stride × height` must be checked where the canvas is built, as today in
  `FramebufferCanvas`. A target that lies about its size must not cause out-of-bounds writes: the canvas clamps;
  add a test with a short buffer.

## Next Steps
Phase 03 moves the Cellos parts out and removes `ostd`/`wire`/`display-proto` from `viui`.
