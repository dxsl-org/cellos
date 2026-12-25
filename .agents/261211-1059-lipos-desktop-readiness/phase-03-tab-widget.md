---
phase: 3
title: "TabWidget in Rust and .lps"
status: completed
priority: P2
effort: "1.5d"
dependencies: [1]
tier: medium
checkpoint: true
---

# Phase 3: TabWidget

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Overview
A top tab bar with pages, as Slint's `TabWidget`, written the Lipos way (one name per widget, `.lps` element =
Rust type). Replaces the unused `TabNavigator` (bottom bar, no `.lps` entry) — one tab widget, not two.

## Requirements
- Functional:
  - Rust: `TabWidget::new(current: impl Into<Value<i32>>)` `.tab(title: impl Into<Value<String>>, page)` …,
    `.on_changed(Fn(i32))`. Pages are built once and kept (their state survives switching); only the current
    page is laid out, painted and gets input.
  - `.lps`:
    ```lps
    TabWidget {
        current @= tab;               // bound int; default 0
        changed(index) => { … }
        Tab { title: "Chung"; Column { … } }
        Tab { title: "Gõ tắt"; … }
    }
    ```
    `Tab` is valid only directly inside `TabWidget` (error elsewhere, and other children of `TabWidget` are
    errors); `Tab.title` is a value string; a `Tab` body follows `Children::One` rules. `for`/`if` producing tabs:
    not supported in this phase (error with a clear message).
  - Input: click a tab; the tab bar is focusable (focus ring); Left/Right/Home/End move between tabs;
    Ctrl+Tab / Ctrl+Shift+Tab switch from anywhere inside the widget when the focused child does not consume them.
  - Theme tokens for the bar (selected tab uses `accent`, others `text_secondary`; underline 2 px).
  - Slint spelling table: `TabWidget` row → supported; remove it from `missing_hint`.
- Non-functional: `no_std`; damage on switch = the widget's bounds.

## Architecture
- `libs/lipos/src/widgets/tab_widget.rs` (+ `tab_widget_tests.rs`): `TabWidget { tabs: Vec<(Value<String>,
  Box<dyn Node>)>, current: Value<i32>, bar: Cell<Rect>, .. }`; children exposed through `child/child_mut` as the
  current page only (focus traversal stays within the visible page).
- Compiler: `Children::Tabs` in `lower/widgets.rs`; lowering in `lower/element.rs`:
  `ui::TabWidget::new(&tab).tab(<title>, <page>)…`; `current` as `Slot::Bound(Kind::Int)` with `@=`; handler
  `changed` → `on_changed`. Twin + fixture: extend `widgets.lps` or add `tabs.lps` with a Rust twin (rule R3).
- Delete `libs/lipos/src/navigation/tab_nav.rs` and its exports (no users: scout report).

## Assumptions
- **Claim:** `TabNavigator` has no users outside its own file in Lipos and Cellos. **Confidence:** high
  (rg 2026-12-11). **How to verify:** `rg TabNavigator ~/lipos /home/dmin/cellos --type rust`.
- **Claim:** exposing only the current page through `child()` is enough for focus traversal and dirty-handle
  collection (hidden pages' signals need no subscriptions while hidden). **Confidence:** medium. **How to verify:**
  test: a hidden page's signal change does not repaint; switching back shows the new value.

## Related Files
- Create: `libs/lipos/src/widgets/tab_widget.rs`, `tab_widget_tests.rs`,
  `tools/lipos-compiler/tests/fixtures/tabs.lps`, `tools/lipos-eject-tests/tests/twins/tabs_twin.rs`
- Modify: `libs/lipos/src/{widgets.rs,prelude.rs,lib.rs (__lps)}`, compiler `lower/{widgets.rs,widget_table.rs,
  element.rs,component_use.rs (missing_hint)}`, `codegen_tests.rs` (fixture list), docs (`lps-language.md` §6.2,
  `lps-syntax.md`, `slint-to-lipos.md`), `CHANGELOG.md`
- Delete: `libs/lipos/src/navigation/tab_nav.rs` (+ `navigation.rs` export)

## Implementation Steps
1. Rust widget with tests (click switches, keyboard, page state kept, hidden page not painted, damage).
2. Compiler: `Children::Tabs`, `Tab` validation, lowering, diagnostics tests (Tab outside TabWidget; non-Tab child).
3. Fixture `tabs.lps` + Rust twin; snapshot; eject test.
4. Remove `TabNavigator`; docs; spelling table; CHANGELOG.
5. Convert `examples/lps/app_settings.lps` pages from button row + `if` to `TabWidget`; re-record its frames after
   looking at them.

## Success Criteria
- [x] `tab_widget_tests`: click on tab 2 sets `current` = 1 and shows page 2; Right then End move focus/selection;
      Ctrl+Tab from a focused TextEdit inside switches; a TextEdit's text on page 1 survives switching away and back. — `widgets::tab_widget::tests` (5 tests)
- [x] Compiler tests: fixture snapshot; `Tab` outside `TabWidget` → one error naming `TabWidget`; a `Text`
      directly in `TabWidget` → one error. — `codegen_tests` fixture `tabs`; `tabs_tests::tabs_go_in_a_tab_widget_and_hold_a_title_and_a_page`
- [x] Twin test `tabs`: frames and state equal after a scripted click sequence. — `lipos-eject-tests` `tabs_twin`
- [x] Gate + deny; `rg TabNavigator` empty.

## Security Considerations
N/A.

## Risk Notes
- Dynamic tabs (`for` over a model) are a likely next request; the `Children::Tabs` design should not preclude a
  later `for` (keep tabs in a `Vec` built by the lowering).
- Rollback: revert; restores `TabNavigator`.

## Deviation Log
None.
- Decision: new `Node::unhandled_key` (default no-op) and Ctrl+Tab no longer moves focus; keys a focused
  widget leaves bubble to ancestors. Why: Ctrl+Tab from a field inside the widget. Impact: `Node` trait
  (additive), `app_focus.rs`. Revert: remove the method and the bubbling.
- Decision: the title row is its own focusable child node (slot 0), pages are slots 1..n (only the current
  filled), and Ctrl+Tab moves focus to the title row. Why: focus ring on the bar, valid focus paths.
- Surprise: a growing TabWidget passed its min height to the bar; fixed (bar gets min 0), unit test added.
