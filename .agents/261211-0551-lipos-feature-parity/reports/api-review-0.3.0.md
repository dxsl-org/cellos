# API review before 0.3.0

Record: `public-api-0.3.0/<crate>.txt` (`cargo public-api -sss --all-features`, cargo-public-api 0.53,
nightly-2026-11-21). No earlier crates.io release exists, so this is the baseline later releases diff against
(`cargo public-api diff` / `cargo semver-checks`).

| Crate | Public items (lines) |
|---|---|
| lipos | ≈5.3k (widgets' `Node` impls make most of it) |
| lipos-text | 89 |
| lipos-raster | 69 |
| lipos-compiler | 23 |
| lipos-winit | 11 |
| lipos-build | 10 |
| lipos-fonts | 7 |
| lipos-macros | 2 |

## Changes made in the review

- Removed the second animation mechanism: `animation::{Animatable, Tween, AnimatedSignal}` and
  `App::add_animation`. `Animated` + `Animate` (phase 07) is the one way; it covers the imperative case
  (set the target signal). Breaking for Cellos `gui/cells/apps/robot-dashboard` at the Cellos switch: port it to
  `Animated` then.
- `Signal::keep` made public (dogfooding finding: subscriptions needed an owner).
- New since phase 07: `lipos::math::{round, floor, ceil}`, `Decoration::padding`, `App::follow_palette`,
  `ModelRc::revision_of`; `Button::new` and `Text::color` take `impl Into<Value<_>>` (source compatible).

## Checked, kept

- `lipos::testing` stays public in normal builds: apps test their UIs with it.
- `__lps` is `#[doc(hidden)]`, every name a re-export of a public path (test `lps_facade.rs`); `ABI_V1`
  documented in `docs/lps-language.md` §7.
- Error enums of `lipos-build`, `lipos-winit` and the compiler's output structs are `#[non_exhaustive]`.
- `lipos_winit::run_app` names `lipos::App` and `Renderer` through re-exports.

## For the owner

- Two module paths leak in rustdoc signatures (`lipos::app_runner::App`, `lipos::renderer::Renderer` appear in
  `lipos-winit`'s listing) although both types are re-exported at `lipos::`; harmless, cosmetic.
- `lipos` exports many widget modules (`surface`, `navigation` items, charts) from before this plan; their
  shape was not reviewed in depth here.
