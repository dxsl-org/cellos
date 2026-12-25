# Scout report: Lipos desktop readiness

Evidence from the buttre trial port (2026-12-11) and reads of `~/lipos` at commit after CI 48708208287.

## Trial port result (buttre `crates/buttre-config`)
- `ui/config.slint` (355 lines) → `.lps` (~170 lines), compiled; kept outside both repos (`/tmp/buttre-port/`)
  because buttre is GPL-3.0.
- Headless behaviour (Harness, 600×420) matched the Slint contract: a user toggle calls `save_settings` once, a
  programmatic set (the 1 s poll) does not; macro edit with Vietnamese typing returns
  `"hn|hn|Hà Nội, Việt Nam|false"` to `save_macro -> bool`; delete; tab switching via `if` + buttons; `Timer` poll.
- Three Lipos bugs found and fixed (commit with CI 48708208287): `xs.length` dropped its source; Checkbox filled
  its row; flex properties under `if` branches.

## Rendering pipeline (where a scale factor goes)
- `Canvas` trait: `libs/lipos/src/canvas.rs:133-178` — geometry in surface pixels: `fill_rect`,
  `fill_round_rect`, `stroke_round_rect`, `draw_line`, `draw_text_run`, `draw_bitmap`, `push/pop_clip`,
  `clip_rect`, `push/pop_opacity`, `width/height`.
- Implementors: `canvas/framebuffer.rs:108` (`FramebufferCanvas`), `widgets/style_test_support.rs:41`
  (`Recorder`, tests).
- `Renderer::render(damage, draw: &mut dyn FnMut(&mut dyn Canvas))`: `renderer.rs:40`; damage rounding
  `clipped_damage` `renderer.rs:118`.
- App: screen constraints from `renderer.size()` `app_runner.rs:451-452`; `mark_all(w, h)` `:475`;
  paint `renderer.render(damage, ..)` `:518`; canvas size reads `:520`, `:535`; pointer positions enter
  through `Event::{MouseMove,MousePress,..}.pos` (`:373-390`).
- Text: `TextRun { glyphs: Vec<ShapedGlyph { glyph, font, x, y, .. }>, px, width, ascent, line_height }`
  (`lipos-text/src/run.rs:19-49`): positions and size scale linearly (no hinting in ab_glyph).
- 11 files in `libs/lipos/src` call `draw_text_run`/`draw_run`; all go through `cx.canvas`.

## Desktop adapter (`libs/lipos-winit`)
- `run(title, size, root)` / `run_app(title, size, make: FnOnce(Box<dyn Renderer>, f32) -> App)`:
  `src/lib.rs:41-64`; window attributes only title + logical inner size (`:70-72`).
- `ScaleFactorChanged` → `rescale(app, old, new)` multiplies the default text size: `src/app.rs:37-43,188-193`.
- No way for UI code to end the loop; `event_loop.exit()` only on CloseRequested/errors (`src/app.rs:128,175`).
- CI type-checks `x86_64-pc-windows-gnu` and `aarch64-apple-darwin` only (`.github/workflows/ci.yml:29,39`).

## Tabs
- `TabNavigator` (`libs/lipos/src/navigation/tab_nav.rs`): bottom tab bar, lazy pages, no `.lps` entry, no users
  in Lipos or Cellos (`rg TabNavigator`).
- Compiler child kinds: `Children::{None, One, Stack, Flex}` (`tools/lipos-compiler/src/lower/widgets.rs:97-105`);
  Slint-spelling table lists `TabWidget` as missing (`missing_hint`).

## buttre settings needs (from `config.slint` + `src/lib.rs`)
Window: title, preferred 600×420, min 460×360, centred after first frame; "Đóng" quits the loop; 1 s poll timer;
four tabs; checkboxes with long Vietnamese labels; list rows with buttons; form with two LineEdits; link texts.
