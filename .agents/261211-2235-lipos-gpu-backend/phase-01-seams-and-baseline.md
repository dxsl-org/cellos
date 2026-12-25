---
phase: 1
title: "Renderer-agnostic test harness and CPU baseline numbers"
status: completed
effort: 1d
checkpoint: false
---

# Phase 1: Harness and baseline

## Context Links
- [plan.md](plan.md), [scout-report.md](scout-report.md), red team: history://GpuPlanRedTeam
- `~/lipos/libs/lipos/src/testing.rs:55-60`, `renderer.rs:35-61`, `app_runner.rs:556-599`,
  `examples/tests/common/mod.rs:19-51`

## Overview
`lipos::testing` hard-wires `BufferTarget`, and the example goldens look at the first frame only. Add a harness
that drives the same app on any renderer, through scripted interactions, and reads pixels back, so phases 2–3
can compare GPU and CPU on real frames. Record CPU frame times for phase 4. No GPU code yet. (The lipos-winit
`Backend` trait moved to phase 4, where the surface/adapter order is known.)

## Key Insights
- `render_with(Box<dyn Renderer>)` cannot read pixels back from a boxed renderer; the harness must be generic
  over the renderer and take a read-back function.
- First-frame-only comparison never exercises the focus ring (`app_runner.rs:596-599`), the blocking-overlay
  scrim (`:582-585`), damage-only frames, or `Decoration` opacity (`widgets/decoration.rs:63`).
- `mark_dirty` triggers relayout: the benchmark must time paint separately from layout.

## Requirements
- `Harness::with_renderer<R: Renderer + 'static>(root, renderer: Rc<RefCell<R>>-style handle, size, scale,
  read: fn(&R) -> Vec<u8>)` (exact shape decided in code; generic, not boxed), plus the existing script steps
  (click, hover, key, tick) and `frame() -> Vec<u8>` after each step.
- Scripts for the parity sweep: click to focus (focus ring), open a blocking dialog (scrim), hover a button
  (damage-only frame), a `Decoration` with opacity.
- `frame_bench`: CPU paint time (median of 100) for 3 example scenes at 1280×800, 1920×1080, 3840×2160,
  scale 1 and 2, full damage and one damage-only frame; layout excluded.

## Architecture
```text
Harness<R: Renderer> ── App(renderer handle) ── script steps ── read(&R) ─► BGRA Vec
CPU: R = TargetRenderer<BufferTarget>, read = target bytes      GPU (phase 2+): R = WgpuRenderer, read = read_bgra
```

## Related Code Files
- Modify: `libs/lipos/src/testing.rs` (split if it passes ~200 lines: `testing_harness.rs`).
- Create: `examples/src/bin/frame_bench.rs` (release-only manual tool, not run in CI).

## Implementation Steps
1. Generic harness sharing the body of `testing::render` / existing `Harness`.
2. Test: CPU harness frames hash-equal to `testing::render` for one example; scripted focus/scrim/hover frames
   are not blank and differ from frame 1.
3. `frame_bench`; record the table in Evidence (machine, profile, WSL2 noted).

## Todo List
- [x] generic harness + read-back (`Harness::with_renderer`, `Harness::hover`)
- [x] interaction scripts (first frame, Tab focus ring, hover, modal scrim; opacity via `animation` first frame)
- [x] equality test: `check_script` in all 5 example test files, scale 1 and 2
- [x] frame_bench + baseline table

## Success Criteria
- `scripts/check.sh` green (incl. riscv64 no_std: the harness stays behind the existing testing gate);
  frame goldens unchanged.
- Baseline table recorded.

## Risk Assessment
- Testing API churn (unreleased 0.3.0): acceptable. Rollback: revert; no data effects.
- Benchmark noise on WSL2: median of 100, release profile.

## Security Considerations
None: no new dependencies.

## Next Steps
Phase 2 implements `WgpuRenderer` and plugs it into this harness.

## Deviation Log
- Script is generic (same 4 steps for every example) instead of per-example coordinates; opacity is covered by
  `animation.lipos` (`opacity: 0.5` in its first frame), not a separate step.
- Damage-only benchmark uses Tab (focus ring move), because a hover at the centre repainted nothing in the
  chosen scenes.
- Presentation cost (softbuffer BGRA→0RGB copy) is not in the baseline: `copy_rect` is private to lipos-winit.
  Phase 4 measures it on a real window.

## Evidence
`cargo run --release -p lipos-examples --bin frame_bench`, i7-14700 (19 threads visible), WSL2, median of 100,
paint only (`Renderer::render`), layout excluded:

| scene | size | scale | full ms | focus ms | focus px |
|---|---|---|---|---|---|
| app_dashboard | 1280×800 | 1 | 0.16 | 0.004 | 1833 |
| app_dashboard | 1920×1080 | 1 | 0.25 | 0.004 | 1833 |
| app_dashboard | 3840×2160 | 1 | 1.69 | 0.005 | 1833 |
| app_dashboard | 3840×2160 | 2 | 1.73 | 0.015 | 7371 |
| app_settings | 3840×2160 | 1 | 1.52 | 0.178 | 3882919 |
| people_table | 1920×1080 | 2 | 0.48 | 0.379 | 798511 |
| people_table | 3840×2160 | 2 | 1.66 | 0.682 | 1614012 |

Finding: CPU paint of a full 4K frame is ≤ 1.8 ms for these scenes, so a GPU cannot save much paint time on
them. The remaining full-frame cost is presentation (copy + format conversion of 33 MB at 4K) and denser UIs;
phase 4 must measure end-to-end on a real window before the owner decides to ship the GPU path.
