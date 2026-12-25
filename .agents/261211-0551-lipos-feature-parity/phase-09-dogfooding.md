# Phase 09: Dogfooding — port the owner's Slint apps, build demo apps (checkpoint)

## Context Links
- [plan.md](plan.md) D6 · [phase-08](phase-08-ai-support-kit.md) (porting kit) ·
  [phase-10](phase-10-release.md) (release gate)

## Overview
Before 0.3.0 is published, use the finished API on real programs: rewrite the owner's existing Slint apps in
Lipos, and write a set of demo apps that exercise every feature. Every gap or friction found is fixed (or
recorded as an explicit non-goal) before release; API changes are still free because nothing is published.

## Key Insights
- Feature lists and unit tests show that each feature works; only real apps show whether they compose: state
  across components, lists of records, forms, background work, long-running use.
- The owner's Slint apps are the most honest benchmark for "a typical Slint app ports to Lipos".
- Porting with an AI agent and the phase-08 kit tests the kit at the same time.

## Requirements
- **Owner app inventory:** the list of the owner's Slint apps (repository, size, platform, features used) —
  to be provided by the owner; no `.slint` sources were found on this machine (2026-12-11).
- **Ports:** each owner app rewritten in Lipos (`.lps` + Rust), feature-equivalent, run on the desktop
  (`lipos-winit`); apps meant for devices also run on a `no_std` target or on Cellos where applicable.
- **Demo apps** (in `examples/` of dxsl-org/lipos, CI-built and frame-tested):
  1. Counter/temperature/timer — the 7GUIs basics (also a known cross-library benchmark);
  2. CRUD list with filter (7GUIs) — models, ids, callbacks, forms;
  3. Flight booker and circle drawer (7GUIs) — validation, undo, `Drawing`;
  4. QR or image generator — text input with IME, work on a background thread through `App::channel`,
     image from bytes (the scenario of the 2026 Rust GUI survey);
  5. Settings app — pages switched by `if` (no `TabWidget` before 0.3.0), styled text, `states`, `animate`,
     theme switch;
  6. Embedded dashboard — `no_std` target, charts, timers, partial repaint, memory budget;
  7. Chat or notes app — long dynamic list, multiline editing, clipboard, CJK through a registered fallback font.
- **Findings log:** every friction point recorded with its resolution (API change, doc/diagnostic change,
  or out-of-scope with reason).
- **Measurements:** binary size, RAM, frame time and idle CPU for the dashboard on its target and for one
  desktop app; recorded as the 0.3.0 baseline.

## Architecture
- Owner apps live in their own repositories and depend on dxsl-org/lipos through a git or path dependency
  during the phase; demo apps live in `examples/` and use `lipos::testing` (phase 00 R7) for frame tests.
- Each port is done first with an AI agent using only the phase-08 kit, then reviewed by hand; the number of
  compiler round trips and the constructs the agent got wrong are recorded.

## Related Code Files
- `examples/*` (new), `docs/slint-to-lipos.md`, `docs/lps-syntax.md`
- Any crate where findings require changes
- Owner app repositories (outside this repo)

## Implementation Steps
1. Owner provides the app inventory; agree on the order (smallest first).
2. Demo apps 1–3 (7GUIs) — quick feedback on the core API.
3. Port the owner apps one by one; fix findings in lipos as they appear.
4. Demo apps 4–7.
5. Measurements; findings log closed; API review input for phase 10.

## Todo List
- [ ] owner app inventory (owner answer `apps: demos_only`: waits for the owner's list)
- [x] 7GUIs demos (all seven, Cells included)
- [ ] owner app ports (waits for the owner)
- [x] demos 4–7 (image generator, settings, dashboard, notes)
- [x] measurements + findings log ([report](reports/dogfooding-findings.md); open items are additive)

## Success Criteria
- Every owner app runs in Lipos with its features; differences are listed and accepted by the owner.
- All demo apps build and pass frame tests in CI on stable and the MSRV.
- The findings log has no open item marked "API change needed".
- Checkpoint: `scripts/check.sh` green after the last fix.

## Risk Assessment
- High schedule risk: real apps can uncover missing features late. Mitigation: start with the 7GUIs demos and
  the smallest owner app as soon as phases 00–03 land, in parallel with phases 04–07, instead of waiting.
- An owner app may depend on Slint features out of scope (accessibility, translations, GPU-only effects):
  recorded and decided per case (port without, or move the feature before 0.3.0).

## Security Considerations
Owner app code stays in the owner's repositories; only demo apps are published.

## Next Steps
Phase 10 releases 0.3.0 with the findings applied.
