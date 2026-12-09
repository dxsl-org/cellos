# Phase 02: Focus and tree traversal

## Context Links
- [plan.md](plan.md) · [review-correctness](reports/review-correctness.md) High §Keyboard focus, §Focus traversal

## Overview
Give viUI one focus model. Today keyboard input reaches the wrong field, Tab and Enter do not reach widgets inside ScrollArea, Card or VirtualListView, and `TextEdit::on_submit` never fires.

## Key Insights
- The root cause is that every container hand-writes four recursive walks: events, `collect_focusable_bounds`, `activate_at` and `collect_dirty_handles`. Most containers skip some of them.
- `activate_at` matches a `Rect` exactly, which breaks for widgets with equal or stale bounds.

## Requirements
- `ViNode::children()` / `children_mut()` (default: none). The four walks are implemented once, generically, in `node.rs`; containers keep only layout and paint.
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
- [ ] `children()` + generic walks
- [ ] focus owner + routing
- [ ] TextEdit port
- [ ] modal focus trap + Escape
- [ ] tests

## Success Criteria
Each review repro passes, the existing host tests pass, and the robot-dashboard/viui-demo lanes still work.

## Risk Assessment
- Medium-high: this changes the event contract.
- Widgets that relied on receiving every key event change behaviour. Mitigation: list them by grepping `Event::KeyPress`/`Char` in `node_widgets`, and test each one.

## Security Considerations
None beyond input routing: keys must not reach a widget that is not focused, for example a hidden password field.

## Next Steps
Phase 03 adds layout-only changes on top of the shared tree walk.
