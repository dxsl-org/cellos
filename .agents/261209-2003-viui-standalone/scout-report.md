# Scout report: viUI's coupling to Cellos (2026-12-09, gui `48ad507`, cellos `c83dc62e7d`)

Research input: `.agents/reports/research-261208-1738-viui-standalone-cross-platform.md`. The unified-API plan
(`.agents/261208-2111-viui-unified-api/`) is done: Elm and v1 are gone. The public API is now retained
`ViApp`/`ViNode`, the builder, `.vi`, `canvas()` and direct drawing (`surface::*`).

## `gui/libs/viui/Cargo.toml` today
- `ostd` (features `display`, `fonts`), `wire`, `display-proto`: all are path dependencies into `../../../libs`.
- License MIT. `viui-macros` MIT. `vi-compiler` and `viui-build` Apache-2.0 OR MIT (std host tools, already
  standalone).

## Files in `viui/src` that touch Cellos crates

| Kind | Files | Symbols |
|---|---|---|
| raster (pure) | `canvas.rs`, `executor.rs`, `surface.rs`, `surface/icons.rs`, `node_widgets/{button,card,checkbox,dialog,dropdown,toast,text_edit}.rs`, `node_widgets/markdown/paint.rs` | `ostd::display::linear::{Canvas, Bgra, RoundRect, PANEL_RADIUS, CONTROL_RADIUS, icons}`, `ostd::font::{FONT8X8, draw_text}` |
| text (pure) | `font_context.rs`, `gpu_canvas.rs`, `gles2_canvas.rs`, `surface.rs`, `surface/components.rs`, `node_widgets/text_edit.rs`, `node_widgets/text/wrap.rs` | `ostd::font_atlas::{GlyphAtlas, supported_size, MAX_FONT_PX}`, `ostd::typography::{TextFonts, FontFace, INTER_*, normalized_chars, is_combining_mark}` |
| pixel target | `renderer.rs`, `executor.rs`, `surface.rs`, `surface/components.rs`, `surface/icons.rs` | `ostd::display::ViSurface` (`pixels_mut`, `stride`, `width`, `height`, `damage`) |
| OS / IPC | `input_bridge.rs`, `managed_surface.rs`, `window_lifecycle.rs`(+tests), `theme/system.rs` | `ostd::input::{poll_events, request_focus}`, `ostd::display::{SurfaceEvent, appearance, …}` |
| protocol types | `app_runner.rs` (`wire::input::KeyState`), `input_bridge.rs` (`wire::input::*`), `renderer.rs`, `theme.rs` (`display_proto::AppearancePalette`), `managed_surface.rs`, `window_lifecycle.rs` | `wire`, `display_proto` |

## Who else uses the raster/text code in `ostd`
- **gui:** compositor (11 files `linear`, `font_atlas`, `typography`), desktop, files, ocel, terminal, fb-console,
  chrome, tetris, tetris-c, tetris-lua (`ostd::font`), `scripts/phase04-gui-glyphs` (host helper, template
  `Cargo.toml.in` with `@ROOT@` paths).
- **core:** `libs/ostd/src/display/lifecycle.rs:41` only: `ViSurface::set_icon(LineIcon)`.
  `libs/display-proto/src/icon.rs` names `LineIcon` in a doc comment only.
  - `cells/services/hypervisor` and `libs/port-platform` use the `display` feature (ViSurface IPC), not raster/text.
  - So raster/text can leave `ostd` for good once `LineIcon`'s wire id moves to `display-proto`.
- **Fonts:** `libs/ostd/assets/fonts/{inter,jetbrains-mono}` (OFL), pulled in by `typography.rs`.
- **Size:** about 1 600 lines across `linear.rs`, `linear/*`, `font_atlas.rs`, `typography.rs`, `font.rs`.
- **License:** all of it is MPL-2.0 (`ostd`). Owner decision (2026-12-09): it stays MPL-2.0 in its new crates;
  `viui` stays MIT.

## Consumers of viUI's OS parts (to move to `viui-cellos`)
- `viui::window_lifecycle::*`: chrome, files, ocel, robot-dashboard (+ desktop?).
- `viui::input_bridge::{collect_input_events, request_input_focus}`: viui-demo, and others through
  `managed_surface`.
- `viui::theme::{system_serial, system_palette}`: four uses of `system_serial` and one of `system_palette`; the
  adapter sets them from `appearance`.
- `viui::surface::*` and `components::*` drawing on `ViSurface`: chrome, desktop, files, ocel, terminal,
  robot-dashboard and others. These stay in core and draw on any pixel target.
- `ViSurface` itself is used directly by 13 cells (create, move, raise, set_title, set_icon). That stays `ostd`.

## Contracts already in place
- `renderer::ViRenderer { render(damage, draw), size() }`, `canvas::ViCanvas`, `FramebufferCanvas`.
- `ViApp::tick(&[Event]) -> bool` / `tick_with_dt`: the event loop lives outside the core.
- `vi-compiler` codegen emits `viui::…` paths (`viui::build`, `viui::prelude`, `viui::node_widgets::…`,
  `viui::overlay`), so the core crate must keep the name `viui`.

## Gates
- **Host tests:** `cargo test --manifest-path gui/Cargo.toml -p viui -p service-compositor -p service-activator
  --target x86_64-unknown-linux-gnu`, plus vi-compiler tests (CI host step).
- **Clippy:** gui workspace on rv64; `scripts/check-gui-boundary.py` (core never depends on gui).
- **Lanes:**
  - `viui-managed-surface` (rv64);
  - Tier 3 Chrome x86 (`scripts/qemu-tier3-chrome-x86.sh`; flaky);
  - phase04 GUI glyph test (`scripts/qemu-phase04-gui-test.sh`);
  - `tier1-closure` / `cellos-sign --check --strict` (crate set changes).
