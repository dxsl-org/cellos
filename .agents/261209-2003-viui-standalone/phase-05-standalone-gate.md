# Phase 05: Standalone gate and docs (checkpoint: slice C)

## Context Links
- [plan.md](plan.md) D2 · phases [01](phase-01-raster-text-crates.md)–[04](phase-04-viui-winit.md)

## Overview
Show that the viUI stack is a library of its own:
- a CI job copies the viUI crates out of the Cellos tree and builds and tests them there;
- each crate carries its license and a README;
- the docs describe the crate set.

## Key Insights
- **What counts as path-free.** The gui workspace still contains Cellos cells, so "path-free" means the viUI
  crates' own manifests reference only each other and crates.io. A copy into a temp directory proves that: a stray
  `../../../libs` breaks the build.
- **The copied set:**
  - `viui`, `viui-raster`, `viui-text`, `viui-fonts`, `viui-macros`, `vi-compiler`, `viui-build`, `viui-winit`;
  - not `viui-cellos` (it is Cellos-specific by design).
- **Licenses per D1:**
  - MIT: `viui`, `viui-macros`, `viui-winit`;
  - MPL-2.0: `viui-raster`, `viui-text`;
  - OFL-1.1: `viui-fonts`;
  - Apache-2.0 OR MIT: `vi-compiler`, `viui-build`.
  - The README states the combined obligations (MPL file-level copyleft on the two raster/text crates).

## Requirements
- `scripts/check-viui-standalone.sh`:
  1. copy the crate set into a temp dir with a generated `[workspace]`;
  2. run `cargo test` (host) and `cargo build --target riscv64gc-unknown-none-elf` for the no_std crates;
  3. fail on any path outside the copy.
- CI job "viUI standalone" running the script.
- `LICENSE` / `OFL.txt` files in every crate, `license` fields correct, and a README in `gui/libs/viui/README.md`
  covering:
  - the crates and their roles;
  - the three ways to build UI;
  - how to run the desktop example;
  - licenses.
- Docs:
  - `docs/specs/28-viui.md` (crate layout, adapters);
  - `docs/guides/viui-guide.md` (desktop quick start);
  - changelog.

## Architecture
- The script is the contract: anything that needs Cellos fails it.

## Related Code Files
- New: `scripts/check-viui-standalone.sh`, `gui/libs/*/LICENSE*`, `gui/libs/viui/README.md`
- Edit: `.github/workflows/ci.yml`, `docs/specs/28-viui.md`, `docs/guides/viui-guide.md`,
  `docs/project-changelog.md`

## Implementation Steps
1. Write the script; run it locally until green.
2. Licenses and README.
3. CI job and docs.
4. Checkpoint.

## Todo List
- [ ] standalone script
- [ ] licenses, README
- [ ] CI job, docs
- [ ] checkpoint

## Success Criteria
- The script passes locally and in CI.
- **Checkpoint:**
  - every gate from phases 01 and 03;
  - the desktop example run;
  - Tier 3 Chrome x86;
  - an independent review of phases 01–05.

## Risk Assessment
- Low. The phase adds a script, files and docs.
  - Risk: the rv64 no_std build in the copy needs Cellos' `.cargo/config.toml` (linker/flags). Mitigation: the
    script builds libraries only (no linking), with `-Z build-std` as the gui CI does.
- Rollback: remove the job and the script.

## Security Considerations
- The license text must match each crate's actual origin; the MPL headers moved in phase 01 must survive.

## Next Steps
A later plan covers a separate repository and crates.io publishing (D2), and web/embedded adapters (D3).
