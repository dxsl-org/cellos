# Phase 06: Packaging and the split

## Context Links
- [plan.md](plan.md) D6, D7 · [review-packaging](reports/review-packaging.md) · plan `.agents/261209-2003-viui-standalone`

## Overview
Make the crate set publishable from one workspace, then move it into its own repository and switch Cellos to the published crates.

## Key Insights
- No crate uses a nightly feature: stable 1.100 builds everything, and the MSRV is 1.88 (`slice_as_chunks`).
- `vi_eject_tests.rs` includes files from another crate, so `cargo test` fails on the packaged tarball.
- 59 of the 184 cellos-gui commits touch the set. Older raster/text history is in core cellos.

## Requirements
**Before the split (inside gui/)**
- One root workspace for the 8 crates, sharing `[workspace.package]` (version, edition, `rust-version = "1.88"`, repository, homepage) and `[workspace.dependencies]`.
- Each crate gets readme, keywords and categories.
- One committed `Cargo.lock`.
- `publish = false` on viui-cellos and the other Cellos crates.

**Licenses**
- MPL Exhibit A headers in every viui-raster and viui-text file.
- SPDX headers everywhere else.
- A NOTICE with the fonts' provenance, and a viui-fonts README.

**Docs**
- `#![doc = include_str!(README)]`; doctests un-ignored.
- `missing_docs` warn, then deny, crate by crate.
- No rustdoc warnings; `[package.metadata.docs.rs]`.
- Crate docs platform-neutral (no "CellOS Linear", "compositor").

**Tests**
- The eject snapshot test moves to a `publish = false` test crate.

**CI**
- fmt; clippy `--all-targets -D warnings` on host and a no_std target.
- test; doc `-D warnings`; stable plus MSRV.
- `cargo publish --dry-run --workspace`; cargo-deny.
- winit Windows/macOS checks.
- The standalone metadata check carries over.

**The split**
- Run `git filter-repo` on a cellos-gui clone. NOTICE cites core commit `aeada68377` for the raster/text history.
- Publish order: fonts, raster, text, compiler, macros, viui, build, winit.
- Cellos moves to `[workspace.dependencies] viui = "0.x"`, with `[patch.crates-io]` for co-development.
- Cellos CI drops the viui steps and the standalone job; LICENSE, NOTICE and LICENSING are updated.
- The app-tier validator reads the pinned registry source.
- Docs: the viui guide and spec move to the new repo; the Cellos adapter section stays.

## Architecture
New repo `viui/` with `crates/*` plus `examples/`. Cellos keeps `viui-cellos` in cellos-gui and depends on the published `viui`.

## Related Code Files
- all viUI `Cargo.toml` files and `gui/libs/viui/README.md`
- `.github/workflows/{ci,docs}.yml`, `scripts/check-viui-standalone.sh`
- `deny.toml`, `scripts/app_tier_acceptance/*`
- `gui/{LICENSE,NOTICE}`, `LICENSING.md`, `docs/specs/28-viui.md`, `docs/guides/viui-guide.md`

## Implementation Steps
1. Workspace and metadata.
2. Licenses and headers.
3. Docs.
4. Test layout.
5. CI matrix, green on stable and MSRV.
6. `cargo publish --dry-run`.
7. Owner sign-off.
8. filter-repo and push the new repo.
9. Publish in order.
10. Switch Cellos to the registry crates.
11. Remove the Cellos-side viUI CI and docs.

## Todo List
- [ ] workspace + metadata
- [ ] license headers + NOTICE
- [ ] docs
- [ ] eject test crate
- [ ] CI matrix
- [ ] dry-run publish
- [ ] repo split
- [ ] publish
- [ ] Cellos switch

## Success Criteria
- `cargo publish --dry-run --workspace` passes on stable and MSRV in the new repo.
- Cellos builds and passes its lanes against the published versions.

## Risk Assessment
- Publishing is irreversible (a version can only be yanked).
- Mitigations: a dry-run, an owner gate before the first `cargo publish`, and claiming names with 0.3.0 only once phases 01–05 are done.

## Security Considerations
Publishing credentials stay with the owner; CI publishes only through a protected release job, if at all. cargo-deny moves with the crates.

## Next Steps
Later: a web adapter (wasm + canvas), embedded adapters, and HiDPI layout scaling (plan 261209 D3).
