---
phase: 16
title: "Paint: radial gradient, layers, transforms"
status: completed
priority: P2
effort: "5d"
dependencies: [1]
tier: thinking
checkpoint: false
---

# Phase 16: Paint: radial gradient, layers, transforms

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On a divergent edge case choose the smallest reversible option, log four lines, continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- Plan: [plan.md](./plan.md) · Gap: [scout-report.md](./scout-report.md) P1-9 · Evidence: [CoreScout](./research/CoreScout.md) §P1-9 · Brief: [phase-outline](./research/phase-outline.md) §16
- `docs/canvas-gpu-mapping.md` (Lipos repo)

## Overview
Adds radial gradients, real offscreen layers (opacity + affine), a `Transform` widget with transform-aware hit test/damage/culling, and geometry `Lerp`. Separate phase because it changes the `Canvas` contract and `Paint` (breaking).

## Key Insights
- `pub enum Paint` (`libs/lipos/src/canvas/paint.rs:87`) has `Linear(LinearGradient)` (`:91`, struct `:78`) and is not `#[non_exhaustive]` ⇒ adding a variant is breaking.
- Layers are pixel snapshots, not buffers (`canvas/layers.rs:1-27`: `Layer{alpha, snapshot}`, `Snapshot::take`, `blend_back`).
- `Canvas` trait `canvas.rs:140`; `draw_bitmap` `:171`, `push_clip` `:179`, `push_opacity` `:190`.
- `Affine` is crate-private in `svg/style.rs:17` (`pub(crate) struct Affine(pub [f32; 6])`) behind `svg`.
- Hit test/culling: `node::paint_children` `node.rs:191`, `event_children` `node.rs:209`, `tree::focusable_at` `tree.rs:88`.
- `Lerp` trait `animation/animated.rs:14`, impls only f32 (`:19`), Color (`:25`).

## Requirements
- Functional: `Paint::Radial(RadialGradient{center, radius, stops})` in fill/stroke + `ScaledCanvas`; `Canvas::push_layer(bounds, LayerStyle{opacity, transform})`/`pop_layer`; `Transform` widget + `Decoration::transform(Value<Affine>)`; inverse-transform hit testing and focus; damage = transformed AABB; `Lerp` for Point/Size/Rect/Affine; stack_nav slide via transform; optional blurred shadow (3-pass box, spread).
- Non-functional: identity transform/opacity 1 path costs nothing extra (no layer alloc); existing goldens unchanged unless shadow default changes (it does not: `(1−t)²` stays default).

## Architecture
- `math::Affine` (public, no_std) promoted from svg; svg uses it.
- `push_layer`: framebuffer allocates temp BGRA buffer sized to device AABB of `bounds`, from a pooled `Vec` (reuse by capacity); children paint into it with offset; `pop_layer` composites via affine inverse-mapped bilinear blit with opacity. Default trait impl falls back to `push_opacity` (keeps other canvases compiling). Opacity-only layers keep snapshot path when cheaper (no transform, small area).
- Hit test: `Node::transform() -> Option<Affine>` default None; `event_children`/`focusable_at`/`paint_children` apply inverse to point / forward to cull rect. Damage via `DirtyRect::mark(transformed_aabb)`.
- Radial shader mirrors `LinearGradient::shader` (`paint.rs:139`).

## Assumptions
- **Claim:** `ScaledCanvas` (`canvas/scaled.rs`) forwards every Canvas method and needs only new forwards. **Confidence:** medium. **How to verify:** read `canvas/scaled.rs`.
- **Claim:** stack_nav slide animation lives under `navigation/` and animates offset, not layout. **Confidence:** low. **How to verify:** `rg -n "slide" libs/lipos/src/navigation`.
- **Claim:** No external crate (Cellos) matches exhaustively on `Paint`. **Confidence:** medium. **How to verify:** `rg "Paint::" /home/dmin/cellos --type rust`.
- **Claim:** Phase 9 multi-rect damage API is `DirtyRect::mark(Rect)`. **Confidence:** medium. **How to verify:** read `libs/lipos/src/dirty.rs` after phase 9 lands.

## Related Code Files
- Create: `libs/lipos/src/widgets/transform.rs`, `canvas/layer_buffer.rs`, `canvas/radial_tests.rs`, `widgets/transform_tests.rs`
- Modify: `math.rs`, `svg/style.rs`, `canvas/paint.rs`, `canvas.rs`, `canvas/framebuffer.rs`, `canvas/scaled.rs`, `canvas/layers.rs`, `canvas/shadow.rs`, `widgets/decoration.rs`, `node.rs`, `tree.rs`, `animation/animated.rs`, navigation stack slide, `docs/canvas-gpu-mapping.md`, `CHANGELOG.md`

## Implementation Steps
1. Promote `Affine` to `math::Affine` (+ invert, map_rect); migrate svg.
2. `#[non_exhaustive]` on `Paint`; `RadialGradient` + shader; framebuffer + scaled matches.
3. Layer buffer pool, `push_layer/pop_layer`, affine bilinear composite.
4. `Node::transform`, transform-aware paint/event/focus/cull/damage.
5. `Transform` widget, `Decoration::transform`.
6. `Lerp` impls; stack slide uses transform.
7. Blurred shadow option; docs + CHANGELOG (Paint non_exhaustive breaking note).

## Todo List
- [x] math::Affine (public; svg migrated)
- [x] Radial gradient (`Paint::Radial`, `Paint` `#[non_exhaustive]`)
- [x] Offscreen layers (`Canvas::paint_layer`, `canvas/layer_buffer.rs`)
- [x] Transform-aware hit/focus/damage (`Node::transform`, `Node::child_region`, forwarding `DirtyRect`, `tree::bounds_in_root/region_at`)
- [x] Transform widget + Lerp + slide
- [x] docs (canvas-gpu-mapping, CHANGELOG); blurred shadow not done (optional, see Deviation Log)
- [x] PR #19 (merged 1da5f37; CI green on 3 OS), Cellos sync (gui 47d35df)

## Success Criteria
- Goldens (new, PNG-reviewed): `radial_gradient_card`, `rotated_card_15deg`, `scaled_layer_opacity_half`, `blurred_shadow_8px`.
- `click_hits_rotated_button_inside_rotated_bounds_only` (point inside AABB but outside rotated rect misses); `tab_focus_ring_follows_transform`.
- `transform_change_damages_old_and_new_aabb` (dirty rect assertion).
- `identity_layer_allocates_nothing` (counting allocator, std test).
- All existing goldens (`examples/tests/*.frames`, `lipos-designs/tests/designs.frames`) unchanged: `cargo test -p lipos -p lipos-designs`.
- Bench: `app_runner_bench` frame cost unchanged ±5 % when no transforms used.
- `cargo build -p lipos --no-default-features --target riscv64gc-unknown-none-elf`.

## Risk Assessment
- Layer buffers at 4K → pool + AABB clamp to clip. Bilinear blit seams at edges → coverage AA on edges, golden review. API break (`Paint`) → CHANGELOG + Cellos sync grep.
- Rollback: revert PR; Cellos sync revert if it adapted `Paint` matches.

## Security Considerations
None beyond memory: cap layer buffer size to clip ∩ window to avoid huge allocs from bad transforms (scale ≥ 1e6, NaN → skip paint).

## Next Steps
Phase 17 overlay transitions use layers; phase 19/GPU follow-up maps layers per canvas-gpu-mapping.

## Deviation Log
- Canvas API is `paint_layer(bounds, &LayerStyle, &mut dyn FnMut(&mut dyn Canvas))` instead of `push_layer/pop_layer`: the CPU raster blends only onto opaque pixels, so an offscreen layer is drawn twice (on black and white) to recover coverage, which needs the paint as a callable. Required trait method (a default could not hand `self` on as `&mut dyn Canvas`); breaking, in CHANGELOG.
- No layer buffer pool: rotated/skewed layers allocate their two buffers per paint (rare path); moves/even scales never allocate (`identity_layer_allocates_nothing` covers identity, translate, scale).
- Descendants of a transformed node are subscribed by the app with `Node::child_region` (a forwarding `DirtyRect` mapping marks by the node's current transform; scrolls become repaints); relayout damage maps through ancestors (`tree::bounds_in_root`).
- `Decoration::transform` not added: `Transform` wraps any node (one convention).
- `ScaledCanvas::rect` at scale 1 keeps the inner canvas's own pixel snapping, so a moved subtree draws pixel-identical to an unmoved one.
- Optional blurred shadow (3-pass box blur, spread) not implemented: the existing `(1−t)²` blur ramp covers soft shadows; adding `spread` would break `BoxShadow` struct literals again. Golden `blurred_shadow_8px` therefore not added.
- Pre-existing (not changed): a parent's clip/opacity applies to its laid-out bounds, so a scaled child overhanging them is clipped (golden puts opacity inside the Transform).

- Review (reviewer): 0 blocker, 5 major, 4 minor — all fixed: key/focus/activation repaints map through transforms (`region_at`, `bounds_in_root`); `Transform::paint_overflow` + `DirtyRect::grow_overflow` widen culling when content is drawn past ancestors (presses still need ancestors' laid-out bounds — documented); `refresh_focus_under` starts from the prefix's root transform; focus ring follows animated transforms (`App::follow_focused_bounds`); layer bounds include the child's paint overflow (shadows); offscreen buffers cover only the clip-visible part; `ScaledCanvas` exported; plain moves snap to whole pixels; IME area mapped through ancestors (`tree::to_root`).

## Evidence
- Tests: `transform_tests` 11 (rotated hit inside rotated bounds only; focus ring moves with transform pixel-for-pixel; transform change damages old+new AABB; child repaint lands at drawn place; rotated bar drawn turned; key repaints at drawn place; IME area mapped; moved content outside parent repaints; ring follows animated transform; turned child's shadow kept; half-pixel moves snap), `radial_tests` (radial centre/corner/rings; moved half-transparent layer; turned layer colours/coverage/AA), `math` Affine invert/map_rect, `texture_alloc::identity_layer_allocates_nothing`.
- Goldens (features2, PNG-reviewed): `radial_gradient_card`, `rotated_card_15deg`, `scaled_layer_opacity_half`; all existing goldens unchanged.
- Bench `bench_retained_tick` A/B (3 interleaved runs, medians, load ~7): S1–S5 within noise (−6 %…+1 % on the text scenarios).

