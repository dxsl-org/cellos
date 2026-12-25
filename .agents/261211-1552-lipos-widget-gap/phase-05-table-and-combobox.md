---
phase: 5
title: "Data: TableView, searchable ComboBox"
status: completed
priority: P2
effort: "4.5d"
dependencies: [1, 3]
tier: high
checkpoint: true
---

# Phase 5: TableView and ComboBox

## Context Links
- `~/lipos/libs/lipos/src/widgets/list_view.rs` (`VirtualListView`, `ListDataProvider`), `model.rs` / `model_rc.rs`
  (VecModel/ModelRc), `widgets/dropdown.rs`
- [phase-03](phase-03-tooltip-and-menus.md) (`MenuPopup`), [phase-04](phase-04-layout.md) (track sizing)
- Slint `StandardTableView` (columns, sort, current-row), `ComboBox`; iced `table`, `combo_box`

## Overview
Data apps need rows with columns (header, widths, sorting, selection) and a drop-down you can type into to filter.

## Key Insights
- `VirtualListView` already virtualises fixed-height rows from a provider; a table is that list with a header
  and per-column cell layout — build on it, do not write a second virtual list.
- Sorting belongs to the app (the model): the table reports `sort_requested(column, ascending)`, as Slint does;
  Lipos does not reorder user data behind the model.
- Combo box = TextEdit + filtered `MenuPopup`; Dropdown stays the non-editable choice (two names, two behaviours).

## Requirements
- `TableView::new(model: ModelRc<Vec<String>>)` (rows of cells) `.column(title, Length)`…, `.current_row(Signal<i32>)`,
  `.on_sort_requested(Fn(usize, bool))`, `.on_row_activated(Fn(usize))`; header click toggles sort indicator;
  drag header edge resizes a column (min 24 px); Up/Down/Home/End/PageUp/PageDown move the current row and scroll
  it into view. Text cells elide. `.lipos` `TableView { rows: model; current_row @= r;
  sort_requested(c, asc) => {..} TableColumn { title: "Name"; width: 120px; } … }` — columns are child elements,
  lowered like `Tab` (`lower/tabs.rs`); `.lipos` has struct types but list properties are models, not literals of
  records (§3.5, §3.8).
- `ComboBox::new(selected: Signal<String>, items)` `.editable()`: typing filters items (case-insensitive,
  Vietnamese-aware via NFC + lowercase), Down opens, Enter picks, free text allowed only with `.allow_custom()`.
  `.lipos` `ComboBox { selected @= s; items: [..]; editable: true; }`.

## Architecture
`widgets/table/{mod.rs, header.rs, row.rs, tests.rs}` on `VirtualListView`'s provider/scroll code; column widths
from a `Signal<Vec<f32>>` so resizing is layout-in-place. `widgets/combo_box.rs` composing `TextEdit` +
`MenuPopup` (phase 3).

## Related Code Files
- Create: files above, fixtures `table.lipos`, `combo.lipos`, twin `data_twin.rs`, example
  `examples/ui/app_contacts_table.lipos` + golden (100k rows in a bench)
- Modify: `list_view.rs` (expose what the table needs, no behaviour change), `lower/widget_table.rs`

## Implementation Steps
1. TableView over VirtualListView (header, cells, selection, keyboard).
2. Column resize + sort request.
3. ComboBox (editable filter).
4. Compiler + misuse errors; docs (language, syntax, slint-to-lipos rows for StandardTableView/ComboBox), CHANGELOG.
5. Bench: 100k-row table scroll frame time vs `ListView` (same order of magnitude) in `app_runner_bench`.

## Todo List
- [x] TableView core
- [x] Resize + sort request
- [x] ComboBox
- [x] Compiler + docs
- [x] Bench

## Success Criteria
- Table tests: keyboard moves and scrolls current row into view; header click emits `(col, true)` then `(col,
  false)`; resize clamps at 24 px; model insert/remove keeps the current row on the same item.
- ComboBox: typing "vi" filters "Việt Nam" in; Escape restores the previous value; custom text rejected unless allowed.
- Bench recorded; existing ListView goldens unchanged; gate + deny green.

## Risk Assessment
- Wide tables need horizontal scroll and `ScrollArea` is vertical only (`scroll_area.rs` handles `delta_y`):
  add horizontal scrolling to `ScrollArea` in this phase (+1d, included in this phase's effort).
- Rollback: Table and ComboBox independent.

## Security Considerations
None (display of app data only).

## Next Steps
Cellos `files` app could adopt TableView for its column view (separate Cellos task).

## Deviation Log
- **Decision — `.lipos` rows are a list of structs, one field per column** (`TableColumn { field: name; }`):
  `.lipos` has no list of lists. Rust takes any `Fn(&T) -> String` per column.
- **Decision — cells are painted, not child nodes:** text cut at the cell edge; cheap for long tables.
  No per-cell custom widgets (Rust users can build a `ListView` of rows for that).
- **Decision — the table never sorts the model:** it shows the arrow and calls `on_sort_requested`.
- **Sideways scrolling** is the table's own (header and rows move together); `ScrollArea::horizontal`
  added for everything else.
- **ComboBox:** Slint's `ComboBox` spelling used to suggest `Dropdown`; `ComboBox` is now Lipos's
  filtering combo, so that suggestion is gone (the Slint table maps both).
- `Args::Index` now converts a first `usize` and passes the rest (`sort_requested(column, ascending)`).

## Evidence
- `scripts/check.sh` OK; `cargo deny` OK. Unit: table (4: keys/scroll, sort/activate, resize, current
  row across inserts/removes), combo (3), scroll_area horizontal (1). Compiler `data_tests.rs` (2),
  fixture `data.lipos` + twin `data_twin.rs` equal. Example `people_table` frames looked at
  (table, combo list placed above the field), behaviour test.
