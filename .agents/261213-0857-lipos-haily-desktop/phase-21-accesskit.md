---
phase: 21
title: "AccessKit"
status: in-progress
priority: P3
effort: "6d"
dependencies: [6, 11]
tier: thinking
checkpoint: true
---

# Phase 21: AccessKit

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On a divergent edge case choose the smallest reversible option, log four lines, continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- Plan: [plan.md](./plan.md) · Gap: [scout-report.md](./scout-report.md) P2-14 · Evidence: [CoreScout](./research/CoreScout.md) §P2-14 · Brief: [phase-outline](./research/phase-outline.md) §21
- Depends on [phase-06](./phase-06-readonly-selection.md) (selectable text), [phase-11](./phase-11-message-list.md) (keyed rows)

## Overview
Screen-reader support: core accessibility description per node with stable ids, incremental tree updates, `accesskit_winit` adapter per window, actions routed back. Checkpoint.

## Key Insights
- No accessibility API on `Node` and no accesskit dep (CoreScout §P2-14; `libs/lipos/src/node.rs`).
- Nodes addressed by `NodePath` slot indices (`tree.rs`); unstable under list slot rebinding ⇒ ids must derive from keys (phase 11 `KeyedProvider::key`).
- Core is no_std + forbid(unsafe); accesskit no_std support unknown ⇒ own no_std struct in core, conversion in host.
- Walk helpers to mirror: `node::event_children` (`node.rs:209`), `tree::focusable_at` (`tree.rs:88`).

## Requirements
- Functional: `Node::accessibility(&self, &mut AccessNode)` default no-op (role None ⇒ transparent, children hoisted); `AccessNode{role, label, value, description, states (focused, checked, disabled, expanded, selected), actions (Focus, Click, SetValue, ScrollIntoView), bounds}`; `Node::access_key() -> Option<u64>` default None. Stable id = hash(parent id, access_key or child order). Tree diff on dirty nodes only. Host: `accesskit_winit::Adapter` per window; actions → core `Event::Access(AccessAction)` (non_exhaustive event) routed to node by id.
- Coverage: Button, Checkbox, Switch, TextEdit (value, selection), Text/RichText/Markdown (label = plain text), MessageList rows (role ListItem, key = message key), Menu/MenuItem, Dialog (role Dialog, modal).
- Non-functional: zero cost when no AT connected (adapter activation-gated: build tree lazily on first request); no_std core.

## Architecture
- `access.rs` (core): `AccessNode`, `AccessRole` (`#[non_exhaustive]`), `AccessTree{nodes: BTreeMap<u64, AccessNode + children>}`, `App::access_update() -> Option<AccessUpdate>` (changed nodes + focus) computed from dirty set during tick; full build on activation.
- `lipos-winit/src/access.rs`: converts `AccessUpdate` → `accesskit::TreeUpdate`; `ActivationHandler`/`ActionHandler` bridge via event loop proxy (phase-12 Host user event).
- Text: Markdown exposes per-block nodes (role Paragraph/Heading level/ListItem/Code) for navigation.

## Assumptions
- **Claim:** `accesskit_winit` version compatible with winit 0.30 exists and passes `cargo deny`. **Confidence:** medium. **How to verify:** crates.io `accesskit_winit` deps; `cargo deny check`.
- **Claim:** accesskit core is not usable no_std (hence own struct). **Confidence:** medium. **How to verify:** registry `accesskit/Cargo.toml` features; if no_std works, still keep own struct (Cellos dep minimisation) and log.
- **Claim:** phase 9 exposes a dirty-node set reusable for incremental updates. **Confidence:** medium. **How to verify:** phase-09 file / merged `app_runner.rs`.
- **Claim:** phase 12 Host has a user-event channel for action delivery. **Confidence:** medium. **How to verify:** phase-12 file.

## Related Code Files
- Create: `libs/lipos/src/access.rs`, `access_tests.rs`, `libs/lipos-winit/src/access.rs`, `libs/lipos-winit/examples/a11y.rs`
- Modify: `libs/lipos/src/node.rs`, `tree.rs`, `event.rs`, `app_runner.rs`, widgets (`button`, `checkbox`, `switch`, `text_edit`, `plain_text`, `rich_text`, `markdown/*`, `message_list`, `menu`, `dialog`), `libs/lipos-winit/src/embedded.rs`, `libs/lipos-winit/Cargo.toml` (feature `accesskit`, default on), `deny.toml`, `CHANGELOG.md`

## Implementation Steps
1. Core types + `Node::accessibility`/`access_key` defaults; stable id derivation.
2. Full tree build + incremental diff from dirty nodes; focus tracking.
3. `Event::Access` routing (focus, click, set value, scroll into view).
4. Widget coverage list above.
5. Host adapter per window, activation gating, action bridge.
6. `examples/a11y.rs` chat sample; manual NVDA (Windows), VoiceOver (macOS), Orca (Linux) runs recorded in `docs/platform-matrix.md`.

## Todo List
- [x] Core types + ids (`lipos::access`, ids from parent + slot or parent-given key)
- [x] Incremental tree (rebuild after a rendered frame / focus move, send only differing nodes)
- [x] Action routing (Focus, Click → event then `activate`, SetValue, ScrollIntoView via `Node::reveal`)
- [x] Widget coverage (Button, Checkbox, Switch, TextEdit, Text, RichText, Markdown blocks, MessageList rows, Menu items, Dialog)
- [x] Host adapter (`accesskit_winit` direct handlers, inbox + wake, feature `accesskit` default)
- [x] Example `a11y` + automated AT-SPI screen-reader check (Linux X11 + Wayland CI)
- [ ] Manual NVDA/Narrator (Windows), VoiceOver (macOS), Orca (Linux) runs recorded in docs/platform-matrix.md
- [x] PR (CI), Cellos sync — PR #24 merged (fbe0ed2)

## Success Criteria
- `cargo test -p lipos access`: `access_tree_snapshot_sample_ui` (text snapshot of roles/labels), `message_row_id_stable_across_scroll` (scroll MessageList 1 000 rows, same key ⇒ same id), `only_dirty_nodes_in_update`, `access_click_activates_button`, `access_set_value_updates_text_edit`, `no_tree_built_until_activation`.
- `cargo test -p lipos-winit access_update_converts_roles`.
- Bench: `app_runner_bench` frame cost with AT inactive unchanged ±2 %.
- **Checkpoint:** `cargo test --workspace`, riscv64 no_std build, `cargo deny check`, smoke on 4 targets with `accesskit` on; manual: NVDA/VoiceOver/Orca read latest chat message and button labels in `a11y` example; hc-review.

## Risk Assessment
- Incremental diff bugs → stale SR output; fallback full rebuild on mismatch (debug assert). Adding `Event` variant fine (`#[non_exhaustive]`, `event.rs:100-190`). New `Node` default methods non-breaking.
- Rollback: revert PR; core API additive; Cellos sync to drop new methods only if Cellos implemented them.

## Security Considerations
Accessibility tree exposes on-screen text to OS AT clients (expected). TextEdit password fields must set `protected` state and never expose value.

## Next Steps
Haily verifies chat screen reading; plan complete.

## Deviation Log
- Keys come from the parent: `Node::child_access(index, &mut AccessNode) -> Option<u64>` instead of `Node::access_key()` — MessageList rows are user nodes that do not know their key; the list does (it also makes plain rows ListItems).
- Incremental update = rebuild + diff against the last sent tree (only differing nodes sent), after frames that rendered or moved focus, not a dirty-node walk: simpler and exact; cost only while an AT is active (virtualised lists keep trees small). Zero cost when inactive (a bool per tick).
- Parts: widgets that draw several things themselves (menu items, dialog buttons, Markdown blocks) describe them as `AccessNode::parts`; requests carry `part: Option<usize>`.
- Focus/ScrollIntoView implied for every node (focus only where `is_focusable`); `AccessNode::focusable` is set by the app. Placeholder is its own field (AccessKit `placeholder`).
- TextEdit exposes value, not selection/text runs (AccessKit text runs are a follow-up of their own); SetValue replaces the whole text through the normal edit path.
- Bounds in window pixels (layout units × scale).
- Host windows are created hidden (and unmaximized: maximizing shows a window on Windows) and shown once attached and the adapter exists (AccessKit requires the adapter before first show); maximize applied after showing. Window name for readers lives in the core (`App::set_access_name`, root label, diffed like any node); Host sets the spec title (`window.title()` is empty on X11/Wayland).
- Reading order: `Node::access_order` (MessageList returns its top-to-bottom slot order; slots are recycled).
- deny.toml ignores RUSTSEC-2026-0370/0371/0372 (zvariant/zbus_names/zvariant_derive 5 unmaintained, via accesskit_unix's zbus 5; no accesskit release on zbus 6 yet).
- Added (not in plan): automated screen-reader check over AT-SPI (`scripts/a11y-atspi.sh` + probe): reads the chat, focuses the field, clicks Send, sees the new message — runs on Linux CI under X11 and Wayland.

- Review (reviewer): 0 blocker, 4 major, 7 minor — all fixed: (1) partial update before the adapter had a full tree could panic the platform adapter → `Access::live`, updates only after `serve` sent the full tree and no activation pending; (2) maximized Host windows failed to open on Windows (maximize shows) → hidden + unmaximized, maximize after show; (3) message rows read in recycled-slot order → `Node::access_order`; (4) actions reached nodes under a modal dialog → `access_action` refuses below a blocking overlay; minor: SetValue newlines in one-line fields → spaces like paste; ScrollIntoView on a part reveals the part's area; nested scrollers all offered; second `enable_accessibility` is a no-op; duplicate child keys tracked per parent; docs wording; window name change reaches readers (core root label). Files split (access_widget_tests.rs, access_convert.rs).

## Evidence
- `cargo test -p lipos --lib access`: 21 passed (snapshot, no_tree_built_until_activation, only_dirty_nodes_in_update, access_click_activates_button, access_set_value_updates_text_edit, message_row_id_stable_across_scroll, focus, dialog/menu parts, markdown blocks, scroll into view (area, Markdown block, nested), window-pixel bounds, placeholder, modal blocks requests, one-line SetValue, window name, duplicate keys, rows top-to-bottom after scrolling — the last mutation-checked: fails without `access_order`).
- `cargo test -p lipos-winit --lib`: access_update_converts_roles, incremental_updates_leave_the_tree_info_out, requests_become_lipos_actions.
- Local AT-SPI (`scripts/a11y-atspi.sh`): WSLg X11 and Wayland — all 10 checks ok; headless sway (as CI) — 9 ok, focus check skipped (no keyboard → window never active; readers see focus only in the active window).
- After the review fixes: `scripts/check.sh` OK (stable + 1.89, riscv no_std), clippy Windows/macOS targets clean, `--no-default-features` clean, `cargo deny` ok, `a11y --smoke` 13 nodes.
- app_runner_bench A/B (interleaved ×2, origin/main vs branch): within noise (e.g. S2 5000: 31303/32243 vs 31421/31953 µs).

- Windows UI Automation (what Narrator/NVDA read): `scripts/a11y-uia.ps1` passes on a Windows 11 desktop (tree, placeholder as help text, focus, Invoke Send) and runs in CI on `windows-latest`. Listening with Narrator/NVDA, VoiceOver and Orca still manual.
