# Phase 03: Rust builder (way 1) + `canvas()` node (way 3a)

## Context Links
- [plan.md](plan.md) "Unified model" · [scout-report.md](scout-report.md) "Builder surface today"

## Overview
Give way 1 an ergonomic, consistent Rust API over `ViNode`, so that hand-written code reads like iced but runs
retained. Add a `canvas()` node so that free drawing lives inside the tree with layout, events, dirty tracking and
theme.

## Key Insights
- `Label::new` demands `Signal<String>` even for static text. The builder needs `impl Into<Value<T>>`, where
  `Value<T>` is either `Static(T)` or `Signal`/`Computed`, so that `text("Hi")` and `text(count.map(..))` both work.
- Callbacks are inconsistent today (`Button::new(label, f)` vs `.on_change(f)`). Unify them as `.on_*` methods.
- `Box<dyn ViNode>` in children is the main noise; `impl IntoNode` plus `column![...]`/`row![...]` removes it.

## Requirements
- `viui::prelude` exports:
  - the functions `text`, `button`, `checkbox`, `slider`, `progress`, `text_edit`, `list`, `image`, `space`, `card`,
    `scroll`, `touch`, `dropdown`, `divider`, `flex`, `canvas`;
  - the macros `column!` and `row!`;
  - `Signal`, `Computed`, `Value` and `IntoNode`.
- Uniform modifiers: `.padding(px)`, `.spacing(px)`, `.color(c)`, `.width(..)`/`.height(..)` where the widget
  supports them, and `.on_click`/`.on_change`/`.on_toggle`/`.on_submit`/`.on_select`/`.on_tap`.
- `canvas(move |cx: &mut RenderCtx, bounds: Rect| { .. })`, plus an optional `.on_event(|e, bounds| -> bool)` and
  `.redraw_on(&signal)` (subscribes for a repaint of its bounds).
- The old `Xxx::new(...)` constructors stay public. The builder is a thin layer, with no second widget type.
- Port `viui-demo`'s hand-written part and `robot-dashboard` to the builder, as proof and as examples.

## Architecture
- New module `gui/libs/viui/src/build/` (one file per group, each under 200 lines): `value.rs`, `into_node.rs`,
  `layout_macros.rs`, `widgets_fn.rs`, `canvas.rs`.
- `node_widgets` accept `Value<T>` where they currently take `Signal<T>`. They adapt internally: a static value never
  subscribes.

## Related Code Files
- New: `gui/libs/viui/src/build/*`, `gui/libs/viui/src/node_widgets/canvas.rs`
- Edit: `gui/libs/viui/src/{prelude.rs, lib.rs}`, `node_widgets/{label,button,checkbox,slider,progress_bar,text_edit}.rs`
- Port: `gui/cells/demos/viui-demo/src/main.rs`, `gui/cells/apps/robot-dashboard/src/main.rs`

## Implementation Steps
1. `Value<T>` + `IntoNode` + `column!`/`row!`, with tests.
2. Builder functions and modifiers per widget, with a test per widget (the static and signal forms render the same
   pixels).
3. The `canvas` node: paint, event and `redraw_on`, with a test that a signal change repaints only its bounds.
4. Port `robot-dashboard` and `viui-demo`.

## Todo List
- [ ] `Value`/`IntoNode`/macros
- [ ] builder fns + modifiers
- [ ] canvas node
- [ ] port two apps

## Success Criteria
- Host tests: new builder tests, plus the existing `node_widgets` tests unchanged.
- Gui workspace builds for rv64; clippy clean.
- `robot-dashboard` has no `Box<dyn ViNode>` cast. Its lane behaviour is unchanged; full lanes run at the 04
  checkpoint.

## Risk Assessment
- Medium. `Value<T>` touches widget constructors. Keep `Xxx::new(Signal<T>)` signatures source-compatible via
  `impl Into<Value<T>>`.
- Macro hygiene in `no_std`: use `$crate::` and `alloc::` paths only.
- Rollback: revert. The old constructors still exist, so the apps can be reverted independently.

## Security Considerations
None.

## Next Steps
Phase 04 generates exactly this builder code.

## Results (2026-12-09)
- `value::Value<T>`: a constant, a shared `Signal<T>`/`&Signal<T>`, or a `Computed<T>`. It derefs to the signal and
  keeps a computed's source subscription alive. `Label`, `ProgressBar`, `CheckBox` (checked and label), `Slider`,
  `TextEdit` (text and placeholder) and `ListView` (items) take `impl Into<Value<T>>`.
- `build` module:
  - `IntoNode` for any widget or `Box<dyn ViNode>`;
  - builder functions `text`, `button`, `checkbox`, `slider`, `progress`, `text_edit`, `list`, `image`, `space`,
    `card`, `scroll`, `touch`, `dropdown`, `divider`, `flex_row`, `flex_column` and `canvas`;
  - `column!`/`row!` replace `vstack!`/`hstack!`.
- `Canvas` node: a paint closure clipped to its bounds, `.width`/`.height` (fills what it is offered otherwise),
  `.on_event(|event, bounds, cx|)` and `.redraw_on(&signal)`.
- Uniform modifiers:
  - `Column`/`Row` `.padding`/`.spacing` (was `with_*`);
  - `Label::color` (was `with_color`);
  - `Button::on_click`;
  - `CheckBox::label`, `TextEdit::placeholder` and `ListView::selected` take values (`label_str`,
    `placeholder_str` and `with_selected` are gone).
  - The codegen emits the new names.
- `robot-dashboard` is ported: no `Box<dyn ViNode>` and no manual subscription handles.

### Deviations
- `column!`/`row!` are not in `viui::prelude`. A glob import of `column` is ambiguous with `core::column!` (E0659),
  so write `viui::column![..]` or `use viui::{column, row};`. Phase 04 codegen emits the full path.
- `flex()` became `flex_row()`/`flex_column()`, matching the two constructors `FlexBox` has.
- A constant value is a signal nobody else holds, so it still subscribes; it just never fires. Making constants skip
  subscription would need a second storage path in every widget, for no observable gain.
- `Value<T>` lives in `src/value.rs` rather than under `build/`, because widgets depend on it and should not depend
  on the builder.
- `viui-demo` has no hand-written widget code (its UI is `counter.vi`), so it moves in phase 04.
- `image()` and `dropdown()` still take a `Signal`: their only properties are images and the selection the app
  shares.
