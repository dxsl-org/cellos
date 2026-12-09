# Plan: viUI unified API (Rust builder · `.vi` → builder · direct drawing)

Owner request (2026-12-08):
- viUI offers three ways on one API:
  1. a Rust UI builder;
  2. a `.vi` file compiled to code of way 1;
  3. direct drawing for apps that want full control.
- Elm and v1 go; retained must not be slower than iced.

Scout: [scout-report.md](scout-report.md). Research: `.agents/reports/research-261208-1738-viui-standalone-cross-platform.md`.

## Scope
- **In scope:**
  - remove Elm and v1;
  - retained hot paths with a host micro-benchmark;
  - the builder API and a `canvas()` node;
  - codegen that emits builder code, with `--emit rust`.
- **Out of scope (next plan, after this one):**
  - splitting viUI out of Cellos (`PixelTarget`, `viui-cellos`, `viui-winit`);
  - moving way 3b (`surface::*` on `ViSurface`) onto `PixelTarget`.

## Phases

| # | Phase | Deliverable | Checkpoint | Status |
|---|---|---|---|---|
| 01 | [Remove Elm and v1](phase-01-remove-elm-v1.md) | v2 is the only widget system | — | done |
| 02 | [Retained hot paths](phase-02-retained-hot-paths.md) | value changes skip relayout; host bench numbers | **true** (slice A) | done: lanes green 2026-12-08 |
| 03 | [Rust builder + canvas node](phase-03-rust-builder-canvas.md) | way 1 and way 3a on `viui::prelude` | — | done |
| 04 | [`.vi` compiles to builder](phase-04-vi-to-builder.md) | way 2 emits readable builder code; `--emit rust`; vi-compiler tests in CI | **true** (slice B) | done: lanes green 2026-12-09 |
| 05 | [`rich_text` + `markdown` on v2](phase-05-rich-text-markdown-v2.md) | `rich_text()`/`markdown()` builder widgets, `.vi` `RichText`/`Markdown` | **true** (slice C) | done: lane green 2026-12-09 |

Dependencies: 01 → 02 → 03 → 04 → 05. Phase 02 touches `app_runner` and `node_widgets`; 03 builds on the widget
signatures that 02 settles. 05 is written only once the architecture is complete (after the 04 checkpoint).

## Unified model
```mermaid
flowchart LR
  vi[".vi"] -- "vi-compiler (04)" --> b["way 1: builder (03)"]
  b --> core["ViNode + Signal + ViCanvas + theme"]
  c3a["way 3a: canvas() node (03)"] --> core
  c3b["way 3b: app owns the surface, surface::*"] --> cv["ViCanvas + theme"]
  core --> cv
```

## Decisions
- D1: drop Elm and the whole v1 stack. Rationale: no users, a parallel widget system, and `run_app` is tied to `sys_recv`.
- D2 (owner, 2026-12-08): `markdown` and `rich_text` move to v2. Phase 01 deletes the v1 files with the rest of v1
  and records the last commit that has them. Phase 05 rewrites them on `ViNode` + builder + `.vi` after the
  architecture is finished, reusing the pure parsing code from that commit.
- D3: codegen output is public-API builder code only; eject is one-way (as Slint does).
- D4: the core crate keeps the name `viui` (codegen and consumers address `viui::`).

## Assumptions (unverified)
- A1: `robot-dashboard` and `viui-demo` are the only `ViNode` users; check again with grep at 01 start.
- A2: the 30 ms per-frame budget of the Cellos compositor is the performance target. Phase 02 sets the numbers from
  the bench rather than from this guess.

## Verification at checkpoints
- Slice A (02):
  - `cargo test --manifest-path gui/Cargo.toml -p viui -p service-compositor -p service-activator --target x86_64-unknown-linux-gnu`;
  - clippy for the gui workspace on rv64;
  - lane `viui-managed-surface`;
  - Tier 3 Chrome x86.
- Slice B (04): the same, plus `vi-compiler` tests, `viui-demo` building from `.vi`, and an independent review.
