# Phase 06: Packaging and the split

## Context Links
- [plan.md](plan.md) D6, D7 · [review-packaging](reports/review-packaging.md) · plan `.agents/261209-2003-viui-standalone`

## Overview
Make the crate set publishable, then move it into its own repository and switch Cellos to the published crates.
Steps 1–6 are done inside gui/; steps 7–11 wait for the owner (publishing cannot be undone).

## Key Insights
- No crate uses a nightly feature: stable builds everything, and the MSRV is 1.88 (`as_chunks`, `slice_as_chunks`).
- The crates cannot share one workspace inside gui/: the gui workspace builds `no_std` targets with build-std, and
  lipos-compiler, lipos-build, lipos-winit and the eject tests are std host crates. The release workspace is the
  one `scripts/check-lipos-standalone.sh` generates outside the tree; the split commits exactly that layout.
- 59 of the 184 cellos-gui commits touch the set. Older raster/text history is in core cellos.

## Requirements
**Before the split (inside gui/)**
- Release workspace for the 8 crates plus `lipos-eject-tests` (`resolver = "3"`, MSRV-aware).
- Each published crate has version 0.3.0, `rust-version = "1.88"`, repository, readme, keywords and categories.
- One lockfile: the copy seeds it from lipos-winit's tracked `Cargo.lock`.
- `publish = false` on lipos-cellos and every other Cellos gui crate.

**Licenses**
- MPL Exhibit A headers in every lipos-raster and lipos-text file; SPDX headers everywhere else.
- D6: lipos, lipos-macros, lipos-winit and lipos-cellos are `MIT OR Apache-2.0` (LICENSE-MIT + LICENSE-APACHE).
- lipos-fonts README carries the fonts' provenance.

**Docs**
- `#![doc = include_str!("../README.md")]` in lipos; doctests compiled and run.
- `#![deny(missing_docs)]` in every published crate; rustdoc `-D warnings` clean.
- Crate docs platform-neutral.

**Tests**
- The eject snapshot test is the `publish = false` crate `gui/tools/lipos-eject-tests`.

**CI**
- `lipos-standalone` job: fmt; clippy `-D warnings` on the host (all targets) and on riscv64 (no_std core); tests and
  doctests; rustdoc `-D warnings`; `cargo publish --dry-run --workspace` on stable; tests and the no_std build on 1.88.
- cargo-deny covers lipos-compiler and lipos-build too; winit Windows/macOS checks stay in the host-test job.

**The split (after owner sign-off)**
- `git filter-repo --path libs/lipos --path libs/lipos-raster … --path tools/lipos-eject-tests` on a cellos-gui clone;
  the layout stays `libs/` + `tools/` (path dependencies and history unchanged). Add the generated root `Cargo.toml`,
  the lockfile, NOTICE (citing core commit `aeada68377` for the raster/text history), LICENSE files, a CI workflow
  running the standalone checks, and `deny.toml`.
- Move the spec (`docs/specs/29-lps-language.md`, the toolkit part of Spec 28) and the Lipos guide; update the
  compiler crate doc's spec reference.
- Publish order: fonts, raster, text, compiler, macros, lipos, build, winit.
- Cellos moves to `[workspace.dependencies] lipos = "0.3"`, with `[patch.crates-io]` for co-development.
- Cellos CI drops the Lipos steps and the standalone job; LICENSE, NOTICE and LICENSING are updated.
- The app-tier validator (`public_api.py`, `source.py`) and the Tier-1 closure read the pinned registry source.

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
11. Remove the Cellos-side Lipos CI and docs.

## Todo List
- [x] workspace + metadata
- [x] license headers + fonts README
- [x] docs
- [x] eject test crate
- [x] CI matrix
- [x] dry-run publish
- [x] owner sign-off (2026-12-10: repo `dxsl-org/lipos`; push the split, publishing stays with the owner)
- [x] repo split
- [ ] publish
- [ ] Cellos switch

## Success Criteria
- `cargo publish --dry-run --workspace` passes on stable, and the tests pass on 1.88, in the standalone copy.
- Cellos builds and passes its lanes against the published versions.

## Risk Assessment
- Publishing is irreversible (a version can only be yanked).
- Mitigations: a dry-run, an owner gate before the first `cargo publish`, and claiming names with 0.3.0 only once
  phases 01–05 are done.

## Security Considerations
Publishing credentials stay with the owner; CI publishes only through a protected release job, if at all. cargo-deny
moves with the crates.

## Next Steps
Later: a web adapter (wasm + canvas), embedded adapters, and HiDPI layout scaling (plan 261209 D3).

## Results (2026-12-10, steps 1–6)

### What changed
- **Manifests.** The 8 published crates carry version 0.3.0, `rust-version = "1.88"`, `repository =
  "https://github.com/dxsl-org/lipos"`, readme, keywords and categories; lipos has `[package.metadata.docs.rs]`.
  lipos-cellos and the 20 other Cellos gui crates are `publish = false`.
- **Licenses (D6).** lipos, lipos-macros, lipos-winit and lipos-cellos are `MIT OR Apache-2.0` with LICENSE-MIT and
  LICENSE-APACHE; lipos-compiler and lipos-build are normalized to the same SPDX expression. Every `.rs` file has an
  SPDX header; raster and text files carry MPL Exhibit A. gui/LICENSE, LICENSE and CONTRIBUTING follow.
- **Docs.** The lipos README (platform-neutral) is the crate doc. No doctest is `ignore` any more; all run except
  lipos-build's build.rs snippet and the winit window, which compile (`no_run`). `deny(missing_docs)` in all 8 crates; raster, text
  and fonts were documented to get there. rustdoc `-D warnings` is clean. Each crate has a README.
- **Tests.** `lps_eject_tests` moved from lipos to `gui/tools/lipos-eject-tests` (std, own workspace, `publish =
  false`), rendering through the public `App`/`TargetRenderer` API. The trybuild stderr files were re-blessed after
  the header line shift.
- **Gate.** `scripts/check-lipos-standalone.sh` now runs the release checks on stable and the MSRV (see CI above);
  it no longer copies Cellos' toolchain file.
- **CI.** The `lipos-standalone` job installs stable and 1.88. Host tests add lipos-macros, lipos-build and the eject
  crate. The gui repo's own CI tested `-p viui` (gone since phase 04); it now tests the lipos set.
- **Fixed on the way:** clippy `chunks_exact_to_as_chunks` in four tests; private and broken doc links; stale gui
  .gitignore path.
- **Phase 05 follow-ups caught by the core gates here:**
  - Tier-1 closure refused viui-demo: its build inputs now include the new compiler's keyword table, which spells
    `unsafe`. Reviewed into `REVIEWED_GENERATED_INCLUDES` (counter.lps has no `rust { }` block; the crate is
    `forbid(unsafe_code)`).
  - `docs/spec-status.generated.md` was stale after Spec 29; regenerated.
  - cargo-deny flagged lipos-macros' path dev-dependency on lipos as a wildcard; `allow-wildcard-paths = true`.

### Deviations from the plan
- No in-tree single workspace (see Key Insights); the generated release workspace stands in for it, and
  `[workspace.package]` inheritance is left to the new repository.
- The new repository keeps `libs/` + `tools/` instead of `crates/*`.
- The repository URL is `dxsl-org/lipos`; change it before publishing if the owner picks `lipos-rs`.

## Results (2026-12-10, steps 7–8)
- Owner sign-off: repository `dxsl-org/lipos`; the agent prepares and pushes it, the owner runs `cargo publish`.
- `git filter-repo` on a cellos-gui clone at `e6fffbf` kept `libs/lipos*` (not lipos-cellos), `tools/lipos-*` and
  their viui-era paths: 78 commits. One commit on top adds the root workspace (resolver 3, one `Cargo.lock`),
  `scripts/check.sh` (the standalone checks, in place), CI (check, winit Windows/macOS, cargo-deny), `deny.toml`
  (ttf-parser's RUSTSEC-2026-0192 ignored as in Cellos), LICENSE, NOTICE, README and `docs/lps-language.md`
  (Spec 29 with repo-relative anchors). Pushed as `dxsl-org/lipos` `main` at `651ea7e`.
- Until step 10, the gui copies stay in Cellos and are what Cellos builds; Lipos changes go to `dxsl-org/lipos` first.
- Step 9 (publish, owner): `cargo publish` in this order — lipos-fonts, lipos-raster, lipos-text, lipos-compiler,
  lipos-macros, lipos, lipos-build, lipos-winit — or `cargo publish --workspace` (cargo ≥ 1.90 orders them).
