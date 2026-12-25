---
title: "Lipos widget gap vs iced 0.14 and Slint"
description: "Add the widgets iced and Slint have and Lipos lacks, in Rust and .lipos, with the infrastructure they share"
status: in-progress
priority: P2
effort: 23d (one person)
branch: main (dxsl-org/lipos); Cellos re-syncs the vendored copy after each checkpoint
tags: [lipos, widgets, overlays, layout]
blockedBy: [owner testing of 0.3.0 (no publish until the owner says so)]
blocks: []
created: 2026-12-11
---

# Lipos widget gap

## Overview
Comparison of Lipos `a16c8b4` with iced 0.14 and Slint (latest docs): [scout-report.md](scout-report.md) has the
full matrix and the items left out on purpose (GPU shader, Elm-specific `lazy`/`keyed`, stock localised buttons,
gesture work). Twenty widgets are missing; they share three pieces of infrastructure Lipos also lacks: hover
state, anchored popup placement, and richer pointer events (secondary click, double click). Those come first.

Every phase adds a Rust type and the `.lipos` element of the same name, tests (unit + compiler + twin), and the
docs, in the same change. All changes are additive: nothing here has to land before 0.3.0 is published, and
0.3.0 is not published until the owner finishes testing.

## Phases
| Phase | Name | Status | Checkpoint |
|-------|------|--------|------------|
| 1 | [Pointer infrastructure: hover, secondary/double click, anchored popups, `PopupWindow`](phase-01-pointer-and-popup-infrastructure.md) | done | ✓ |
| 2 | [Inputs: Switch, RadioGroup, SpinBox, Slider range/orientation, Spinner](phase-02-inputs.md) | done | ✓ |
| 3 | [Overlays: Tooltip, ContextMenuArea + Menu, MenuBar](phase-03-tooltip-and-menus.md) | done | ✓ |
| 4 | [Layout: Grid, Stack, GroupBox, Splitter](phase-04-layout.md) | done | ✓ |
| 5 | [Data: TableView, searchable ComboBox](phase-05-table-and-combobox.md) | done | ✓ |
| 6 | [Pickers: DatePicker, TimePicker](phase-06-date-time-pickers.md) | done | ✓ |
| 7 | [Media: image decoding, SVG, QR code (optional features)](phase-07-media-features.md) | done | ✓ |

## Dependencies
```text
01 ──► 03 (tooltip needs hover + placement; menus need secondary click + placement)
01 ──► 05 (combo box popup), 06 (picker popups)
04 ──► 06 (calendar uses Grid)
02, 04, 07 can start without 01 (separate files); 02 uses hover only for visuals, added when 01 lands.
```
Suggested order for one person: 01 → 02 → 03 → 04 → 05 → 06 → 07. Value-first if time is short: 01, 02, 03,
4 (Grid only), 5 (TableView only).

## Assumptions
- Slint element list taken from the reference index; only the pages named in the scout report were opened.
- iced list is 0.14.0 (docs.rs). Later iced versions may add widgets; re-check before phase 7.
- No Cellos app needs any of these widgets now; Cellos only re-syncs the vendored copy at checkpoints.

## Gates (every phase)
`~/lipos/scripts/check.sh` (stable + 1.88, riscv64 no_std, publish dry-run), `cargo deny check`, frame goldens
re-recorded only after looking at the frames, CI green on push. At checkpoints: sync into
`cellos/gui/libs/lipos*` and run the Cellos gui clippy (riscv64, x86_64) and host tests, watching binary sizes
(the 32 MB cell store limit).
