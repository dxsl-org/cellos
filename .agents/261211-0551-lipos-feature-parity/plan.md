---
title: Lipos feature parity (Slint feature set, Lipos syntax) before 0.3.0
status: proposed
created: 2026-12-11
---

# Plan: Lipos feature parity before the first publish

Owner decision (2026-12-11), option C narrowed:
- Lipos keeps its own `.lps` syntax: no Slint aliases, no `.slint` reader, no converter.
- Target: the features a typical Slint app uses (groups 1–3 of the gap analysis), designed the Lipos way.
- AI support: a syntax reference, a Slint → Lipos table (unsupported features listed), tested examples, and
  diagnostics that recognise Slint spellings and name the Lipos form. Developers port `.slint` files by asking an AI.
- 0.3.0 is published only after groups 1–3. Group 4 widgets and the GPU backend follow 0.3.0.

Gap analysis and options: this session's review; see [scout-report.md](scout-report.md).

## Where the work happens
Source of truth: `github.com/dxsl-org/lipos` (split 2026-12-10, phase 06 of 261210-viui-hardening). Cellos keeps
its `gui/` copies untouched until it switches to the published crates (261210 phase 06 step 10). Paths below are
repository-relative to dxsl-org/lipos. Gate for every phase: `scripts/check.sh` (stable + MSRV, publish dry-run).

## Phases
| # | Phase | Size | Depends | Status |
|---|---|---|---|---|
| 00 | [One API, two ways to write it](phase-00-one-api-two-ways.md) | M | — | done |
| 01 | [Language: ids, callbacks, functions](phase-01-ids-callbacks-functions.md) | L | 00 | done |
| 02 | [Language: struct/enum, import, `@children`-style slots](phase-02-types-imports-slots.md) | L | 01 | done |
| 03 | [Dynamic models: `for` and `ListView` delegates](phase-03-dynamic-models.md) | L | 02 | done |
| 04 | [Canvas v2 (GPU-ready) and common visual properties](phase-04-canvas-v2-visual-properties.md) | L | 01 | done |
| 05 | [Text styling](phase-05-text-styling.md) | M | 04 | done |
| 06 | [Text input and keyboard](phase-06-text-input-keyboard.md) | L | 01, 05 | done |
| 07 | [Time: `Timer`, `animate`, `states`](phase-07-timer-animate-states.md) | M | 01, 04 | done |
| 08 | [AI support kit](phase-08-ai-support-kit.md) | M | runs alongside, closes after 07 | done |
| 09 | [Dogfooding: port the owner's Slint apps, demo apps](phase-09-dogfooding.md) | L | 00–08 (starts after 03) | done (demos; owner app ports wait for the owner's list) |
| 10 | [Release 0.3.0](phase-10-release.md) | S | 09 | blocked by [desktop readiness](../261211-1059-lipos-desktop-readiness/plan.md) phases 01–04 |

Order: 00 first (the rules every later phase follows). 01 next (ids and callbacks are what every later
feature binds to). 02→03 and 04→05 can run in parallel after 01. 06 and 07 need 01 and the new Canvas.
08 is updated by every phase and closed before 09. 09 starts with the 7GUIs demos and the smallest owner app
as soon as 03 lands, runs alongside 04–08, and closes after them; 10 only after 09's findings are closed.

## Owner decisions
- **D1 Syntax ownership — DECIDED:** own syntax, no Slint aliases or reader (2026-12-11).
- **D2 Publish timing — DECIDED:** groups 1–3, then 0.3.0 (2026-12-11).
- **D3 GPU — DECIDED 2026-12-11:** a GPU renderer is wanted as an optional backend. The 261210 D2 decision
  removed only the unfinished GPU *skeleton* (stub `gles2`, fixed-size `GpuRenderer`) so it would not become a
  public promise; it did not reject GPU rendering. This plan makes the public `Canvas` GPU-ready before 0.3.0
  (phase 04); the backend itself (`lipos-wgpu`, desktop, std) is a follow-up plan after 0.3.0.
- **D4 Syntax per phase — OPEN:** each language phase proposes concrete syntax in its spec delta; the owner
  approves it before implementation (one review per phase, not per feature).
- **D5 One API, two ways — DECIDED 2026-12-11 (revised the same day after a survey of Floem, iced, Xilem,
  GPUI):** `.lps` and Rust are two ways to write one API on one runtime (retained tree, `Signal`s, no Elm
  layer). Rust has one name per widget, the type (`Button::new`), as Floem settled on; "quick" comes from
  `column!`/`row!`, required-only constructors and `lipos_winit::run`, not from a second set of free functions.
  `.lps` element name = Rust type name. Rules R1–R7 in phase 00; every later phase follows R2.
- **D6 Validate before release — DECIDED 2026-12-11:** the API is settled, implemented, then validated by
  porting the owner's Slint apps and writing demo apps (phase 09) before 0.3.0 is published. Survey-driven
  additions agreed the same day: shaping-ready `TextRun` and thread-safe image data (04), font fallback (05),
  IME caret reporting (06), `App::channel` for work on other threads (07), `lipos::testing` (00).

## Out of scope (after 0.3.0)
Group 4 widgets (`Switch`, `SpinBox`, `TabWidget`, `GridLayout`, PNG decode). A follow-up "desktop readiness"
plan: accessibility (AccessKit), full shaping (`harfrust`/`rustybuzz`) and bidi, the GPU backend crate,
LSP and live preview, inspector, translations. Bindings for other languages are not planned.

## Gates for every phase
- `scripts/check.sh`: fmt; clippy `-D warnings` host + riscv64; tests and doctests; rustdoc `-D warnings`;
  `cargo publish --dry-run --workspace`; tests and `no_std` build on 1.88.
- Pixel tests (`lipos-eject-tests` frames, widget frame tests) for every visual change.
- `docs/lps-language.md` and the AI kit (phase 08) updated in the same change as the feature.
