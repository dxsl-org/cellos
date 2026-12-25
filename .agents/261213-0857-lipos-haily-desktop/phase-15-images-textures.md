---
phase: 15
title: "Images: WebP/GIF, mipmaps, live textures"
status: completed
priority: P1
effort: "4d"
dependencies: [1]
tier: medium
checkpoint: false
---

# Phase 15: Images: WebP/GIF, mipmaps, live textures

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs. On a divergent edge case choose the smallest reversible option, log four lines, continue. Escalate only irreversible or contract-breaking divergence.

## Context Links
- Plan: [plan.md](./plan.md) · Gap: [scout-report.md](./scout-report.md) P0-6 · Evidence: [CoreScout](./research/CoreScout.md) §P0-6 · Brief: [phase-outline](./research/phase-outline.md) §15
- Requirements: `/mnt/d/haily/docs/lipos-gui/requirements.md` P0-6

## Overview
Haily shows WebP/GIF avatars/attachments and a 30 fps screencast. Adds decoders, a downscale mip cache, an in-place `Texture` with stable id + version, and `Image::fit`.

## Key Insights
- `Bitmap` is `Arc<Data>`, immutable, unique `id()` (`libs/lipos/src/canvas/bitmap.rs:32,62`); no mutable-pixel API ⇒ every screencast frame = new 4 MB alloc + new id.
- `Bitmap::decode` (`libs/lipos/src/image_decode.rs:58`) returns `DecodeError::Unsupported` (`:23`, `:82`, `:96`) for non-PNG/JPEG; message text at `:33` must change.
- `Image::new(Value<Option<Bitmap>>)` (`libs/lipos/src/widgets/image.rs:38`); same-size swap marks bounds dirty only (good base for textures).
- Features today: `std`, `image-decode` (zune), `svg`, `qr` (`libs/lipos/Cargo.toml:27-38`).
- `image-webp` 0.2 is std-only (scout-report constraints) ⇒ feature cannot be in Cellos' no_std build.

## Requirements
- Functional: decode WebP (lossy/lossless/alpha) and GIF first frame; mip chain used when downscale > 2×; `Texture` updated in place at 30 fps without per-frame allocation; `Image::fit(Fit::{Contain, Cover, Fill, None})`.
- Non-functional: existing decode size limits apply to new formats; no alloc per frame in steady state; core stays no_std + forbid(unsafe) with default features.

## Architecture
- `image_decode.rs`: sniff magic (`RIFF....WEBP`, `GIF8`) → feature `image-webp = ["std", "dep:image-webp", "image-decode"]`, `image-gif = ["dep:gif", "image-decode"]` (gif no_std check, else `std` too). Output via existing `to_bgra`.
- Mips: per-`FrameBuffer` `MipCache` (`BTreeMap<(u64 id, u64 version), Vec<Level>>`, byte budget, LRU evict) — not inside `Bitmap` (Arc + Sync, no interior mutability). `resample::sample` picks level `floor(log2(scale))` then bilinear.
- `Texture` (`canvas/texture.rs`): `Rc<RefCell<{front: Bitmap-like buffer, back: Vec<u8>, version: u64, id}>>`; `update(|px: &mut [u8]|)` writes back, swaps, bumps version; `update_from(&[u8])`; `as_bitmap()` view for `draw_bitmap`. id stays constant across versions.
- `Image::texture(Texture)` subscribes to a version signal ⇒ marks only its rect dirty. `Bitmap::decode_into(bytes, &mut Texture)` reuses buffer when size equals, else reallocates once.
- `Fit` computes dest rect + clip (Cover pushes clip).

## Assumptions
- **Claim:** `gif` 0.14 builds no_std+alloc. **Confidence:** low. **How to verify:** `cargo build -p lipos --features image-gif --target riscv64gc-unknown-none-elf`; if fails, gate on `std`.
- **Claim:** zune-jpeg can decode into a caller buffer (for `decode_into`). **Confidence:** medium. **How to verify:** read `~/.cargo/registry/src/*/zune-jpeg-*/src/decoder.rs` `decode_into`.
- **Claim:** `resample::sample` is the single downscale entry point. **Confidence:** medium. **How to verify:** `lsp references` on it in `canvas/resample.rs`.
- **Claim:** `Texture` naming does not clash with an existing type. **Confidence:** high. **How to verify:** `rg "struct Texture" libs/`.

## Related Code Files
- Create: `libs/lipos/src/canvas/texture.rs`, `canvas/mip.rs`, `canvas/texture_tests.rs`, `examples/screencast.rs`, test assets `test_assets/{tiny.webp,tiny_alpha.webp,tiny.gif}`
- Modify: `libs/lipos/src/image_decode.rs`, `image_decode_tests.rs` (GIF-fails test flips), `canvas/bitmap.rs`, `canvas/resample.rs`, `canvas/framebuffer.rs`, `widgets/image.rs`, `libs/lipos/Cargo.toml`, `deny.toml` if needed, `CHANGELOG.md`

## Implementation Steps
1. Add optional deps + features; sniff + decode WebP/GIF in `image_decode.rs`; update `Unsupported` message; flip GIF test.
2. `Texture` type with double buffer + version + stable id; `Bitmap::decode_into`.
3. `MipCache` in framebuffer keyed by (id, version); wire into bitmap draw when scale < 0.5.
4. `Image::texture`, `Image::fit`; version subscription marks rect dirty.
5. `examples/screencast.rs`: decode 1280×800 JPEG sequence (generated in-memory) into one `Texture` at 30 fps.
6. Soak test with counting global allocator (test-only, std).
7. CHANGELOG (new features, new `Image` builders).

## Todo List
- [x] WebP/GIF decode + tests (`image_formats.rs`; features `image-webp`, `image-gif`)
- [x] Texture + decode_into (`canvas/texture.rs`, `Bitmap::version/edit/replace/renamed`)
- [x] Mip cache (`canvas/mip.rs`, `FramebufferCanvas::with_mips`, kept by `TargetRenderer`)
- [x] Image::texture / fit (`Fit::{Fill, Contain, Cover, None}`)
- [x] screencast example (CI `--smoke` on 3 OS) + soak tests (`tests/texture_alloc.rs`)
- [x] PR #18 (merged a4b0bb1; CI `screencast --smoke` printed `30 frames, id stable: true` on Linux, Windows, macOS), Cellos sync (gui 2fb238e, tier-1 closure regenerated: +gif, image-webp, byteorder-lite, quick-error, all unsafe=0)

## Success Criteria
- `cargo test -p lipos --features image-decode,image-webp,image-gif image_decode` passes: `decodes_webp_lossy`, `decodes_webp_alpha_premultiplied`, `decodes_gif_first_frame`, `oversized_webp_is_too_large`.
- `texture_update_keeps_id_bumps_version`, `texture_update_dirties_only_image_rect`, `decode_into_same_size_does_not_allocate` (alloc counter == 0).
- `mip_downscale_4x_matches_box_filter` (max channel diff ≤ 2) and golden `image_downscale_8x` re-blessed only after PNG review.
- `image_fit_{contain,cover,fill,none}` dest-rect tests.
- `cargo test --release -p lipos --features std,image-decode -- --ignored soak_texture_18000` : allocations after warm-up == 0, RSS delta < 1 MiB; 1 800-frame variant `soak_texture_ci` runs in CI.
- `cargo build -p lipos --no-default-features --target riscv64gc-unknown-none-elf` still green; `cargo deny check` green.

## Risk Assessment
- Mip cache memory growth → byte budget + eviction test. WebP alpha premultiply mismatch → explicit test. Version signal storms at 30 fps → only rect dirty, no layout.
- Rollback: revert PR. Additive API; Cellos sync only if features enabled there (not planned).

## Security Considerations
Decoders take untrusted bytes (chat attachments): enforce existing pixel/size limits before allocation; GIF frame dims bounded; no unsafe; fuzz-style hostile inputs test (`truncated_webp_errors`, `gif_huge_logical_screen_rejected`).

## Next Steps
Phase 16 (layers reuse bilinear blit), phase 19 (GPU upload keyed by texture id+version), phase 8 image resolver can return `Texture`.

## Deviation Log
- `image-gif` needs `std` too (weezl, gif's reader API are std-only); both new features are host-only, checked in `scripts/check.sh` (clippy + `image_decode` tests).
- Texture is single-buffered (`Rc<RefCell<Bitmap>>` + version `Signal`): updates and paints both run on the UI thread, so no tearing; producers hand bytes over through a channel (`update_from`). `Arc::make_mut` keeps zero-copy unless a `snapshot` is held.
- `decodes_webp_alpha_premultiplied` → `decodes_webp_alpha_straight`: Lipos bitmaps are straight alpha.
- `decode_into_same_size_does_not_allocate`: zune allocates small working buffers, so the test asserts no image-sized allocation (largest < ¼ frame) rather than zero allocations; zero-alloc steady state is asserted by `soak_texture_ci` (update + draw incl. halvings, 1 800 frames).
- MipCache keyed per bitmap id (not id+version): a new texture version is halved into the old buffers (zero alloc per frame); entries LRU within 64 MiB; halvings alone over the budget are not kept.
- Soak RSS measurement dropped: allocation count 0 after warm-up implies it.
- screencast frames are drawn procedurally (no JPEG encoder dependency); buffers recycled through a return channel.
- Review (reviewer): 2 blocker (GIF frame off-screen panic; golden not recorded), 2 major (textures from one bitmap shared id → `from_bitmap` renames; Image subscription kept texture alive → weak captures, also fixes pre-existing Bitmap-signal self-cycle), 3 minor (oversized halvings thrash; VP8X frame larger than canvas pre-check; screencast recv panic) — all fixed with regression tests.

## Evidence
- `image_decode` (with webp/gif): webp lossy/alpha/oversize/truncated/frame>canvas, gif first frame/off-screen frame/huge screen; `texture_tests` 13 (version/id, damage = image rect only, 4× box filter ≤2, budget, alpha-weighted halving, fit ×4, cover clip, distinct ids, no leak, oversized not kept); `texture_alloc`: soak 0 allocations, decode_into largest alloc < ¼ frame.
- Golden `image_downscale_8x` (features2) blessed after PNG review: even stripe tones, no moiré.

