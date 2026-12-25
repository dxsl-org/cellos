---
phase: 1
title: "Headless PNG + harness input"
status: completed
priority: P1
effort: "2d"
dependencies: []
tier: medium
checkpoint: false
---

# Phase 1: Headless PNG + harness input

> **Required — deviation-log:** log every Decision / Deviation / Surprise in § Deviation Log when it occurs.

## Context Links
- [plan.md](./plan.md) · [scout-report](./scout-report.md) (P2-15) · [CoreScout](./research/CoreScout.md) § P2-15 · [phase-outline](./research/phase-outline.md) § 1
- Requirement P2-15: `/mnt/d/haily/docs/lipos-gui/requirements.md`

## Overview
Make frames visible: PNG output from `testing::Harness`, image diff on golden mismatch, scroll/drag/double-click helpers. Every later text/paint phase re-blesses FNV goldens only after looking at these PNGs, so it lands first.

## Key Insights
- `Harness` (`libs/lipos/src/testing.rs:45`) has `new/with_scale/frame/send/advance/click/hover/type_text/press/press_with/take_damage/app` (`:71-198`) and free `render` (`:204`). `frame()` returns raw BGRA (`:115`).
- Goldens: `examples/tests/common/mod.rs:23` `fnv`, `:31` `check_frames` (hash table, `UPDATE_FRAMES=1` re-bless, `:54`). Mismatch prints hashes only — nothing to look at.
- `zune-png 0.5.2` (already optional dep of core, `libs/lipos/Cargo.toml:22`) ships `PngEncoder` (`zune-png-0.5.2/src/lib.rs:172`, `encoder.rs:40,74`) → no new dependency.
- Triple click needs a click count (phase 6); only `double_click` here (`Event::DoubleClick{pos}`, `event.rs:183`).

## Requirements
- Functional: `Harness::frame_png() -> Vec<u8>`, `Harness::save_png(path)`; `Harness::scroll(pos, dx, dy)`, `drag(from, to, steps)`, `double_click(pos)`; `testing::diff(a, b, width) -> Option<(Rect, usize)>` (bounding rect + differing pixel count); `check_frames` writes `target/lipos-goldens/<golden>/<name>.actual.png` + expected hash on mismatch.
- Example `examples/src/bin/headless.rs`: renders a demo tree at `--size WxH --scale S` to a PNG path.
- Non-functional: core stays no_std; PNG/file APIs behind `std` + `image-decode` (zune) features; no new crates.

## Architecture
- `testing.rs`: `frame_png` converts BGRA→RGBA in one pass into a reused `Vec`, encodes with `zune_png::PngEncoder` (RGBA8, w/h from harness physical size). `save_png` = `std::fs::write`. Both `#[cfg(all(feature = "std", feature = "image-decode"))]`.
- Input helpers compose existing `Event`s: `scroll` → `Event::Scroll{pos,..}`; `drag` → `MousePress` + `steps` × `MouseMove` (linear) + `MouseRelease`; `double_click` → two `click`s within the `Clicks` window (`app_input.rs:13-40`, 500 ms / 4 px) so the real detector fires.
- `diff` is no_std (pure byte compare, 4-byte stride).
- Examples test crate enables `lipos/std,image-decode` for the PNG dump.

## Assumptions
- **Claim:** `PngEncoder` works with zune-png `default-features = false` (no `std`) as core uses it. **Confidence:** medium. **How to verify:** `cargo build -p lipos --features image-decode --target riscv64gc-unknown-none-elf` with a call site; else gate PNG on `std` and enable `zune-png/std` there.
- **Claim:** `Event::Scroll` field names (`delta`/`lines`) match what `scroll(pos,dx,dy)` needs. **Confidence:** medium. **How to verify:** read `libs/lipos/src/event.rs:124`.
- **Claim:** examples crate can depend on `lipos` with `std,image-decode` without changing golden output. **Confidence:** high. **How to verify:** `cargo test -p examples` hashes unchanged.
- **Refinement:** outline's `examples/headless.rs` → `examples/src/bin/headless.rs` (repo convention, `examples/src/bin/*.rs`).

## Related Code Files
- Modify: `libs/lipos/src/testing.rs`, `libs/lipos/Cargo.toml` (feature wiring only if needed), `examples/tests/common/mod.rs`, `examples/Cargo.toml`
- Create: `examples/src/bin/headless.rs`, tests in `libs/lipos/src/testing.rs` `#[cfg(test)]` (or `testing_tests.rs`)

## Implementation Steps
1. Branch `feat/headless-png` in `~/lipos`.
2. Add `frame_png`/`save_png` (cfg-gated) to `Harness`; BGRA→RGBA swizzle; `EncoderOptions` RGBA8 depth 8.
3. Add `scroll`, `drag`, `double_click` composing events; each ends with the same post-event pump `click` uses (`testing.rs:131`).
4. Add `pub fn diff(a: &[u8], b: &[u8], width: u32) -> Option<(Rect, usize)>`.
5. `check_frames`: on mismatch write actual PNG under `target/lipos-goldens/` and print path + diff rect.
6. Example `headless.rs` (args: size, scale, out path; demo = Markdown + Button column).
7. Tests (below); `scripts/check.sh`; `cargo deny --all-features check`; riscv clippy for `lipos`.

## Todo List
- [x] PNG encode/save
- [x] scroll/drag/double_click
- [x] diff + golden PNG dump
- [x] headless example
- [x] tests + checks
- [x] PR #4 (merged 49fb18d), Cellos sync (gui 14272a6)

## Success Criteria
- [x] `cargo test -p lipos --features std,image-decode testing::tests::png_round_trips_to_frame` — decode `frame_png()` with zune-png decoder, RGBA→BGRA equals `frame()` byte-for-byte.
- [x] `testing::tests::scale_two_doubles_png_size` — `with_scale(.., (100,50), 2.0)` PNG IHDR = 200×100.
- [x] `testing::tests::diff_reports_bounding_rect` — one changed pixel at (3,4) → `Some((Rect 3,4,1,1), 1)`; equal → `None`.
- [x] `testing::tests::drag_moves_text_edit_selection` — drag across a `TextEdit` selects text (would catch broken press/move/release order).
- [x] `testing::tests::double_click_fires_detector` — TextEdit word selected after `double_click`.
- [x] `cargo run -p examples --bin headless -- --size 800x600 --scale 2 /tmp/h.png` writes a 1600×1200 PNG.
- [x] All existing `.frames` hashes unchanged; `scripts/check.sh` (stable + 1.89) green; riscv clippy `lipos` clean.

## Risk Assessment
- zune encoder no_std gap → gate on `std` (logged). Low.
- Rollback: revert PR; additive API only, no CHANGELOG break; Cellos sync unaffected (cfg-gated).

## Security Considerations
`save_png` writes caller-given paths in tests/examples only; not exposed to apps at runtime beyond `std` testing module. N/A otherwise.

## Next Steps
Phase 2 (shaping) and phases 9/15/16 use PNG review before re-blessing. Phase 6 adds `triple_click`.

## Deviation Log
- Decision: `frame_png`/`png` gated on `image-decode` only (zune-png encoder is no_std: `&mut Vec<u8>` writer); `save_png` needs `std` too.
  Why: encoder works without std. Impact: `libs/lipos/src/testing/png.rs`. Revert: revert PR.
- Deviation: `diff` returns `(PixelRect, usize)` (integer pixel rect, already public in `lipos::render`) instead of `Rect`.
  Why: frames are pixels. Impact: `testing/diff.rs`. Revert: revert PR.
- Decision: `scroll(x, y, dx, dy)`, `drag((x,y),(x,y),steps)`, `double_click(x,y)` follow `click(x, y)`'s float-pair style; `Harness::size()` added (PNG needs the size for `with_renderer` harnesses too).
  Why: consistency. Impact: `testing.rs`. Revert: revert PR.
- Deviation: golden PNGs go to `target/tmp/lipos-goldens/<golden>/<name>.png` (`CARGO_TARGET_TMPDIR`), actual frames only (goldens store hashes, no expected pixels). Lipos-designs keeps its gallery example for looking at frames.
  Why: no expected image exists. Impact: `examples/tests/common/mod.rs`. Revert: revert PR.
- Decision: PNG tests use `with_scale(.., (100, 50), 2.0)`: harness sizes are physical, so the PNG is 100×50 (the outline's "scale doubles size" holds for the `headless` example, whose `--size` is logical).

## Evidence (after last edit)
- `cargo test -p lipos --features std,image-decode --lib testing::` 5 passed; default features 3 passed.
- `scripts/check.sh` → `Lipos: OK (stable and 1.89)` (fmt, clippy host + riscv + feature matrix, tests, docs, publish dry-run, MSRV build); all `.frames` unchanged.
- `headless --size 400x300 --scale 2 /tmp/h.png` → 800×600 PNG, inspected; `--size 0x3` → usage, exit 2.
- Golden mismatch (one hash zeroed in a copy, then restored) → panic lists `target/tmp/lipos-goldens/features.frames/callbacks.png`, file written.
