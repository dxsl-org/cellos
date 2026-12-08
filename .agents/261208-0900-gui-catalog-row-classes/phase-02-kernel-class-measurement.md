# Phase 02 — Kernel measures classes

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md), ADR-0039

## Overview
Read `__ViCell_class` like `__ViCell_role`, bind it with the image, and give the catalog a class-aware lookup.

## Key Insights
- `measured_role` / `bind_image` / `signed_named_root` already carry the exact belief rule.

## Requirements
- `measured_class` (signed identity only); `StagedMeasurement.class`; `Task::bind_image(image, role, class)`.
- `catalog::row_for(path, class) -> Option<Cell>`: kernel row first; else the class row under `gui-apps` when the class is present.
- Class rows equal the deleted path rows (test compares against a frozen copy of `GUI_CELLS`).

## Architecture
`catalog/class_rows.rs` (gui-apps): `const fn class_row(RowClass) -> Cell` without a path.

## Related Code Files
`kernel/src/loader/image-name-section.rs`, `governed_spawn.rs`, `task/{launch,tcb}.rs`, `task/syscall/spawn.rs`, `catalog.rs`, new `catalog/class_rows.rs`

## Implementation Steps
1. measured_class + tests.
2. Bind and expose (`launch_class_in` not needed for callers; class is a child property).
3. row_for + value-for-value test.

## Todo List
- [ ] measured_class + tests.
- [ ] Bind and expose (`launch_class_in` not needed for callers; class is a child property).
- [ ] row_for + value-for-value test.

## Success Criteria
Kernel host tests (both feature sets).

## Risk Assessment
Medium; no behaviour change until phase 03 uses `row_for`.

## Security Considerations
Class from an unverified image or a non-`/bin` path never reaches `row_for`.

## Next Steps
Phase 03.
