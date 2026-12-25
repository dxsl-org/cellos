---
phase: 2
title: "Inputs: Switch, RadioGroup, SpinBox, Slider range/orientation, Spinner"
status: completed
priority: P1
effort: "3d"
dependencies: []
tier: medium
checkpoint: true
---

# Phase 2: Inputs

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md)
- Models to copy: `~/lipos/libs/lipos/src/widgets/checkbox.rs` (bound bool, label, focus, Space toggles),
  `widgets/slider.rs` (bound f32, `on_changed`, keyboard), `widgets/progress_bar.rs` (`Orientation`)
- Slint: Switch, SpinBox, Slider (minimum/maximum/step/orientation), Spinner; iced: toggler, radio,
  slider (range, step), vertical_slider

## Overview
The form controls settings windows use most and Lipos lacks: an on/off switch, a choice among a few options,
a number field with steps, a slider over any range (and vertical), and a busy indicator.

## Key Insights
- Switch is Checkbox state with a different paint; share the state/focus/keyboard code, not the type
  (one name per widget, so `Switch` is its own element).
- Radio in Lipos style: one `RadioGroup` owning the bound `selected: Signal<i32>` and its options, so the
  "exactly one" rule lives in one place (iced's `radio` needs the app to pass the selection to every button).
- `Slider` is fixed to 0–1 (`slider.rs:45`). Adding `range(min, max)` and `step` keeps 0–1 the default: additive.
- Spinner needs a running animation only while visible: use the existing animation tick (`Animated` keeps
  ticks coming) and stop when collapsed.

## Requirements
- `Switch::new(on: impl Into<Value<bool>>)` `.label(..)`, `.on_toggled(Fn(bool))`; `.lipos`
  `Switch { checked @= x; label: ".."; toggled(on) => {..} }`. Space/Enter/click toggles; thumb slides
  (150 ms, honours `App` reduced-motion if any [assumption: none today → instant]).
- `RadioGroup::new(selected: Signal<i32>, options: impl Into<Value<Vec<String>>>)` `.vertical()/.horizontal()`,
  `.on_selected(Fn(i32))`; `.lipos` `RadioGroup { selected @= i; options: ["A", "B"]; selected(i) => {..} }`.
  Arrow keys move the selection inside the group; Tab enters/leaves the group (one tab stop).
- `SpinBox::new(value: Signal<i32>)` `.range(min, max)`, `.step(n)`, `.on_changed`; text field + up/down buttons;
  Up/Down/PageUp/PageDown keys, wheel; typed text is parsed on Enter/blur, invalid input reverts. `.lipos`
  `SpinBox { value @= n; minimum: 0; maximum: 100; step: 5; changed(v) => {..} }`. Integers only (Slint too).
- `Slider`: `.range(min, max)`, `.step(s)`, `.orientation(Orientation::Vertical)`; `.lipos` `minimum`,
  `maximum`, `step`, `vertical: true`. Default unchanged (0–1, horizontal).
- `Spinner::new()` `.progress(Value<Option<f32>>)` (None = indeterminate), size from the font; `.lipos`
  `Spinner { }` / `Spinner { progress: p; }`.

## Architecture
New files `widgets/switch.rs`, `widgets/radio_group.rs`, `widgets/spin_box.rs` (+ `spin_box_tests.rs`),
`widgets/spinner.rs`; shared toggle state helper extracted from `checkbox.rs` into `widgets/toggle_state.rs` if it
removes duplication (Checkbox paint unchanged → goldens unchanged). SpinBox composes `TextEdit` + two
`Button`s internally.

## Related Code Files
- Modify: `widgets.rs`, `widgets/slider.rs`, `widgets/checkbox.rs` (extract only), `prelude.rs`,
  compiler `lower/widget_table.rs`, `lower/widgets.rs`
- Create: the widget files above, compiler fixtures `inputs.lipos`, twin `inputs2_twin.rs`, an example screen in
  `examples/ui/` (gallery of the new inputs) with a frame golden

## Implementation Steps
1. Slider range/step/vertical (smallest, no new element).
2. Switch (with the Checkbox extraction).
3. RadioGroup (focus as one stop, arrow keys).
4. SpinBox.
5. Spinner.
6. Compiler table + fixtures + one-error-per-misuse tests (e.g. `minimum > maximum` constant → error).
7. Docs (language §6.2, syntax, slint-to-lipos: remove Switch/SpinBox from "Not supported"), llms.txt,
   AGENTS.md, CHANGELOG; example gallery + golden.

## Todo List
- [x] Slider range/step/orientation
- [x] Switch
- [x] RadioGroup
- [x] SpinBox
- [x] Spinner
- [x] Compiler + fixtures + misuse tests
- [x] Docs, example, golden

## Success Criteria
- Unit tests: Slider value snaps to step and stays in range from keys, drag and a bound write; vertical drag
  maps up = larger. Switch toggles by click/Space/Enter and reports once. RadioGroup: arrows move, wrap,
  one tab stop, bound write selects. SpinBox: keys/wheel/buttons step and clamp, typed "abc" reverts,
  typed "250" clamps to max. Spinner repaints only while shown.
- Existing goldens unchanged (Checkbox, Slider defaults). Twin test equal frames/state. Gate + deny green.

## Risk Assessment
- Slider API change must stay additive: the default constructor keeps 0–1; covered by existing slider tests.
- SpinBox focus inside a composed widget (TextEdit + buttons): buttons not focusable, one tab stop.
- Rollback: one commit per widget.

## Security Considerations
SpinBox parses user text: parse with `i32::from_str` on trimmed input, clamp; no panics on overflow.

## Next Steps
Phase 3 (menus can host Switch/Radio items later); gallery screenshot for the README.

## Deviation Log
- **Decision — Slider API names follow the table rule:** `.minimum(f)`, `.maximum(f)`, `.step(f)`,
  `.vertical()`, `.height(..)` (not `.range(min, max)`); same names in `.lipos`. Slider also gained the
  arrow / Page / Home / End keys it lacked (the plan assumed it had them).
- **Decision — Switch flips instantly** (no slide animation): no reduced-motion setting exists to honour,
  and an animation would make every frame test time-dependent.
- **Decision — SpinBox commit rule:** typed text is taken while typing when it is a number inside the range,
  clamped on Enter, put back when it is not a number. No blur hook: `Blur` goes to the field directly, not
  through the SpinBox (same visible result: the next step or Enter shows the value).
- **Decision — Spinner API:** `Spinner::new()` turns; `.progress(Value<f32>)` shows a fraction (Slint's
  `indeterminate` is the absence of `progress`). Asks for frames (`next_deadline`) only while turning.
- **Decision — `RadioGroup`** is one widget owning the options (one Tab stop), not per-button radios.
- **Removed** compiler hints that said Switch/SpinBox/PopupWindow were missing.

## Evidence
- `scripts/check.sh` OK; `cargo deny check` OK.
- Unit: slider (4), switch (1), radio_group (2), spin_box (3), spinner (1); twin `controls_twin.rs`
  (frames and state equal through clicks, keys, Tab, wheel, time); examples `settings_controls`,
  `context_menu` frames looked at (PNG) before recording; example behaviour tests (2).
