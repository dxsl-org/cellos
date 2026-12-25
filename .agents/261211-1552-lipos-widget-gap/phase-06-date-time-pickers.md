---
phase: 6
title: "Pickers: DatePicker, TimePicker"
status: completed
priority: P3
effort: "2.5d"
dependencies: [1, 4]
tier: medium
checkpoint: true
---

# Phase 6: Date and time pickers

## Context Links
- Slint `DatePickerPopup` (calendar + typed input), `TimePickerPopup` (24 h / 12 h)
- [phase-01](phase-01-pointer-and-popup-infrastructure.md) (`push_popup_at`), [phase-04](phase-04-layout.md) (`Grid`)

## Overview
Forms ask for dates and times. Lipos is `no_std` and has no date type; the pickers need a small, correct
civil-calendar core and two popups.

## Key Insights
- Only civil dates are needed (year, month, day; hour, minute): no time zones, no clock access — the app passes
  "today". Days-from-civil arithmetic (Howard Hinnant's algorithm, public domain) gives weekday and month length
  in a few lines, `no_std`, no dependency.
- Labels (month names, weekday initials, first day of week) must be app-settable: Lipos has no locale; defaults
  English, Monday-first; Vietnamese names provided as a ready table since the main users are Vietnamese.

## Requirements
- `lipos::date::{Date, Time}` (plain structs, validation, weekday, add months clamping the day).
- `DatePicker::new(value: Signal<Date>)` `.today(Date)` `.labels(DateLabels)` `.range(min, max)`;
  popup with month grid, prev/next month, keyboard (arrows by day/week, PageUp/PageDown by month, Enter picks,
  Escape cancels); `.lipos` `DatePicker { value @= d; accepted(d) => {..} }` with `Date` as a `.lipos` struct
  type [assumption: extern Rust types already usable as property types (§3.5)].
- `TimePicker::new(value: Signal<Time>)` `.twelve_hour(bool)`: hour/minute fields with Up/Down, typed input.
- `DateLabels::english()`, `DateLabels::vietnamese()` ("Tháng 1"…, "T2"…"CN", Monday first).

## Architecture
`libs/lipos/src/date.rs` (+ tests), `widgets/date_picker/{mod.rs, calendar.rs}`, `widgets/time_picker.rs`.
Calendar is a `Grid` of 7 columns × 6 rows of day buttons in a popup placed below the trigger field.

## Related Code Files
- Create: files above, fixture `pickers.lipos`, twin `pickers_twin.rs`, example in the gallery + golden
- Modify: `lib.rs` (pub mod date), `prelude.rs`, `lower/widget_table.rs`

## Implementation Steps
1. `date.rs` with exhaustive tests (leap years 1900/2000/2024, month ends, weekday of known dates).
2. Calendar grid + DatePicker popup.
3. TimePicker.
4. Labels (English, Vietnamese).
5. Compiler + docs + CHANGELOG + example/golden.

## Todo List
- [x] date.rs + tests
- [x] DatePicker
- [x] TimePicker
- [x] Labels
- [x] Compiler, docs, golden

## Success Criteria
- `date.rs`: weekday of 2000-01-01 = Saturday, 2024-02-29 valid, 2023-02-29 invalid, Jan 31 + 1 month = Feb 29
  (2024) / Feb 28 (2023); round-trip days↔date for every day 1900–2100.
- Picker keyboard tests (arrows across month boundaries, range limits disable days).
- Twin test equal; gate + deny green.

## Risk Assessment
- Scope creep into locale/i18n: limited to the label table; documented.
- Rollback: pickers are leaf widgets.

## Security Considerations
Typed dates/times validated before use; no panics on out-of-range input.

## Next Steps
None required.

## Deviation Log
- **Decision — `Date`/`Time` are compiler built-ins** (not `extern` declarations users must write):
  `property <Date> d: Date { year: .., month: .., day: .. };` works with no declaration; fields are
  ints. A file's own `Date`/`Time` is rejected (generated code imports them).
- **Decision — `minimum`/`maximum`** instead of `.range(min, max)` (one value per property, one
  vocabulary). `labels: english | vietnamese` in `.lipos`; any `DateLabels` in Rust.
- **Deviation — no typed date entry** in the DatePicker (calendar + keys only); TimePicker takes typed
  digits. **TimePicker is an inline field, not a popup.**
- The calendar is painted (7×6 cells) rather than built from `Grid` + buttons: one node, keys stay on
  the trigger button (Down opens, arrows/PageUp/PageDown move, Enter/Space pick, Escape closes).

## Evidence
- `scripts/check.sh` OK; `cargo deny` OK. `date_tests.rs` (6: leap years, known weekdays, month adds,
  every day 1900–2100 round-trips, time wrap, labels), date picker (2: keys across months, range +
  invalid value opens on today), time picker (3). Compiler `data_tests.rs` built-ins test; fixture
  `pickers.lipos` + twin equal. Example `booking` frames looked at (calendar March 2025 starts on T7,
  days before today dimmed), behaviour test.
