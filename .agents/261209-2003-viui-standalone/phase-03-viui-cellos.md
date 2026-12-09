# Phase 03: `viui-cellos` adapter (checkpoint: slice B)

## Context Links
- [plan.md](plan.md) · [phase-02](phase-02-core-platform-contract.md) · [scout-report.md](scout-report.md)
  "Consumers of viUI's OS parts"
- Research step 4

## Overview
Create `gui/libs/viui-cellos` and move everything that talks to the Cellos OS into it, so that `viui` builds with
no Cellos crate at all:
- the surface newtype;
- the window lifecycle;
- the managed-surface runner;
- input bridging from `wire`;
- the appearance hookup.

Every app is migrated in the same pass.

## Key Insights
- Newtype `viui_cellos::Surface(ViSurface)`: it implements `viui::target::PixelTarget` and derefs to `ViSurface`,
  so apps keep calling `move_to`, `raise`, `set_title` and `set_icon`.
- The appearance hookup (`ostd::display::appearance` → `viui::theme::set_system`) runs where events are received:
  in `managed_surface` / `window_lifecycle` and in `collect_input_events`.
- `window_lifecycle_tests.rs` moves with its module; the compositor/activator tests do not depend on viui's OS
  parts.
- `vi-compiler` output only names core paths (`viui::build`, `viui::prelude`, `viui::node_widgets`,
  `viui::overlay`). The `viui-demo` cell uses `viui-cellos` for its runner, not in generated code.

## Requirements
- `gui/libs/viui-cellos` (MIT like `viui`, `no_std`):
  - `Surface`;
  - `ManagedSurfaceApp` (from `managed_surface.rs`);
  - `window_lifecycle`;
  - `input` (from `input_bridge.rs`: `collect_input_events`, `request_input_focus`, and `wire` → `viui::event`
    translation);
  - `appearance` sync.
- Delete these from `viui`: `cellos_bridge.rs`, `input_bridge.rs`, `managed_surface.rs`, `window_lifecycle.rs` (and
  tests). Remove `ostd`, `wire` and `display-proto` from `viui/Cargo.toml`.
- Migrate the 13 GUI cells and the test probe:
  - `viui::window_lifecycle` → `viui_cellos::window_lifecycle`;
  - `viui::input_bridge` → `viui_cellos::input`;
  - `ViSurface` passed to viui helpers → `viui_cellos::Surface`.
- A CI step asserts independence: `cargo tree --manifest-path gui/Cargo.toml -p viui -e normal` contains none of
  `ostd`, `wire`, `display-proto`, `abi`.

## Architecture
```mermaid
flowchart LR
  cell["GUI cell"] --> vc["viui-cellos: Surface, ManagedSurfaceApp, window_lifecycle, input, appearance"]
  vc --> viui
  vc --> ostd
  cell --> viui
```

## Related Code Files
- New: `gui/libs/viui-cellos/{Cargo.toml, src/*.rs}`
- Delete/move: `gui/libs/viui/src/{input_bridge.rs, managed_surface.rs, window_lifecycle.rs,
  window_lifecycle_tests.rs, cellos_bridge.rs}`
- Edit: `gui/libs/viui/{Cargo.toml, src/lib.rs, src/prelude.rs, src/theme/system.rs}`, `gui/Cargo.toml`
  (member), every `gui/cells/**/Cargo.toml` and `src` that uses the moved items, `gui/tests` if any,
  `.github/workflows/ci.yml` (independence step), `docs/guides/viui-guide.md`, `docs/specs/28-viui.md`

## Implementation Steps
1. Create the crate with the newtype and the moved modules (move, then fix paths).
2. Remove the Cellos dependencies from `viui`; fix the core until it builds for host and rv64 on its own.
3. Migrate cells (compile errors list the call sites); run `cargo fmt`.
4. Add the CI independence step; update docs.
5. Checkpoint.

## Todo List
- [ ] `viui-cellos` crate
- [ ] `viui` without `ostd`/`wire`/`display-proto`
- [ ] cells migrated
- [ ] CI independence step, docs
- [ ] checkpoint

## Success Criteria
- `cargo tree -p viui` shows only `viui-raster`, `viui-text`, `viui-fonts`, `viui-macros` and their third-party
  dependencies.
- **Checkpoint:**
  - host tests (viui, compositor, activator, vi-compiler, `viui-cellos` lifecycle tests);
  - clippy gui rv64 and gles2;
  - `check-gui-boundary.py`;
  - `cellos-sign --check --strict`;
  - lanes `viui-managed-surface`, Tier 3 Chrome x86 (desktop + Chrome + Ocel paths);
  - independent review.

## Risk Assessment
- Medium: every GUI app changes imports, and the appearance sync moves.
  - Risk: theme changes stop reaching apps. Mitigation: the existing appearance test in `window_lifecycle_tests`
    moves with the module, plus Chrome-lane screenshots of the light theme.
  - Risk: double event translation. Mitigation: one place owns `wire` → `Event`.
- Rollback: revert the gui + cellos pointer commits together.

## Security Considerations
- Input translation is the trust boundary for keyboard/mouse frames from the input service. Keep the existing
  focus/trust checks (`request_focus`) unchanged and in one place.

## Next Steps
Phase 04 adds the second adapter on the same contract (desktop).
