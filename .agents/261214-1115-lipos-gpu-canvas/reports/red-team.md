# Red team (GpuPlanRedTeam, reviewer)

Full findings: history://GpuPlanRedTeam (verdict: not ready; 1 blocker, 10 major, 15 minor). Disposition: all applied.

| # | Finding | Where applied |
|---|---|---|
| 1 | Stencil rounded clips cannot match CPU AA restore | G5; phase 3 (snapshot clip + opacity) |
| 2 | Uniform-scale layers must reuse ScaledCanvas::with_offset | G3; phase 5 |
| 3 | Bitmap cache must track `version` (screencast) | phase 4 |
| 4 | Hardware filtering ≠ resample::sample; use MipCache::level | phase 4 |
| 5 | write_texture reordering on mid-frame atlas eviction | G5; phase 4 |
| 6 | sRGB surfaces double-encode | G2; phase 2, 6 |
| 7 | Device module has unsafe make_surface | G1; phase 2 |
| 8 | webgl2 limits on shared device | G5; phase 2 |
| 9 | Cellos breaks from phase 2; gallery parity location | phase 2 (Cellos wiring), phase 5 (tests in lipos-wgpu) |
| 10 | Metric too loose | G4; phase 2 |
| 11 | Error/loss handling under-specified | G6; phase 6 |
| 12–26 | Gate/bench reuse, scroll copy rules, more shared rounding, Wu lines, re-exports, publishable crate, rendered signal, resize fallback, BGRA readback, HiDPI, Metal/WARP parity, CI cross check, layer layout, oversize bitmaps, presenter location | phases 1–6 |
