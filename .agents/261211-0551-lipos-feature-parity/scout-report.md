# Scout report — Lipos at the split (2026-12-11)

## Repository
- `dxsl-org/lipos` `main` at `651ea7e`: `libs/{lipos,lipos-raster,lipos-text,lipos-fonts,lipos-macros,lipos-winit}`,
  `tools/{lipos-compiler,lipos-build,lipos-eject-tests}`, `docs/lps-language.md` (Spec 29), `scripts/check.sh`.
- Cellos builds its own copies under `gui/` until it switches to crates.io.

## Compiler (`tools/lipos-compiler/src`, ~3.3k lines)
- `syntax/`: lexer (byte spans), parser, `ast.rs` (`File`, `Component`, `Property`, `Node` = element/if/for,
  `Element`, `Binding`, `Handler`, `Stmt`, `Expr`). Closed expression grammar; `rust { }` escape (D4 of 261210).
- `lower/`: one pass that checks and emits. `widget_table.rs` declares every widget (builder, properties by kind,
  handlers with parameter types); a unit test checks `tests/fixtures/widgets.lps` uses every entry.
- Output names only `::lipos::__lps::*` and asserts `ABI_V1`. Diagnostics carry file, span, line, column.
- "Did you mean" exists for widget names (`VBox` → `Column`).

## Runtime (`libs/lipos/src`)
- `Signal<T>` (`get`, `set`, `update`, `subscribe`, `map`, `zip`), `Computed<T>`; partial repaint by subscription.
- `Node` trait: `layout`, `measure`, `bounds`, `paint`, `event`, `child_count`/children, `is_collapsed`,
  `collect_dirty_handles`, `layout_in_place`.
- `Canvas` trait (public): `fill_rect`, `draw_line`, `draw_text(pos, text, px, color, &mut Font)`,
  `draw_image(dest, pixels, stride)` (raw BGRA each call), `clip_push/pop`, `clip_rect`, `width/height`,
  `draw_rect_border`. No rounded rect, opacity, gradient, transform or image handle.
- `Renderer` trait: `render(damage, draw)`, `size()`; `TargetRenderer<T: PixelTarget>` is the CPU renderer.
- Events: mouse, scroll, touch, `KeyPress`/`KeyRelease`/`Char`, `Focus`/`Blur`; one focus owner in `App`.
- Animation: `Tween`, `AnimatedSignal`, `App::add_animation`, `tick_with_dt` (Rust only).
- Widgets: Label (`color` only), Button (text), Checkbox, Slider, ProgressBar, TextEdit (`placeholder`,
  `width`, `on_submit`), ListView (strings), Dropdown, Image (`static_bgra`), Space, Card (`bg`, `border`,
  `padding`), ScrollArea, TouchArea, Divider, Drawing, RichText, Markdown, When, FlexBox; Rust-only Dialog,
  Toast, LineChart, BarChart; hidden `navigation` (Router, StackNavigator, TabNavigator).

## Gaps against the Slint feature set (groups 1–3)
1. Language: element ids / `root`, callbacks with arguments and return values, functions, struct/enum,
   multi-file import, child slots, `for` over dynamic models.
2. Visual: background/radius/border/opacity/clip on every element; Text font size/weight/alignment/wrap/elide.
3. Interaction: text selection, clipboard, multiline, password; key handlers; `Timer`; `animate`/`states`.

## Contracts that change
- `.lps` grammar and Spec 29; ABI of generated code (`__lps` facade) — unpublished, may change freely until 0.3.0.
- `Canvas` trait (public; implemented by renderers and called by widget authors).
- `Node` trait (public; implemented by widget authors).
- `widget_table.rs` entries and `tests/fixtures/widgets.lps`.
