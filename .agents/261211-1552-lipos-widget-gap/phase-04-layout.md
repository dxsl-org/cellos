---
phase: 4
title: "Layout: Grid, Stack, GroupBox, Splitter"
status: completed
priority: P1
effort: "3.5d"
dependencies: []
tier: high
checkpoint: true
---

# Phase 4: Layout

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md)
- `~/lipos/libs/lipos/src/widgets/flex_box.rs`, `flex_layout.rs` (layout contract, `FlexItem`), `layout.rs`
  (Constraints/Length), `docs/slint-to-lipos.md` ("GridLayout: not supported")
- Slint: `GridLayout` (row/col, rowspan/colspan, `Row { }` children), `GroupBox`; iced: `grid`, `stack`,
  `float`, `pin`, `pane_grid`, `responsive`

## Overview
Forms and dashboards need a real grid; overlays like badges need children on top of each other; editors and
file managers need a draggable split. GroupBox is a small convenience for settings pages.

## Key Insights
- Grid sizing is the hard part: columns size to their widest cell, `fill` columns share the rest — same
  vocabulary as `Length` (`fixed`, `fill`, `shrink`). Spans distribute extra size to spanned tracks evenly.
- Stack is cheap and also covers iced `float`/`pin` cases: children laid out in the same rect, each with an
  alignment (9 positions) and optional offset; z-order = child order; hit testing top first.
- Responsive (iced) is covered by `When` + a width signal: add `App`-free `Width` reading instead of a widget —
  deferred (scout report), not built here.
- PaneGrid (iced) is large; a two-pane `Splitter` (nestable) covers the common case.

## Requirements
- `Grid::new()` `.columns([Length; N])`, `.gap(row, col)`, `.cell(row, col, child)`, `.span(rows, cols)`;
  `.lipos` (Slint shape) `Grid { Row { A { } B { colspan: 2; } } Row { … } }` plus `row:`/`col:` on a child.
  Cells align with `align_self`. Virtualisation: none (forms are small); documented.
- `Stack::new()` `.child_at(Align::TopRight, offset, child)`; `.lipos` `Stack { child { align: top_right; } }`.
- `GroupBox::new(title, child)`; `.lipos` `GroupBox { title: ".."; child }` (frame + title on the border line,
  theme tokens).
- `Splitter::horizontal(a, b)` / `vertical`, `.ratio(Signal<f32>)` bound, `.min(a_px, b_px)`; drag handle 6 px with
  resize cursor (phase 1 cursor, if done; otherwise default), keyboard: focus handle, arrows move 8 px.
  `.lipos` `Splitter { ratio @= r; A { } B { } }`.

## Architecture
`widgets/grid/{mod.rs, tracks.rs (pure track sizing), tests.rs}`, `widgets/stack.rs`, `widgets/group_box.rs`,
`widgets/splitter.rs`. Track sizing is a pure function (cells' min/preferred sizes → track sizes) so it is
tested without nodes. Compiler: `lower/grid.rs` for `Row` children and span properties.

## Related Code Files
- Create: files above, fixtures `grid.lipos`, `stack.lipos`, twin `layout2_twin.rs`, example
  `examples/ui/app_form_grid.lipos` + golden
- Modify: `widgets.rs`, `prelude.rs`, `lower/widget_table.rs`, `docs/slint-to-lipos.md` (GridLayout row)

## Implementation Steps
1. Track sizing function + tests.
2. Grid node + `.lipos` lowering (`Row`, `row`/`col`/`rowspan`/`colspan`).
3. Stack.
4. GroupBox.
5. Splitter.
6. Docs, CHANGELOG, example + golden.

## Todo List
- [x] Track sizing
- [x] Grid + lowering
- [x] Stack
- [x] GroupBox
- [x] Splitter
- [x] Docs, example, golden

## Success Criteria
- Track tests: shrink columns take widest cell; fill columns share remaining; a colspan cell wider than its tracks
  grows them evenly; zero-size and over-constrained cases never produce negative sizes.
- Grid widths identical to the hand-built Column/Row version of the same form (frame equality in the twin test).
- Stack hit test: the top child gets the press; an empty area passes through.
- Splitter: drag updates the bound ratio, clamps at the minimums, layout-only on drag (no rebuild).
- Gate + deny green.

## Risk Assessment
- Grid inside ScrollArea with `fill` columns: unbounded width → treat `fill` as `shrink` (as FlexBox does); test.
- Rollback: each widget a commit; Grid lowering separable from the Rust type.

## Security Considerations
None.

## Next Steps
Phase 6 calendar uses Grid; phase 5 TableView may reuse track sizing for columns.

## Deviation Log
- **Decision — column stretch:** one stretching column (`stretch_column`) with a `fill` width instead of
  per-column `Length`s (no list-of-lengths type in `.lipos`); covers label/field forms.
- **Decision — no explicit `row`/`col` placement:** cells take the next free column in their `Row`;
  `colspan`/`rowspan` must be written-out whole numbers (the compiler computes the occupancy).
- **Decision — Stack + Align instead of per-child alignment properties:** `Align` (also useful alone)
  places a child; `Align::measure` reports the child's size so a stack is as big as its content.
- **Deviation — Splitter minimums** exist in Rust (`.minimum(first, second)`) but not in `.lipos`
  (a two-value method; default 40 px each).
- **Spelling:** `GridLayout` now suggests `Grid`.
- Cellos sync deferred to the phase-5 checkpoint (no Cellos app uses these).

## Evidence
- `scripts/check.sh` OK. Unit `grid_tracks` (4), `grid_tests.rs` (5: grid columns/stretch/span, stack
  input order, group box frame, splitter drag/minimums/keys); compiler `layout_tests.rs` (3); twin
  `layout_twin.rs` equal; example `form_grid` frame looked at before recording; behaviour test.
