---
phase: 1
title: "Pointer infrastructure: hover, secondary/double click, anchored popups, PopupWindow"
status: completed
priority: P1
effort: "3d"
dependencies: []
tier: high
checkpoint: true
---

# Phase 1: Pointer and popup infrastructure

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md)
- `~/lipos/libs/lipos/src/event.rs` (Event, EventCx::push_popup/push_modal), `overlay.rs` (OverlayEntry),
  `widgets/dropdown.rs` (DropdownPopup self-placement), `widgets/touch_area.rs`, `widgets/decoration.rs`
- `~/lipos/libs/lipos-winit/src/app.rs` (winit → Event mapping)
- Open finding "no hover" in `.agents/261211-0551-lipos-feature-parity/reports/dogfooding-findings.md`

## Overview
Tooltips, menus, pickers and row highlights all need three things Lipos lacks: knowing which element the pointer
is over, secondary and double clicks, and one way to place a popup next to an anchor rectangle. Today each
widget handles `MouseMove` itself and `DropdownPopup` places itself.

## Key Insights
- `MouseMove` already reaches every child (`event.rs:217`), so hover can be tracked per element without a new
  dispatch strategy; what is missing is a leave signal when the pointer exits the window.
- `MouseButton` has `Right` and `Middle`; `TouchArea` only reports `tapped`/`dragged`.
- Popup placement is geometry only (anchor rect, popup size, window size → origin); a pure function is testable
  without a window.

## Requirements
- `Event::PointerLeft` (pointer left the window); `lipos-winit` maps `CursorLeft`; `lipos-cellos` maps the
  compositor's leave if it has one [assumption: check `display-proto`; else never emitted on Cellos].
- `Decoration` gains `hovered: Signal<bool>` support; `.lipos`: every element accepts `has_hover` as a readable
  property through a name (`area := TouchArea { }` → `area.has_hover`), like Slint's `TouchArea.has-hover`.
  Rust: `TouchArea::hovered(&Signal<bool>)`.
- `TouchArea`: `on_secondary_tapped(Fn(Point))` (right click or long press), `on_double_tapped`, `on_scrolled(dx, dy)`;
  `.lipos` handlers `secondary_tapped(x, y)`, `double_tapped`, `scrolled(dx, dy)`.
- `overlay::place(anchor: Rect, size: Size, window: Size, side: Side) -> Point` with `Side::{Below, Above, Right,
  Left, At(Point)}` flipping to the other side when there is no room, clamped to the window. `DropdownPopup`
  uses it (no behaviour change; frame goldens unchanged).
- `EventCx::push_popup_at(anchor, side, widget)`; `PopupWindow` element in `.lipos`: `p := PopupWindow { … }`,
  `p.show()` / `p.close()` from handlers, closes on outside press and Escape.
- Optional cursor shape: `Platform::set_cursor(CursorIcon)` (pointer, text, resize); `lipos-winit` implements it,
  Cellos ignores it. Text fields use the I-beam.

## Architecture
Hover: `App` keeps the last pointer position; on `MouseMove`/`PointerLeft` each hover-aware node compares its
bounds and sets its signal (repaint only, no layout). Placement: pure function in `overlay/place.rs`, used by
`OverlayEntry::popup_at`. `PopupWindow` lowers to a Rust `Popup` handle (`show(&EventCx)`), stored in the
component struct like named elements.

## Related Code Files
- Modify: `event.rs`, `overlay.rs`, `widgets/touch_area.rs`, `widgets/decoration.rs`, `widgets/dropdown.rs`,
  `platform.rs`, `lipos-winit/src/app.rs`, `lipos-cellos/src/input.rs`, compiler `lower/widget_table.rs`,
  `lower/calls.rs` and `lower/focus.rs` (method calls on names: `show()`, `close()`, as `focus()` today), `lower/names.rs` (`has_hover`)
- Create: `overlay/place.rs` (+ tests), `widgets/popup_window.rs`, compiler fixture `popup_window.lipos`,
  twin `pointer_twin.rs`

## Implementation Steps
1. `Event::PointerLeft`; winit `CursorLeft` → it; Cellos mapping or note.
2. Hover tracking in `TouchArea` + `Decoration`; `has_hover` through element names in the compiler.
3. Secondary/double/scroll handlers on `TouchArea` (double: the `app_input::Clicks` rule the App already
   applies, 500 ms and 4 px, exposed to nodes instead of duplicated).
4. `overlay::place` + tests; port `DropdownPopup` onto it.
5. `push_popup_at`, `PopupWindow` (Rust + `.lipos`).
6. Cursor shape (winit only).
7. Docs (language §6.2/6.4, syntax, slint-to-lipos: `has-hover`, `PopupWindow`, `pointer-event`), CHANGELOG.

## Todo List
- [x] Pointer leaving the window: existing `MouseMove (-1, -1)` convention, documented (no new event)
- [x] Hover signal on TouchArea, `has_hover` in `.lipos`
- [x] secondary_tapped / double_tapped / scrolled
- [x] `popup::place` + Dropdown port
- [x] `push_popup_at` + `PopupWindow`
- [x] Cursor shape in lipos-winit
- [x] Docs + CHANGELOG

## Success Criteria
- `place` tests: below fits; flips above at the bottom edge; clamps at the right edge; `At` clamps.
- `TouchArea` tests: move in → `hovered` true, move out or `PointerLeft` → false, no layout pass (assert as in
  `clicking_and_hovering_buttons_never_lays_out`); right press+release → `secondary_tapped` with the position;
  two clicks inside 500 ms and 4 px → one `double_tapped`.
- Dropdown frame goldens unchanged. Twin test: hover highlight and `PopupWindow` open/close equal in Rust and `.lipos`.
- Gate + deny green; CI desktop smoke unchanged.

## Risk Assessment
- Hover repaint storms on big trees: only nodes with a hover signal subscribe; measure with
  `app_runner_bench` (no regression > 5 %).
- Touch has no hover: `has_hover` stays false on touch; documented.
- Rollback: each step is its own commit; reverting the `has_hover` compiler change leaves the Rust API.

## Security Considerations
None beyond input handling: positions are clamped to the window before use.

## Next Steps
Phase 3 (tooltip, menus) and 5/6 (popups) build on `place` and hover.

## Deviation Log
- **Decision — no `Event::PointerLeft`.** `lipos-winit` already reports `CursorLeft` as a `MouseMove` to
  `(-1, -1)`; documented on `Event::MouseMove` instead of adding a second way.
- **Decision — hover on `TouchArea` only** (as Slint's `TouchArea.has-hover`), not on `Decoration`:
  one place, no extra cost on every decorated element.
- **Decision — one vocabulary:** Rust methods are `TouchArea::has_hover(Signal<bool>)` and
  `mouse_cursor(CursorIcon)`, the `.lipos` names (widget-table rule), not `hovered`/`cursor`.
- **Decision — `PopupWindow` has no `x`/`y`:** `show()` opens below the parent element (flipping),
  `show_at(x, y)` at a point of it. The parent element is wrapped in `PopupAnchor`; a `PopupWindow`
  child of a layout anchors to that layout.
- **Decision — popups opened from code** go through `DirtyRect`'s overlay queue (like focus requests),
  drained with the event-pass queue; an `Owner` guard in the overlay entry keeps `is_open` right
  however the entry goes (Escape, press outside, close, reopen).
- **Surprise — behaviour change:** `TouchArea` used to swallow left presses and all pointer moves even
  without handlers (a child button under it got no hover). It now takes left presses only with a
  tap/drag handler and passes moves on. No golden changed.
- **Surprise — generated import list** gained `CursorIcon`, `PopupHandle`: every snapshot's import
  block changed (text only).
- **Deviation — module name:** placement lives in `lipos::popup` (`Placement`, `place`), not
  `overlay::place`; `overlay` stays crate-private.

## Evidence
- `~/lipos/scripts/check.sh` OK (stable + 1.88, riscv64 no_std, publish dry-run); `cargo deny check` OK.
- Unit: `popup_tests.rs` (placement 7, handle 3), `touch_area_tests.rs` (6, incl. cursor via a recording
  `Platform`); compiler `pointer_tests.rs` (4); twin `pointer_twin.rs` (hover, context menu at the
  pointer, double click, wheel, popup below a button, Escape) — frames and state equal.
- Not run: a real desktop cursor change (needs a visible window; CI desktop-smoke only opens one).
