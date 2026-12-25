# Phase 00: One API, two ways to write it

## Context Links
- [plan.md](plan.md) D5 · [spec-delta-01](spec-delta-01.md) §9 · `libs/lipos/src/{lib.rs (__lps),build.rs,prelude.rs,widgets.rs}`,
  `tools/lipos-compiler/src/lower/widget_table.rs`, `tools/lipos-eject-tests/tests/eject.rs`
- Survey (2026-12-11): Floem deprecated its free helpers (`button`, `label`, `h_stack`, `v_stack`, `container`,
  `text`, … "Use Button::new() instead", since 0.2.0); iced keeps both `button()` helpers and `Button::new()`;
  Xilem has functions only; GPUI one builder chain.

## Overview
Lipos has one widget API, written two ways, on one runtime (retained tree, `Signal`s, no Elm layer):
1. **`.lps`** — a file through `lipos-build`, or inline `lps!`;
2. **Rust** — the widget types themselves: `Button::new("+").on_clicked(..)`, `Text::new(..)`,
   `FlexBox::column()`.

"Quick" is a property of the Rust API, not a second set of names:
- `column![..]` / `row![..]` take any widgets, with no `vec![Box::new(..)]`;
- constructors take only the required arguments; everything else has a default and a chained method;
- `lipos_winit::run(title, size, || ui)` runs an app in one call.

`.lps` lowers to exactly this Rust. One name per widget: the `.lps` element name is the Rust type name.

## Key Insights
- Holds today: generated code is plain builder code; `__lps` re-exports only public items plus `ABI_V1`; the
  counter fixture renders pixel-identical to its hand-written twin.
- Broken today:
  - Two Rust vocabularies: free functions in `build.rs` (`text`, `button`, `progress`, `list`, `scroll`,
    `touch`, `card`, `when`, …) next to the types (`Label`, `Button`, `ProgressBar`, `ListView`, …).
  - `.lps` names differ from the types (`Text` vs `Label`); handlers differ from methods (`clicked` vs
    `on_click`, also toggled, changed, submitted, selected, tapped, dragged); `Card { background }` vs `.bg()`.
  - `column!`/`row!` set `FlexBox.stack`, which is `pub(crate)`: the types cannot build what `Column` is.
  - No `Text`-named type; `When` is built through `when()` only.
  - Only the counter fixture has an equivalence test.

## Requirements
- **R1 Facade:** `__lps` holds only `pub use` of items reachable through a public path, plus `ABI_V1`.
- **R2 Rust first:** every `.lps` construct lowers to public Rust API a person could write; a feature ships
  its Rust API in the same change as its `.lps` syntax.
- **R3 Equivalence:** every `.lps` fixture has a hand-written Rust twin; both render pixel-identical, and after
  scripted events both reach the same state.
- **R4 One name per widget:** the free builder functions are removed; `column!`/`row!` stay (they build a
  `FlexBox` through public methods: `FlexBox::column().hug().with_children(..)`); `when(c, a).otherwise(b)`
  becomes `When::new(c, a).otherwise(b)`.
- **R5 One vocabulary:** `.lps` element = Rust type; `.lps` handler `x` = method `on_x`; `.lps` property =
  method of the same name. Renames: `Label`→`Text`; `on_click`→`on_clicked`, `on_toggle`→`on_toggled`,
  `on_change`→`on_changed`, `on_submit`→`on_submitted`, `on_select`→`on_selected`, `on_tap`→`on_tapped`,
  `on_drag`→`on_dragged`; `.bg()`→`.background()`; `Card` methods match its `.lps` properties. A compiler test
  checks the widget table against these rules.
- **R6 Quick by construction:** every public widget has a constructor taking only its required arguments;
  `prelude` exports every widget type, `Signal`, `Color`, `Length`; `column!`/`row!` are named as
  `lipos::column!` (a glob import of `column` is ambiguous with `core::column!`); a quick-start doc shows
  a whole app in one expression.
- **R7 Test harness:** a public `lipos::testing` module (headless `App` on a `BufferTarget`, scripted events,
  frame capture and comparison), the same harness the twins use, so apps test their UI without a window.

## Architecture
- R1: a unit test names each `__lps` item through its public path.
- R3: `lipos-eject-tests` gains a `twins` module — per fixture a hand-written `fn twin() -> impl IntoNode` and a
  scripted event sequence; frames compared after build and after the events.
- R4/R5: mechanical; `build.rs` keeps only what is not a widget constructor (`IntoNode`, the macros' support).
- The widget table records the Rust type and its constructor instead of a builder function name.

## Related Code Files
- `libs/lipos/src/{lib.rs,build.rs,prelude.rs,widgets.rs,widgets/*.rs}`, crate README
- `libs/lipos-winit/{src,examples}`, `libs/lipos-macros/tests/ui/*`
- `tools/lipos-compiler/src/lower/{widget_table,emit,element}.rs`, `tests/snapshots/*`, `tests/fixtures/*`
- `tools/lipos-eject-tests/tests/eject.rs`
- `docs/lps-language.md` §6–§7 (R1–R5 become normative), `README.md`

## Implementation Steps
1. `FlexBox::hug()` public; macros rebuilt on it; frame tests unchanged.
2. Renames (types, handler methods, properties), one commit per family.
3. Remove the free builder functions; `When::new`; prelude; compiler emits constructors; snapshots regenerated.
4. Widget-table naming test; R1 facade test.
5. R3 twins for `counter.lps` and `widgets.lps`, with scripted events.
6. Spec text for R1–R5; quick-start doc.

- [x] public hug + macros
- [x] renames
- [x] remove free builders; constructors in generated code
- [x] naming + facade tests
- [x] twins (both fixtures, sweep of clicks + typing; state and frames compared after every step)
- [x] spec + quick-start doc (`lipos-winit/examples/quick_start.rs`, root README)

## Implementation notes (2026-12-11)
- `lipos::build` is gone; `IntoNode` lives in `lipos::node` (re-exported at the root). `__lps::ui` is a
  hidden module re-exporting `lipos::widgets::*` plus `column!`/`row!`.
- `Label` → `Text` (file `widgets/plain_text.rs`); `Button::new(label)`; `FlexBox::wrap(mode)` replaces
  `wrap()`/`wrap_mode()`; `FlexItem::min_size`, `ProgressBar::show_label`, `Drawing::redraw`.
- Naming-rule exceptions kept in the test: `Drawing.event` → `on_event`; `ListView.selection` →
  `selected` (replaced in phase 01).
- Finding for phase 01/09: `signal.set(f(*signal.get()))` panics (`get` borrows to the end of the
  statement). Generated code avoids it; hand-written Rust hits it. Candidate fix: `get` returning a clone
  for `Copy` values or a `set_with`/`update` hint in the panic message.

## Success Criteria
- `scripts/check.sh` green; every widget frame test unchanged (renames change no pixels).
- Twins: `counter.lps` and `widgets.lps` match their Rust twins after build and after clicks.
- Naming and facade tests each fail once against a deliberate local break.

## Risk Assessment
- Medium: touches every example, doc and snapshot; no behaviour change, frame tests guard it.
- Cellos' `gui/` copies keep the old names until the Cellos switch (phase 10).
- Rollback: revert (unpublished). After 0.3.0 the same change would need a deprecation cycle — the reason to do
  it now.

## Security Considerations
None.

## Next Steps
Phase 01 follows R2: spec delta §9 lowers each new construct to public Rust.
