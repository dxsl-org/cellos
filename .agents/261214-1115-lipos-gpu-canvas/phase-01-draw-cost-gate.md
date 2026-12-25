---
phase: 1
title: "Draw-cost bench + go/no-go gate"
status: completed
priority: P2
effort: "1d"
dependencies: []
tier: thinking
checkpoint: true
---

# Phase 1: Draw-cost bench + go/no-go gate

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs.

## Context Links
- Plan: [plan.md](./plan.md) G7 · [scout-report.md](./scout-report.md) § Verification assets
- Earlier baseline: [../261211-2235-lipos-gpu-backend/phase-01-seams-and-baseline.md](../261211-2235-lipos-gpu-backend/phase-01-seams-and-baseline.md) § Evidence
- Lipos: `examples/src/bin/frame_bench.rs`, `libs/lipos/src/app_runner_bench_markdown.rs`, `libs/lipos/src/widgets/message_list_bench.rs`, `docs/canvas-gpu-mapping.md` § Decision gate

## Overview
- The earlier baseline measured paint-only cost of ≤ 1.8 ms per full 4K frame on dashboard, settings and table scenes.
- No text-heavy scene was measured, and text is where the CPU spends per-pixel work (`draw_run` blending).
- This phase adds a text-heavy chat scene to `frame_bench`, then records go or no-go.

## Key Insights
- `frame_bench` already times `Renderer::render` paint only (layout excluded) for full and focus repaints. Extend it rather than writing a new bench.
- App frames are driven by `tick`/`tick_with_dt` (`app_runner.rs:378,387`); there is no `App::frame`.
- Shared GitHub runners are noisy and unlike user machines, so CI numbers are informational only.

## Requirements
- **`frame_bench` scenes:**
  - `chat`: a MessageList with 200 Markdown messages (code blocks, lists, links, Vietnamese text, emoji);
  - `chat_scroll`: the same scene scrolled 40 px per frame through App, which uses `scroll_rect`, timed per tick.
  - Sizes 1920×1080 and 3840×2160, scales 1 and 2. Median and p95 over ≥ 100 frames after a warm-up.
- **Scene builders** are reusable by phase 6 (GPU timing): they live in a `lipos-examples` module, not `cfg(test)`.
- **Gate rule, recorded in the doc:**
  - **Go** if, on the local machine or a user-representative machine, chat full repaint at 4K scale 1 or 2 has p95 > 8 ms (half a 60 Hz budget, which leaves room for layout and present), or `chat_scroll` p95 > 8 ms.
  - **No-go** otherwise. Stop and ask the user, with the numbers.

## Architecture
- No product code change.
- CI gets a release `frame_bench` step on the three OSes that only logs numbers and never fails.

## Related Code Files
- Modify: `examples/src/bin/frame_bench.rs`, plus a new scene module in `examples/src/` (chat corpus); `.github/workflows/ci.yml` (log step); `docs/canvas-gpu-mapping.md` (gate table + verdict).

## Implementation Steps
1. Chat corpus + scene builder, reusing the phase-11 MessageList and the phase-8 Markdown widgets.
2. `chat` and `chat_scroll` timing in `frame_bench`.
3. Local runs: two interleaved runs, recording the machine and its load. Then the CI log step.
4. Record the table and verdict; on no-go, report and stop.

## Todo List
- [x] Chat scene builder (`examples/src/chat_bench.rs`)
- [x] chat + chat_scroll timing (`frame_bench --only chat`, p50/p95, `--png`)
- [x] Local numbers; CI informational step added (numbers on first PR run)
- [x] Gate record + verdict (quiet: no-go; under load: go). User chose: stop the GPU canvas; fix MessageList scroll repaint instead.

## Success Criteria
- `frame_bench` prints chat numbers for every size and scale locally and on CI.
- The verdict is written into `canvas-gpu-mapping.md` with the raw numbers.
- `scripts/check.sh` is OK.
- **Checkpoint:** if the verdict is no-go, the user decides whether to continue.

## Assumptions
- **Claim:** the local i7-14700/WSL2 machine is representative enough for the verdict.
  - **Confidence:** medium.
  - **How to verify:** state the machine in the verdict; the user may supply another.

## Risk Assessment
- **Risk:** no-go while the user still wants the GPU canvas, for example for battery or for big screens.
  - **Mitigation:** the verdict is advisory.
- **Rollback:** revert. This phase only touches the bench.

## Security Considerations
- None.

## Next Steps
- On go (or a user override), phase 2.

## Deviation Log
- **Decision:** scenes `chat` (full) and scroll in one table; `chat_scroll` is the scroll column, not a separate scene. Bundled-font scenes keep their table, now with p95.
- **Decision:** the chat uses `lipos_winit::system_fonts()` so Vietnamese and emoji go through system fallback, as in a desktop app; the old scenes keep bundled fonts (comparable with the earlier baseline).
- **Surprise (corrected by review):** the first draft claimed scroll repaints the whole window; the bench counted the `scroll_rect` area as repainted. Review showed pixels are moved; scroll p95 comes from rows whose measured height differs from the estimate (`arrange.rs:339-340` marks the whole list). Column renamed "px touched"; doc corrected.
- **Deviation:** scroll event was in logical px while `tick` takes physical; fixed to the window centre and 40 logical px (`-40·scale`).
- **Deviation:** CI step runs on Linux only (`--locked`), per review: informational numbers do not justify a release build on every runner.
- **Surprise:** the machine is shared with other builds; 4K full p95 ranges 3.1 ms (quiet) to 19.4 ms (other builds on 5–13 cores). The gate cannot be read cleanly here; both groups are in the doc and the user decides.

## Evidence
- `frame_bench --only chat`, i7-14700 / WSL2, release: quiet runs 4K full p95 3.11–4.35 ms, scroll p95 2.77–3.31 ms (no-go); with other builds 8.36–19.42 ms full p95 (go). 1080p < 3.1 ms always. Table in Lipos `docs/canvas-gpu-mapping.md` § Decision gate: drawing cost of a text-heavy chat.
- Independent review (DrawBenchReview): 0 P0/P1, 2 P2, 2 P3 — all fixed (doc scroll claim, px wording, physical coordinates, CI `--locked` + Linux only).
- Frame reviewed (`--png`): Vietnamese diacritics, colour emoji, highlighted code, tables drawn correctly.
- Bundled-font scenes still ≤ 2.4 ms p95 at 4K (people_table scale 2: 3.95 ms).
