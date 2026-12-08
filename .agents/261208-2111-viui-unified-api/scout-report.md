# Scout report: viUI unified API

Evidence from code reading on 2026-12-08 (HEAD `f0aaa2eb64`, gui submodule `dd8417c`).

## Crates
- `gui/libs/viui`: MIT, `no_std` + alloc, `forbid(unsafe_code)`, about 17K LOC, 85 `#[test]`. Host-tested in CI by
  `cargo test --manifest-path gui/Cargo.toml -p viui --target x86_64-unknown-linux-gnu` (`.github/workflows/ci.yml:2413`).
- `gui/libs/viui-macros`: `vi_design!` proc macro over `vi-compiler`.
- `gui/tools/vi-compiler`: standalone workspace, host std; lexer, parser, eval and codegen (`codegen.rs`, 36 fns).
  **Its tests are not run in CI** (no `vi-compiler` in `ci.yml`).
- `gui/tools/viui-build` and `gui/tools/vi-build`: duplicate build helpers with the same file list. `viui-demo` uses
  `viui-build`; `vi-build-test` uses `vi-build`.

## Three app models today
| Model | Core types | Users |
|---|---|---|
| Elm (v1) | `elm::{ViApp, Element}`, `run_app -> !` (`elm.rs:435`, `sys_recv` loop) over v1 `widget::ViWidget`, `widgets/*` (11 widgets), `state_store`, `window::WindowManager`, `event::{EventCx, EventStatus}`, `response::Response`, `layout::LayoutNode` | none in `gui/cells`; only `prelude.rs` re-exports |
| Retained (v2) | `node::ViNode`, `node_widgets/*` (23), `signal::{Signal, Computed}`, `app_runner::ViApp::tick`, `managed_surface::ManagedSurfaceApp`, `dirty::DirtyRect` | `robot-dashboard` (hand-written Rust), `viui-demo` (`counter.vi` via `viui-build`) |
| Direct | `surface::*` (`fill_rect`, `draw_label`, ... on `&mut ViSurface`), `surface::components` | desktop, files, ocel, terminal, chrome |

v1 is about 3,600 LOC. 9 of its 11 widgets have v2 twins. Only `markdown` (638 LOC) and `rich_text` (372 LOC) are
v1-only, and nothing uses them. A v1 reference outside v1 files: the `font_context.rs` test
`custom_size_and_v1_layout_share_font_metrics`.

## Retained hot paths (`app_runner.rs`)
- `tick_with_dt`, path A (`layout_dirty`, around `app_runner.rs:533`) does three things:
  - full `root.layout`;
  - rebuilds **every** signal subscription (`collect_dirty_handles`);
  - `mark_all` (full repaint).
- Triggers of path A:
  - any `Label` text change (`node_widgets/label.rs:73` uses `mark_layout`);
  - any `TextEdit` change (`text_edit.rs:282`);
  - Tab;
  - a click that moves focus (`focus_at`);
  - Enter activation;
  - a theme serial change.
- Path B paints `root.paint` over the whole tree, clipped to the damage rect (`clip_push`, `app_runner.rs:606`).
  Containers do not cull children by bounds (`column.rs:91`).
- Event dispatch walks every child in reverse without a bounds check (`column.rs` `event`).
- A test renderer exists: `CapturedRenderer` (`app_runner.rs:853`).

## Builder surface today (inconsistent)
- `Label::new(Signal<String>)`: a static label still needs a `Signal`.
- `Button::new(label, on_click)`, while `Slider::new(v).on_change(f)` takes its callback as a method.
- `Column::new(Vec<Box<dyn ViNode>>).with_padding(f32).with_spacing(f32)`.
- `with_*` setters are mixed with `on_*` callbacks.

## Codegen output today (`counter.vi`)
- It emits a module that imports all 20 widgets, uses `w_column_2`-style names and `Box<dyn ViNode>` casts, and
  `Counter::build() -> (Self, Column)`.
- It uses only `viui::{signal, node, node_widgets, canvas}` paths (`codegen.rs:146-242`).

## External precedent
- iced: Elm, a widget fast path for hover and scroll; message cost is linear in the view size.
  Source: [gui-bench 2026-12-01](https://blog.zortax.de/posts/benchmarking-gui-frameworks).
- The same benchmark shows that retained signal frameworks pay a mount and teardown cost on structural changes.
- Slint: `.slint` compiled by `slint-build`; no arbitrary Rust widget inside `.slint`.
