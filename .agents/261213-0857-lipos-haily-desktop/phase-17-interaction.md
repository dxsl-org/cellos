---
phase: 17
title: "Interaction: shortcuts, mnemonics, motion"
status: completed
priority: P2
effort: "4d"
dependencies: []
tier: medium
checkpoint: true
---

# Phase 17: Interaction: shortcuts, mnemonics, motion

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On a divergent edge case choose the smallest reversible option, log four lines, continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- Plan: [plan.md](./plan.md) · Gap: [scout-report.md](./scout-report.md) P1-10 · Evidence: [CoreScout](./research/CoreScout.md) §P1-10 · Brief: [phase-outline](./research/phase-outline.md) §17

## Overview
Window-level shortcut registry, `&`-mnemonics, focus-visible, configurable tooltip delay, anchor-following popovers, overlay enter/exit transitions. Checkpoint E (15–17).

## Key Insights
- Keys only reach the focus chain: `App::route_key` (`libs/lipos/src/app_focus.rs:141`).
- `MenuItem::shortcut` is a display label (`widgets/menu.rs:27,75`).
- Tooltip delay `pub(crate) const DELAY_MS: u32 = 500` (`widgets/tooltip.rs:19`).
- Focus ring: `Theme::focus_ring` (`theme.rs:145`), `Look::focus_ring` (`theme/look.rs:136`), damage reach `FOCUS_RING_REACH` (`look.rs:20`, used `app_runner.rs:710`).
- Popup flip exists (`popup.rs:18,37-39`), placement computed once.

## Requirements
- Functional: `App::shortcuts().add(KeyCombo, cb) -> ShortcutId`, `remove(id)`, per App (= per window); checked before focus routing; policy `ShortcutPolicy::{Always, UnlessTextFocused}` per combo for plain/Shift keys; `MenuItem::shortcut` parses into `KeyCombo` and registers while the menu bar is mounted. Mnemonics `&File` in Menu/MenuBar/Button (`&&` literal), Alt held shows underline, Alt+letter activates. Focus ring only after keyboard navigation (`Look`/RenderCtx query `focus_visible()`). `Tooltip::delay_ms` + theme token. Popovers re-anchor on scroll/relayout and re-flip. Overlay enter/exit fade+scale (phase 16 layers; fade-only via `push_opacity` if 16 not merged).
- Non-functional: registry lookup O(log n); no per-frame allocation.

## Architecture
- `shortcuts.rs`: `BTreeMap<KeyCombo, Vec<(ShortcutId, policy, Rc<dyn Fn()>)>>`; `route_key` consults it first, passes unhandled to focus chain. `KeyCombo::parse("Ctrl+Shift+K")` shared with menu label (single source; `Cmd` maps to Ctrl on non-mac via Platform hint).
- Mnemonic: `Label` text parse → (display, underline idx, char); App tracks `alt_down` + `last_input = Keyboard|Pointer` for both underline and focus-visible.
- Popover: anchor rect re-queried in layout pass (anchor NodePath); re-run `popup.rs` placement when anchor rect changes.
- Transitions: `Animated<f32>` per overlay entry; exit keeps node until animation ends.

## Assumptions
- **Claim:** `KeyCode`/`Modifiers` types exist in `event.rs` suitable for `KeyCombo`. **Confidence:** medium. **How to verify:** `rg -n "pub struct Modifiers|pub enum Key" libs/lipos/src/event.rs`.
- **Claim:** MenuBar exists as a separate widget. **Confidence:** medium. **How to verify:** `ls libs/lipos/src/widgets | rg menu`.
- **Claim:** overlay removal is immediate in `overlay.rs`. **Confidence:** medium. **How to verify:** read `libs/lipos/src/overlay.rs`.
- **Claim:** `Theme::tooltip_delay_ms` can be added as a default trait method (non-breaking). **Confidence:** high. **How to verify:** `theme.rs:36-163` defaults pattern.

## Related Code Files
- Create: `libs/lipos/src/shortcuts.rs`, `shortcuts_tests.rs`, `widgets/mnemonic.rs`
- Modify: `app_focus.rs`, `app_input.rs`, `widgets/menu.rs`, menu bar widget, `widgets/button.rs`, `widgets/tooltip.rs`, `theme.rs`, `theme/look.rs`, `app_runner.rs`, `popup.rs`, `widgets/popup_anchor.rs`, `overlay.rs`, `CHANGELOG.md`

## Implementation Steps
1. `KeyCombo` + parser; registry on App; hook in `route_key` with policy.
2. `MenuItem::shortcut` registration (label stays displayed).
3. Mnemonic parsing + Alt state + activation in Menu/MenuBar/Button.
4. Input-modality tracking → `focus_visible`; gate ring paint in Path B.
5. `Tooltip::delay_ms` + theme token, remove fixed const use.
6. Popover anchor tracking + re-flip.
7. Overlay enter/exit transitions.

## Todo List
- [x] Shortcut registry + menu binding (`shortcuts.rs`, `app_keys.rs`, MenuBar binds via `DirtyRect::shortcuts` + drop-guard handle)
- [x] Mnemonics (`widgets/mnemonic.rs`; Button, MenuBar, menu items; `Event::ModifiersChanged`)
- [x] Focus-visible (`InputCues`, `RenderCtx::focus_visible`)
- [x] Tooltip delay (`Tooltip::delay_ms`, `Theme::tooltip_delay_ms`)
- [x] Popover follows anchor (`Placed::following`, PopupAnchor shared anchor cell)
- [x] Overlay transitions (`app_motion.rs`, `Theme::overlay_transition_ms`)
- [x] Checkpoint E review (reviewer over 17 + interaction with 15/16; release soak, riscv build)
- [x] PR #20 (merged aeb8878; CI green on 3 OS), Cellos sync (gui c79ddc8)

## Success Criteria
- Tests: `shortcut_fires_before_focused_button`, `plain_key_shortcut_yields_to_focused_text_edit`, `menu_item_shortcut_activates_without_open_menu`, `removed_shortcut_no_longer_fires`, `shortcuts_scoped_per_app`.
- `alt_shows_mnemonic_underline` (golden), `alt_f_opens_file_menu`, `double_ampersand_renders_literal`.
- `focus_ring_hidden_after_click_shown_after_tab`.
- `tooltip_respects_custom_delay` (Harness clock), `popover_follows_anchor_on_scroll`, `popover_reflips_at_window_edge`, `overlay_exit_keeps_node_until_fade_done`.
- **Checkpoint E (15–17):** `cargo test --workspace` + `cargo test --release -p lipos -- --ignored soak_texture_ci`; examples `screencast`, `gallery` run; goldens PNG-reviewed; `cargo deny check`; riscv64 no_std build; hc-review of PRs 15–17.

## Risk Assessment
- Shortcut stealing text input (e.g. `/` in composer) → policy default `UnlessTextFocused` for unmodified keys. Focus-visible change alters goldens that tab first → re-bless after review.
- Rollback: revert PR; additive API (Tooltip const was crate-private).

## Security Considerations
None — local input only.

## Next Steps
Phase 21 exposes shortcuts/mnemonics as AccessKit keyboard shortcuts.

## Deviation Log
- Access keys activate through `Node::activate_mnemonic`, asked of the focus layer's nodes in tab order (after window shortcuts), not through the shortcut registry; the character the key also types is swallowed.
- Alt state comes from a new `Event::ModifiersChanged` (lipos-winit reports winit's `ModifiersChanged`).
- Underlines: shown while Alt is held in buttons and the menu bar; always in open menus (typing the letter there chooses the item).
- `RenderCtx` cull margin moved into a crate-private `FrameCues` (with focus/mnemonic visibility); public API unchanged.
- Overlay transitions default to 0 ms (`Theme::overlay_transition_ms`): on by default would make every frame captured right after opening an overlay (tests, goldens) show a half-faded overlay; designs/apps opt in. Exit keeps the node in a fading list (no input), its popup handle reports closed at once.
- `alt_shows_mnemonic_underline` is a frame-difference test, not a golden (goldens record first frames; the underline needs Alt held).
- Focus-visible re-blessed `lipos-designs/tests/designs.frames` step 3 (button press focuses without a ring) after PNG review; no other golden changed.
- Review (checkpoint E, reviewer): 0 blocker, 3 major, 5 medium, 4 minor — all fixed with tests: menu access key no longer types into the field (open menus take `Char`, consumed menu keys eat their char); fading menus release their bar at once (`Node::retired`); modal scrim damage covers the window during transitions; disabled items' shortcuts leave the key (`Shortcuts::add_when`); shortcuts wait behind a modal; pending layout makes `next_deadline` 0 (popover follows within one tick); shifted symbols (`Ctrl++`) match; fade progress stored (no underflow on theme change); `& ` literal; case-insensitive char eating; Unicode lowercase combos; CHANGELOG behaviour notes. Also: popup shadows kept during fades; MenuBar's focused-title highlight follows focus-visible.

## Evidence
- `interaction_tests` 22 (shortcut before focused button; plain key yields to text field; menu shortcut; removed; per app; Alt+F; Alt underline; Alt+letter clicks without typing; focus ring hidden after click/shown after Tab; tooltip custom delay; popover follows/reflips/next tick; overlay exit fade; access key in menu types nothing; Alt+Shift; disabled shortcut; behind modal; Ctrl++; fading menu releases bar; modal scrim; theme change mid-fade), `shortcuts` parse, `mnemonic` parse.
- Checkpoint E: `cargo test --release -p lipos --features image-decode --test texture_alloc -- --ignored soak_texture` ok (18 000 frames, 0 allocations); `cargo build -p lipos --no-default-features --target riscv64gc-unknown-none-elf` ok; screencast smoke ran in PR #18 CI on 3 OS; goldens: designs step 3 re-blessed after PNG review.

