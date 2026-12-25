# Spec delta 04: Canvas v2, bitmaps, text runs, common visual properties

Status: **implemented with the recommended options; owner review at the pre-release review** (owner
instruction 2026-12-11: "proceed", deltas reviewed together before release). Target: `lipos` public API,
`docs/lps-language.md`, `docs/canvas-gpu-mapping.md` in dxsl-org/lipos.

## 1. Rust API

### 1.1 `Canvas` v2 (`lipos::canvas`)
```rust
pub trait Canvas {
    fn width(&self) -> u32;
    fn height(&self) -> u32;
    fn fill_rect(&mut self, rect: Rect, color: Color);
    fn fill_round_rect(&mut self, rect: Rect, radii: Radii, paint: &Paint);
    fn stroke_round_rect(&mut self, rect: Rect, radii: Radii, width: f32, paint: &Paint);
    fn draw_line(&mut self, a: Point, b: Point, color: Color);
    fn draw_text_run(&mut self, origin: Point, run: &TextRun, color: Color, fonts: &Fonts);
    fn draw_bitmap(&mut self, dest: Rect, bitmap: &Bitmap);
    fn push_clip(&mut self, rect: Rect, radii: Radii);
    fn pop_clip(&mut self);
    fn clip_rect(&self) -> Option<Rect>;
    fn push_opacity(&mut self, alpha: f32);
    fn pop_opacity(&mut self);
}
```
- Removed: `draw_text(pos, text, px, color, &mut Font)`, `draw_image(dest, pixels, stride)`,
  `clip_push/clip_pop`, `draw_rect_border`, the `u32`-radius round rect methods (unpublished).
- `Radii` (f32 per corner, `Radii::all(r)`, `Radii::ZERO`); `Paint::Solid(Color)` /
  `Paint::Linear(LinearGradient { angle, stops })`; `GradientStop { offset, color }`. Angle in degrees, CSS
  convention (0 = towards the top, 90 = towards the right). `From<Color> for Paint`.
- CPU contract unchanged: pixel-grid edges, no anti-aliasing of shapes (glyphs keep coverage AA).
  Opacity and rounded clips are exact for src-over painting: the CPU canvas snapshots the affected pixels
  (clip-sized, bounded by the target) and blends or restores them on pop.

### 1.2 `Bitmap` (`lipos::canvas::Bitmap`)
- `Bitmap::from_bgra(width, height, bytes: Vec<u8>) -> Option<Bitmap>` (checks the size),
  `width()`, `height()`, `id() -> u64` (unique per bitmap, stable for its life; backends key uploads by it),
  `pixels() -> &[u8]`. `Clone` shares the data (`Arc`); `Send + Sync`: built on any thread.
- The `Image` widget shows a `Signal<Option<Bitmap>>` (`Image::new(bitmap)`), sized by the bitmap unless
  `width`/`height` are set; a different size scales nearest-neighbour.

### 1.3 Text runs and fonts (`lipos-text`, re-exported as `lipos::text`)
- `Fonts`: the font registry shared by layout and paint. Bundled faces have fixed ids (`FontId::UI`,
  `UI_SEMIBOLD`, `UI_ITALIC`, `UI_SEMIBOLD_ITALIC`, `MONO`, `MONO_BOLD`); `register(name, bytes) ->
  Option<FontId>`; `by_name(name)`; an ordered fallback list (`add_fallback(id)`). Glyph bitmaps are cached
  inside (bounded, as today).
- `Fonts::shape(text, font, px) -> TextRun`. `TextRun { glyphs: Vec<ShapedGlyph>, px, width, ascent,
  line_height, level }`; `ShapedGlyph { glyph: u16, font: FontId, x, y, cluster }` (cluster = byte offset of
  the source text; combining marks share their base's cluster). The shaper maps characters one to one after
  NFC, applies kerning and takes a missing character from the first fallback font that has it.
- `FontContext` keeps the default face and size and owns `Fonts`; `RenderCtx::draw_text` shapes and draws a
  run, so widgets keep their one-line call.

### 1.4 `Decoration` (`lipos::widgets::Decoration`)
- `Decoration::new(child)` with `.background(impl Into<Paint>)`, `.border_radius(f32)`,
  `.border_width(f32)`, `.border_color(Color)`, `.opacity(f32)`, `.clip(bool)` — each also takes a
  `Signal`. Layout is the child's; paint order: background, child (clipped to the rounded rect when `clip`),
  border; all of it inside one opacity group.
- `Card` = padding + `Decoration` with the theme's surface, border and the panel radius.

## 2. Language
- Common properties on every element: `background: brush`, `border_radius: length`, `border_width: length`,
  `border_color: color`, `opacity: float`, `clip: bool`. A widget's own property of the same name wins
  (`Card.background`). An element using any of them lowers to `ui::Decoration::new(element)…`.
- New type `brush`: a color, or `linear_gradient(angle, c1, c2, …)` (stops evenly spaced). A color is
  accepted wherever a brush is expected. Property declarations may use `<brush>`.
- `Image { source: bitmap_fn(); }` where the Rust function returns `Signal<Option<Bitmap>>`;
  `width`/`height` optional.

## 3. Lowering (rule R2)
| `.lps` | Rust |
|---|---|
| `Text { text: "a"; background: #fff; border_radius: 4px; }` | `ui::Decoration::new(ui::Text::new("a")).background(Color::…).border_radius(4.0)` |
| `opacity: level` | `.opacity(&level)` (follows the property) |
| `linear_gradient(90, #f00, #00f)` | `Paint::linear(90.0, [Color::…, Color::…])` |

## 4. Tests (rule R3)
- Raster: rounded fill/stroke with per-corner radii, widths 1–4, gradient stops, nested rounded clips,
  opacity groups (exactness against a layer reference), clip stack overflow.
- Frame tests: radius + border + opacity + nested clip; every existing widget frame test passes or its
  change is reviewed.
- Fixture `visuals.lps` with a hand-written twin.

## Options chosen (owner to confirm at review)
1. Radii as `f32` in the public trait (GPU-native); the CPU canvas rounds to whole pixels.
2. Opacity/rounded clip on the CPU by snapshot-and-blend, not an offscreen layer (same result for src-over,
   less memory: only the clip region, or only the corner boxes for rounded clips).
3. `draw_text_run` takes `&Fonts` (font data registry, glyph cache inside) — a GPU backend reads outlines
   from it and keeps its own atlas keyed by `(FontId, glyph, px)`.
4. Gradient syntax `linear_gradient(angle, colors…)` with even stops; explicit stop offsets later.
5. Snake-case common property names, as every other `.lps` property.
