# Phase 03: Dynamic models — `for` and `ListView` delegates (checkpoint)

## Context Links
- [plan.md](plan.md) · [phase-02](phase-02-types-imports-slots.md) · [spec-delta-03](spec-delta-03.md) (proposed 2026-12-11) · `libs/lipos/src/widgets/list_view.rs`

## Overview
Lists that change at runtime: rows added, removed and edited without rebuilding the component, with rows built
from a component (delegate), not only strings.

## Key Insights
- `for` builds its body once at construction; `ListView` takes `Vec<String>`. Every list-of-records UI (inbox,
  file list, settings) needs both fixed.
- Partial repaint must survive: an edited row repaints only that row.

## Requirements
- `Model<T>` in lipos: `row_count`, `row_data`, change notifications (inserted, removed, changed, reset);
  `VecModel<T>` with `push`, `insert`, `remove`, `set`, `clear`.
- `for item[index] in model { … }` over a model property: rows created, removed and updated incrementally.
- `ListView` with a delegate component, virtualised (builds only visible rows), keeping fixed and variable heights.
- Model-typed properties (`[Row]`) and the generated struct accessors.

## Architecture
- `Model` is a trait object behind `Rc<dyn Model<Data = T>>`; a subscription delivers `ModelEvent`s.
- A `Repeater` node owns one child per row and maps `ModelEvent`s to insert/remove/update of children, then
  marks layout dirty once per tick.
- `ListView` reuses delegate instances (pool) for virtualisation.

## Related Code Files
- new `libs/lipos/src/model.rs`, `libs/lipos/src/widgets/repeater.rs`
- `libs/lipos/src/widgets/list_view.rs`, `flex_box.rs` (children in place)
- compiler: `lower/element.rs` (for), `ty.rs` (model types), `widget_table.rs` (`ListView` delegate)

## Implementation Steps
1. `Model`/`VecModel` + unit tests.
2. `Repeater` node; flex containers accept it in place.
3. `for` over models in the compiler; list literals keep working.
4. `ListView` delegates with pooling.
5. Docs, fixtures, AI kit entries.

## Todo List
- [x] Model + VecModel (`lipos::model`: `Model`, `ModelNotify`, `VecModel`, `ModelRc`, `length_of`)
- [x] Repeater (`FlexBox::repeat`, `widgets/repeat.rs`: per-row signals, splices, reset rebuild)
- [x] compiler `for` over models (`[T]`, `for x[i]`, `xs.length`, list edits, `xs[i]`, row write-back)
- [x] ListView delegates (`ListView::rows`, shared row height, `item_height`, `selected`)
- [x] tests + docs (model/repeat unit tests, `todo.lps` + twin, compile-fail tests, `examples/todo.rs`, spec merged)

Notes (2026-12-11):
- More than one structural edit between two layouts, or a replaced model, rebuilds all rows once.
- `Checkbox` in a `Row` takes the free width (pre-existing; phase 09 may ask for hugging).
- On WSLg Wayland, winit's client-side decorations dropped the connection for a 480 px wide `todo`
  window; 720 × 480 runs (X11 runs either) — environment, not Lipos [INFERENCE].

## Success Criteria
- Unit tests: insert/remove/set on a `VecModel` update the repeater's children without rebuilding others.
- Frame test: editing one row repaints only that row's damage rect.
- 10 000-row `ListView` builds only visible delegates (test counts constructions).
- Checkpoint: `scripts/check.sh` green; `lipos-winit` example shows a dynamic list.

## Risk Assessment
- High: incremental children change focus and overlay bookkeeping (phase 02 of 261210 focus owner). Focus must
  move or drop correctly when the focused row is removed — explicit test.
- Rollback: revert; list literals unaffected.

## Security Considerations
None beyond bounds: model indices are checked; out-of-range `row_data` returns `None`.

## Next Steps
Group 1 done; phase 06 can bind key handlers to rows.
