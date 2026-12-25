# Phase 10: Release 0.3.0 (owner gate)

## Context Links
- [plan.md](plan.md) · `.agents/261210-viui-hardening/phase-06-packaging-and-split.md` (steps 9–11)

## Overview
Publish the eight crates as 0.3.0 once groups 1–3 are in, then switch Cellos to them.

## Key Insights
- A crates.io version cannot be deleted; this is the irreversible step of the plan.
- The `__lps` ABI constant names the generated-code shape that 0.3.0 commits to.

## Requirements
- API review of `lipos` (public items, `non_exhaustive`, docs) after phases 01–07; `cargo public-api` diff
  recorded in the phase results.
- `ABI_V1` documents the final generated-code shape (unpublished changes before this point need no bump).
- CHANGELOG for 0.3.0.
- Owner runs `cargo publish --workspace` (credentials stay with the owner).
- Cellos switch (261210 phase 06 steps 10–11): `lipos = "0.3"`, `[patch.crates-io]` for co-development,
  remove the `gui/` copies and the Cellos-side Lipos CI; fix `CONTRIBUTING.md`; Spec 23 ledger amendment.

## Architecture
No new code; release and integration.

## Related Code Files
- all `Cargo.toml`, `CHANGELOG.md`, `docs/`; in Cellos: `gui/Cargo.toml`, `gui/cells/**/Cargo.toml`,
  `.github/workflows/ci.yml`, `scripts/app_tier_acceptance/*`, `scripts/gen-tier1-closure.py`.

## Implementation Steps
1. API review and fixes.
2. CHANGELOG, version check, `scripts/check.sh`.
3. Owner sign-off; owner publishes.
4. Cellos switch and its lanes.

## Todo List
- [x] API review ([report](reports/api-review-0.3.0.md), baseline `reports/public-api-0.3.0/`)
- [x] CHANGELOG (`CHANGELOG.md`, 0.3.0 unreleased)
- [ ] owner sign-off + publish
- [ ] Cellos switch

## Success Criteria
- `cargo publish --dry-run --workspace` green on stable; tests green on 1.88.
- After publish: Cellos builds from crates.io; `lipos-managed-surface` and phase04 GUI lanes pass.

## Risk Assessment
- Irreversible publish. Mitigation: dry-run, API diff review, owner gate.
- Rollback after publish: yank only.

## Security Considerations
Publishing credentials never enter CI or the agent environment.

## Next Steps
Follow-up plans: group 4 widgets (`Switch`, `SpinBox`, `TabWidget`, `GridLayout`, image decoding) and the
`lipos-wgpu` backend on Canvas v2.
