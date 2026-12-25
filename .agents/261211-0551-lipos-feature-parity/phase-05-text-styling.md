# Phase 05: Text styling (checkpoint)

## Context Links
- [plan.md](plan.md) · [phase-04](phase-04-canvas-v2-visual-properties.md) · `libs/lipos/src/widgets/label.rs`,
  `widgets/text/*`, `libs/lipos-text`

## Overview
`Text` gets the properties every UI needs: size, weight, style, alignment, wrapping and elision.

## Key Insights
- `Label` exposes only `color`; size comes from the theme; bold/italic exist only in `RichText` spans.
- Bundled faces: Inter Regular/SemiBold/Italic/SemiBoldItalic, JetBrains Mono Regular/Bold. Weight maps to the
  nearest bundled face; arbitrary families need app-registered fonts.

## Requirements
- `Text`: `font-size`, `font-weight` (normal/semibold/bold → nearest face), `font-italic`, `font-family`
  (`ui`/`mono` or an app-registered name), `horizontal-alignment`, `vertical-alignment`, `wrap` (none/word),
  `overflow` (clip/elide), `letter-spacing` (optional, if cheap in the shaper).
- App font registration: `FontContext::register(name, bytes)`.
- Font fallback: `FontContext` holds an ordered fallback list; a character missing from the requested face is
  drawn from the first font that has it (via `TextRun` font ids). Apps register e.g. a CJK font; Lipos bundles
  no CJK font (size), and the docs say so.
- The same properties on `Button` text and `TextEdit` where they apply.

## Architecture
- Styling becomes a `TextStyle` value shared by `Label`, `RichText` spans and `Button`.
- Wrapping/elision done by the shaper (`lipos-text`) on `TextRun`s; measure and paint use the same runs.

## Related Code Files
- `libs/lipos/src/widgets/{label.rs,button.rs,text.rs,text/*}`, `font_context.rs`
- `libs/lipos-text/src/{typography.rs,font_atlas.rs}`
- compiler `widget_table.rs`

## Implementation Steps
1. `TextStyle`, registration API.
2. Shaper: wrap and elide; tests on measure == paint width.
3. Widgets and `.lps` properties.
4. Docs, AI kit entries.

## Todo List
- [x] TextStyle + registration (`lipos::text::TextStyle`, `App::register_font`, `App::add_fallback_font`)
- [x] wrap/elide in shaper (`lipos_text::layout`, letter spacing in shaping)
- [x] widget + DSL properties (`Text`, `Button`; RichText spans use the bundled faces)
- [x] tests + docs (`typography.lps` + twin, style tests, layout tests, spec merged)

Notes (2026-12-11): `TextEdit` font properties move to phase 06, which rebuilds `TextEdit` on a
`TextBuffer`.


## Success Criteria
- Frame tests for each alignment, wrap and elide case; Vietnamese decomposed/composed text still renders
  identically (existing test).
- Checkpoint (group 2 done): `scripts/check.sh` green; example app shows styled text.

## Risk Assessment
- Medium: layout of every text widget changes when wrapping enters measure. Existing layout tests guard it.
- Rollback: revert (unpublished).

## Security Considerations
Registered font bytes are parsed by `ab_glyph`; a bad font returns an error, never a panic.

## Next Steps
Phase 06 (text input) uses `TextStyle` and the shaper's caret positions.
