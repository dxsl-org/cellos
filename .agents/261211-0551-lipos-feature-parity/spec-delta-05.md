# Spec delta 05: text styling

Status: **implemented with the recommended options; owner review at the pre-release review** (owner
instruction 2026-12-11). Target: `lipos`, `lipos-text`, `docs/lps-language.md`.

## 1. Rust API
- `lipos::text::TextStyle { size: Option<f32>, weight: FontWeight, italic: bool, family: FontFamily,
  letter_spacing: f32 }` (`Default`: theme size, normal, upright, `ui`, 0). `FontWeight::{Normal, SemiBold,
  Bold}`; `FontFamily::{Ui, Mono, Named(String)}`.
- Face choice: `Ui` → Inter Regular / SemiBold / Italic / SemiBold Italic (`Bold` draws SemiBold, the nearest
  bundled face); `Mono` → JetBrains Mono Regular / Bold (no italic: upright). `Named(n)` → the font registered
  as `n-bold-italic`, `n-bold`, `n-italic` or `n` (first that exists for the requested weight and slant), else
  the UI face.
- App fonts: `App::register_font(name, bytes) -> Option<FontId>`, `App::add_fallback_font(id)`;
  `FontContext::fonts_mut()` for the same before the app runs. Lipos bundles no CJK font; registering one
  and adding it as a fallback is how CJK text renders.
- `lipos_text::layout::TextLayout`: `Fonts::layout(text, &LayoutOptions { font, px, letter_spacing,
  max_width, wrap, elide })` → lines (`TextRun`s with their byte ranges), width and height. `\n` always
  starts a line; `wrap` breaks at spaces (a word wider than the line breaks between characters); `elide`
  cuts a line that does not fit and ends it with `…`. Measure and paint use the same layout.
- `Fonts::shape_spaced(text, font, px, letter_spacing)`: spacing is added after every glyph.
- `Text` builder: `.font_size(f32)`, `.font_weight(FontWeight)`, `.font_italic(bool)`,
  `.font_family(impl Into<FontFamily>)`, `.letter_spacing(f32)`, `.horizontal_alignment(HorizontalAlignment)`,
  `.vertical_alignment(VerticalAlignment)`, `.wrap(TextWrap)`, `.overflow(TextOverflow)`, and `.style(TextStyle)`.
  `HorizontalAlignment::{Left, Center, Right}`, `VerticalAlignment::{Top, Center, Bottom}`,
  `TextWrap::{NoWrap, WordWrap}`, `TextOverflow::{Clip, Elide}`.
- `Button`: `.font_size`, `.font_weight`; `TextEdit`: `.font_size`, `.font_family`.
- `RichText`: `TextSpan::bold` draws Inter SemiBold, `italic` Inter Italic, `code` JetBrains Mono (the bundled
  faces), no longer all regular.

## 2. Language
| Property | Elements | Value |
|---|---|---|
| `font_size` | Text, Button, TextEdit | fixed length |
| `font_weight` | Text, Button | `normal`, `semibold`, `bold` |
| `font_italic` | Text | fixed bool |
| `font_family` | Text, TextEdit | fixed string: `"ui"`, `"mono"` or a registered name |
| `letter_spacing` | Text | fixed length |
| `horizontal_alignment` | Text | `left`, `center`, `right` |
| `vertical_alignment` | Text | `top`, `center`, `bottom` |
| `wrap` | Text | `no_wrap`, `word_wrap` |
| `overflow` | Text | `clip`, `elide` |

Alignment applies inside the element's box, which is the text's own size unless the parent stretches it
or `width`/`height` are set (a `Text` gets `width`/`height` length properties).

## 3. Tests
- Measure == paint width for every style; wrap/elide frame tests; each alignment; Vietnamese decomposed and
  composed still identical; a CJK fallback test with a registered font (bundled Mono as the stand-in for a
  font that has the glyph).
- Fixture `typography.lps` with a hand-written twin.

## Options chosen (owner to confirm)
1. `Bold` maps to SemiBold for Inter (no Inter Bold bundled; adding it costs ~300 KB).
2. Fixed (not reactive) style properties: a style that changes at run time is rare; reactive text and
   color stay reactive.
3. `Text` wraps only when `wrap: word_wrap`; `\n` always breaks.
