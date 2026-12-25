---
title: "Lipos Look layer and design systems"
description: "Widgets keep state and events; a Look paints their chrome. Five design systems ship in lipos-designs."
status: in-progress
priority: P1
branch: main (dxsl-org/lipos) via PR
created: 2026-12-13
---

# Lipos Look layer and design systems

Owner choices (2026-12-13): 11 widgets (Button, TextEdit, Checkbox, Switch, Slider, ComboBox/Dropdown,
ScrollArea, RadioGroup, ProgressBar, SpinBox, TabBar); designs Fluent, Material 3, Cupertino, Lipos
(Linear-like house style for Cellos), Classic (old Win32, beveled, compact); apps pick a design, or call
`native_design()` to pick by OS.

| # | Phase | Status | Checkpoint |
|---|---|---|---|
| 1 | `theme::Look` (chrome painting, sizes) with `BasicLook` = today's pixels; `Design`, `App::set_design`; focus ring through the look | done | ✓ |
| 2 | `lipos-designs` crate: fluent, material, cupertino, lipos, classic (features), `native_design()` | done | |
| 3 | Gallery goldens per design, `designs` desktop example, docs, check.sh, deny, PR, Cellos sync | PR #3 open; Cellos lipos-sync pushed (Lipos design default); main after merge | ✓ |

## Key decisions
- One `Look` trait with default methods (the basic look); a design's theme returns itself as its look.
  SpinBox and ComboBox are TextEdit + Button composites and follow those looks; ComboBox's list and
  Dropdown's popup and the menu popup share the popup look.
- Sizes stay tokens (`Metrics`, `Shape`); the look adds the few sizes tokens lack (switch track,
  progress thickness).
- `Design::theme(palette)` gives light/dark themes; `App::set_design` follows the system palette (or
  `follow_palette`) with the system accent and contrast on top. `set_theme` still wins.
- One crate `lipos-designs` with a feature per design (no_std); Cellos and size-sensitive apps take one.

## Success evidence
- Phase 1: every existing `.frames` golden unchanged; new tests for `set_design` palette following.
- Phase 2: per-design unit tests (theme per palette, contrast of text on surfaces).
- Phase 3: `designs.frames` goldens reviewed as images (light + dark, idle/hover/pressed/focus/popup);
  `scripts/check.sh` + `cargo deny` green; Cellos GUI gate green after sync.

## Risks
- Look API churn: keep it to chrome + returned text colours; content (text, children) stays in widgets.
- Trade dress: Cupertino and Fluent are "inspired by"; no Apple/Microsoft assets or fonts bundled.

## Deviation log
- Added `App::follow_design` (design picker from UI code) and `ControlKind` (`Node::control_kind`,
  passed to `Look::focus_ring`) so a pill-shaped design rings buttons as pills and fields as boxes.
- `FOCUS_RING_REACH` (8 px): focus moves repaint that much around the old and new widget; before,
  a ring drawn outside its widget left remnants (test `moving_focus_repaints_all_of_a_ring…`).
- Single-line `TextEdit` grows to `Metrics::control_min_height` with centred text; `Dropdown` uses
  new `Metrics::field_height` / `field_pad_y` (defaults keep the basic look). Kiosk goldens
  re-recorded: its fields and drop-downs are now 48 px (reviewed).
- Fixed: a `follow_palette`/`follow_design` signal flipped by an event repainted only on the next
  event (seen live: half-dark window); the change is now taken after the events of the same tick.
- Evidence: `scripts/check.sh` OK (stable + 1.89), `cargo deny` OK, per-feature bare clippy clean,
  `designs.frames` recorded after reviewing all five sheets, live smoke of the `designs` example on
  WSLg (design picker + dark switch).
- Cellos default design: `lipos-cellos::design` (ManagedSurfaceApp sets LIPOS on apps without a
  design; chrome/files/terminal colours from `design::theme()`). A process-wide
  `theme::set_system_design` was tried and dropped: `lipos` forbids unsafe and core has no safe
  global for a trait object.
- The `designs` desktop example moved to lipos-winit so lipos-designs has no desktop dev-dependency
  (Cellos's no_std gui workspace takes it).
