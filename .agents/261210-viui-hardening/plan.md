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
| 02 | [Focus and tree traversal](phase-02-focus-and-traversal.md): `children()` on `ViNode`, one focus owner | L | 01 | done 2026-12-10 |
| 03 | [Layout contract](phase-03-layout-contract.md): `INFINITY` = unbounded, measure/layout, in-place scroll layout | M | 02 | done 2026-12-10 |
| 04 | [API surface](phase-04-api-surface.md): narrow and settle the 0.x public API, unify both adapters, rename to Lipos (`.lps`) | L | 02, 03 | done 2026-12-10 |
| 05 | [`.lps` DSL](phase-05-vi-dsl.md): spec, typed AST + diagnostics, `::lipos::__lps` ABI, widget table | L | 04 | done 2026-12-10 |
| 06 | [Packaging and split](phase-06-packaging-and-split.md): one workspace, metadata, stable/MSRV CI, docs, licenses, then the split | M | 04, 05 | steps 1–6 done 2026-12-10; split awaits owner |

Order: 01 is independent and can start now. 02 and 03 touch the same containers, so they run in order. 04 renames
what 02 and 03 add, so it follows them. 05 needs 04's widget names. 06 needs a settled surface.

## Owner decisions (needed before phases 04–06)
- **D1–D6 — DECIDED 2026-12-10 (owner: follow the recommendations).**
  - **D1:** drop the `Vi` prefix (`App`, `Node`, `Theme`, `Renderer`, …), in the same pass as the Lipos rename.
  - **D2:** remove the GPU skeleton and `gles2` before publishing; Spec 23 needs a ledger `source_amendment` first.
  - **D3:** `column!`/`row!` become thin presets over `FlexBox`.
  - **D4:** a closed `.lps` expression grammar plus an explicit Rust escape.
  - **D5:** remove `#=` before 1.0.
  - **D6:** relicense the MIT crates (`lipos`, `lipos-macros`, `lipos-winit`, `lipos-cellos`) as `MIT OR Apache-2.0`,
    to match the compiler. `lipos-raster`/`lipos-text` stay MPL-2.0 and the fonts stay OFL-1.1. Copyright line:
    "DXSL".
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
