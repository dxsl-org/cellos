---
title: viUI hardening and standardization before the library split
status: proposed
created: 2026-12-10
---

# Plan: viUI hardening before the split

Owner request (2026-12-10): review and standardize viUI, then propose the steps before it becomes its own library.
Input: four independent reviews in [reports/](reports/), covering API, correctness, packaging and the `.vi` DSL.
All four concluded **not ready to publish**.

The architecture holds and needs no redesign. The `PixelTarget`/`TargetRenderer` contract, `no_std` +
`forbid(unsafe)`, the platform boundary enforced in CI, the clamping canvas and signal pruning all stay. The
problems are surface defects:
- user-visible bugs (focus, panics, overlay ordering, animations that never end);
- a public API that is too wide and inconsistent;
- a `.vi` DSL with no defined grammar;
- packaging not yet set up for crates.io.

A crates.io version cannot be deleted, so phases 01–05 must be done before the first publish.

## Phases
| # | Phase | Size | Depends | Status |
|---|---|---|---|---|
| 01 | [Correctness quick fixes](phase-01-correctness-quick-fixes.md): panics, animations, overlay, signals, clipping | S×10 | — | done 2026-12-10 |
| 02 | [Focus and tree traversal](phase-02-focus-and-traversal.md): `children()` on `ViNode`, one focus owner | L | 01 | pending |
| 03 | [Layout contract](phase-03-layout-contract.md): `INFINITY` = unbounded, measure/layout, scroll at paint | M | 02 | pending |
| 04 | [API surface](phase-04-api-surface.md): narrow and settle the 0.x public API, unify both adapters, rename to Lipos (`.lps`) | L | 02, 03 | pending |
| 05 | [`.vi` DSL](phase-05-vi-dsl.md): spec, typed AST + diagnostics, `::viui::__vi` ABI, widget table | L | 04 | pending |
| 06 | [Packaging and split](phase-06-packaging-and-split.md): one workspace, metadata, stable/MSRV CI, docs, licenses, then the split | M | 04, 05 | pending |

Order: 01 is independent and can start now. 02 and 03 touch the same containers, so they run in order. 04 renames
what 02 and 03 add, so it follows them. 05 needs 04's widget names. 06 needs a settled surface.

## Owner decisions (needed before phases 04–06)
- **D1 `Vi` prefix.** Drop it (`App`, `Node`, `Theme`, `Renderer`) or keep it (`ViApp` …). Recommendation: drop.
  The crate name already namespaces these, and the rename is mechanical.
- **D2 GPU skeleton and `gles2`.** Remove them before publishing. They are part of the app-tier matrix (Spec 23,
  ledger-bound), which then needs a `source_amendment`. Recommendation: remove.
- **D3 Two stacking systems.** Make `column!`/`row!` thin presets over `FlexBox` (recommended), or keep both.
- **D4 `.vi` and Rust.** A closed expression grammar plus an explicit escape (recommended), or "anything rustc
  accepts" as today.
- **D5 `#=` binding.** Remove it before 1.0 (recommended, S) or implement it (M).
- **D6 Licenses.** The MIT crates could become `MIT OR Apache-2.0`, like the compiler, or stay MIT.
  `viui-raster`/`viui-text` stay MPL-2.0 (D1 of plan 261209). Also confirm the copyright line "DXSL".
- **D7 Names and versions — DECIDED 2026-12-10.**
  - The library is renamed **Lipos** (from *liposome*, the lipid vesicle a cell sends out; it pairs with Cellos).
  - Crates: `lipos`, `lipos-raster`, `lipos-text`, `lipos-fonts`, `lipos-macros`, `lipos-compiler`, `lipos-build`,
    `lipos-winit`, `lipos-cellos`. All were free on crates.io on 2026-12-10. GitHub user `lipos` is taken, so the
    repo will be `dxsl-org/lipos` or `lipos-rs`.
  - The DSL file extension changes from `.vi` to **`.lps`**.
  - The rename is done once, in phase 04, together with D1.
  - All crates share one version, starting at 0.3.0.
  - The names are claimed on crates.io only after phases 01–05.

## Gates for every phase
- gui clippy for rv64 with `-D warnings`, plus gles2 while it still exists;
- host tests for viui, viui-cellos, compositor and activator; vi-compiler tests; viui-winit `--locked` tests;
- `scripts/check-viui-standalone.sh`;
- lanes `viui-managed-surface` and phase04 GUI;
- Tier 3 Chrome lane when compositor-visible code changes.

From phase 06: stable + MSRV, and `cargo publish --dry-run`.
