# Phase 03 — Signer assigns roles from one reviewed table

## Context Links
- [plan.md](plan.md); [scout-report.md](scout-report.md) §2 "Signer tools", §4, §"unsafe" 3, 7

## Overview
The signer writes `__ViCell_role` from a reviewed table, strips any crate-supplied copy, and
every lane that ships a GUI launcher signs through it.

## Key Insights
- `scripts/sign-cell.py:250-280` already strips and re-adds `__ViCell_image`; the role uses the
  same objcopy pass.
- `_X86_DESKTOP_SIGNED` (`scripts/cellos_sign/signing.py:77-81`) lacks `service-activator`;
  gen-disk and aarch64 lanes sign it another way.

## Requirements
- `config/launch-roles.toml`: `artifact = "role"` rows: `desktop = "app-launcher"`,
  `terminal = "shell-host"`, `chrome = "guest-launcher"`, `service-activator = "engine-activator"`.
- Unknown role value or unknown artifact in the table: signer refuses. Artifact absent: no section.
- An input ELF that already has `__ViCell_role` loses it before signing.
- Python mirror of `LaunchRole.from_bytes` in `scripts/cellos_sign`.

## Architecture
`sign-cell.py` → `role_for(artifact)` → `--remove-section __ViCell_role` → `--add-section` →
sign. `tools/check_elf` reports the role.

## Related Code Files
- `scripts/sign-cell.py`, `scripts/cellos_sign/{cli.py,signing.py,elf_manifest.py}`
- `scripts/test_cellos_sign.py`, `tools/test_check_elf.py`
- `scripts/gen-disk-ci.sh:156,194,505`, `scripts/build-aarch64-cells.ps1:195,289`,
  `scripts/assemble-x86-image.py`, `scripts/lib-sign-cells.sh`
- New: `config/launch-roles.toml`

## Implementation Steps
1. Table + loader + validator; `sign-cell.py` writes/strips the section.
2. Inventory every route that signs the four artifacts; route them through the table.
3. Python tests: role written for listed artifacts, none for others, crate-supplied section
   stripped, bad table refused.

## Todo List
- [ ] table  - [ ] signer  - [ ] route inventory  - [ ] tests

## Success Criteria
`python3 -m pytest scripts/test_cellos_sign.py tools/test_check_elf.py`; `readelf -p __ViCell_role`
on the four signed artifacts of one x86 desktop image build shows the expected value.

## Risk Assessment
Low-medium: the assembler SHA pin (`X86_CANDIDATE_RECIPE_SHA256`) and any rust-std approval pin
may need a reviewed re-pin. Rollback: revert; kernels without phase 04 ignore the section.

## Security Considerations
The table is authority-bearing: CODEOWNERS/review the same as `signing.py` route tables.

## Next Steps
Phase 04.
