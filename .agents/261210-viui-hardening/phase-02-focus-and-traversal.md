# Phase 02: Focus and tree traversal

## Context Links
- [plan.md](plan.md) · [review-correctness](reports/review-correctness.md) High §Keyboard focus, §Focus traversal

## Overview
Give viUI one focus model. Today keyboard input reaches the wrong field, Tab and Enter do not reach widgets inside ScrollArea, Card or VirtualListView, and `TextEdit::on_submit` never fires.

## Key Insights
- The root cause is that every container hand-writes four recursive walks: events, `collect_focusable_bounds`, `activate_at` and `collect_dirty_handles`. Most containers skip some of them.
- `activate_at` matches a `Rect` exactly, which breaks for widgets with equal or stale bounds.

## Requirements
- `ViNode::child_count()` / `child(i)` / `child_mut(i)` (default: none; a slot may be empty, so hidden tabs and unbound list slots keep stable indices). The four walks are implemented once, generically, in `node.rs`; containers keep only layout and paint.
- `ViApp` owns the focus, identified by a tree path (child indices) rather than a `Rect`:
  - `Event::Focus`/`Blur` are sent on every change;
  - `KeyPress`/`Char` go only to the focused node;
  - Enter goes to the focused node first, then falls back to `activate`;
  - a click focuses the widget under the pointer;
  - Tab moves through the same model.
- `TextEdit` uses `Focus`/`Blur` and keeps no private focused state.
- A modal overlay traps focus, and Escape pops it.

## Architecture
```mermaid
flowchart LR
  ev[Event] --> app[ViApp]
  app -->|pointer| hit[hit-test path]
  app -->|key/char| foc[focused path]
  hit --> focus[focus owner]
  foc --> node[node.event]
```

## Related Code Files
`gui/libs/viui/src/{node.rs,app_runner.rs,node_widgets/*.rs (every container),navigation/*}`, `gui/libs/viui-cellos/src/managed_surface.rs`

## Implementation Steps
1. Add `children()` and move the generic walks into `node.rs`; delete the per-container copies.
2. Add the focus owner, routing and Focus/Blur.
3. Port `TextEdit` and any other widget that kept its own focus.
4. Write tests from the review repros (two TextEdits, Tab into a ScrollArea/Card, `on_submit`), then run the gates.

## Todo List
- [x] `children()` + generic walks
- [x] focus owner + routing
- [x] TextEdit port
- [x] modal focus trap + Escape
- [x] tests

## Success Criteria
Each review repro passes, the existing host tests pass, and the robot-dashboard/viui-demo lanes still work.

## Risk Assessment
- Medium-high: this changes the event contract.
- Widgets that relied on receiving every key event change behaviour. Mitigation: list them by grepping `Event::KeyPress`/`Char` in `node_widgets`, and test each one.

## Security Considerations
None beyond input routing: keys must not reach a widget that is not focused, for example a hidden password field.

## Next Steps
Phase 03 adds layout-only changes on top of the shared tree walk.

## Results (2026-12-10)
- **`ViNode` API:**
  - `collect_focusable_bounds` and `activate_at` are gone.
  - `collect_dirty_handles` now covers the node's own signals only.
  - New `child_count`/`child`/`child_mut`, implemented by:
    - Column, Row, FlexBox;
    - Card, ScrollArea, TouchArea;
    - VirtualListView (one slot per row slot, filled while bound);
    - StackNavigator (current, prev);
    - TabNavigator (one slot per tab; only the active one is filled).
- **`tree.rs`:** `node_at_mut`, `subscribe_tree`, `focusables` (pre-order) and `focusable_at` (innermost, topmost; a node's bounds limit its subtree).
- **`app_focus.rs`** (`ViApp` child module):
  - focus is one `(Layer, NodePath)`; the layer is the topmost blocking overlay, else the root;
  - `Focus`/`Blur` are sent on every change;
  - `KeyPress`/`KeyRelease`/`Char` go to the focused node only, and software key repeat goes the same way;
  - Enter the focused node does not consume → `activate()`; Escape it does not consume → pops the top overlay;
  - a press focuses before dispatch, and presses inside a non-blocking popup leave focus alone;
  - focus is re-checked after each layout, and root focus is saved while a modal holds it and restored afterwards.
- **`TextEdit`:** a click only moves the caret; `focused` mirrors Focus/Blur and still guards keys for callers that hand keys to a subtree.
- **Tests** (`app_focus_tests.rs`):
  - `typing_reaches_only_the_field_that_was_clicked_last`
  - `keys_reach_no_field_while_nothing_is_focused`
  - `tab_and_enter_reach_buttons_inside_cards_and_scroll_areas`
  - `enter_in_a_field_submits_it`
  - `a_modal_traps_focus_and_escape_restores_the_field_behind_it`
  - `tab_and_enter_reach_rows_of_a_virtual_list`
- **Probe tests updated for the new contract:** the generic event-cost tests now use `MouseMove`, and the key-repeat test focuses the probe first.
- **Checks:**
  - clippy, gui workspace rv64 with `-D warnings`: clean;
  - clippy `-p viui --features gles2`: clean;
  - doom, tetris-c, tetris-lua: build;
  - host tests:

    | crate | passed | ignored |
    |---|---|---|
    | viui | 123 | 2 |
    | viui-cellos | 8 | 0 |
    | viui-raster | 9 | 0 |
    | viui-text | 8 | 0 |
    | compositor | 90 | 0 |
    | activator | 12 | 0 |

  - viui-winit tests: pass; Windows and macOS cross checks: build;
  - vi-compiler tests: pass;
  - standalone script: OK.
- Lanes:
  - `viui-managed-surface` passes (click on Cellos).
  - phase04 GUI passes all 268 checks.
  - Xvfb desktop counter: two clicks give `Count: 2`, and the focus ring is on the clicked button.
