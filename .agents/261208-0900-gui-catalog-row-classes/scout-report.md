# GUI catalog rows and POLICY.BIN: map for the ADR-0038 Decision 2 amendment

## Summary
- **Catalog.** A catalog row (`Cell`) has six fields. Four kernel paths read them: the boot ceiling, the reviewed launch target, the request layered onto the manifest, and the guest-memory budget. The `trusted_core` flag feeds policy recovery, and the boot and target ceilings are also reached through the GUI launch edges.
- **POLICY.BIN.** The kernel loads and verifies it once during boot, before the scheduler starts and before any Cell spawns. The blob sits inside `kernel_fs.img`, and that image is compiled into the kernel binary, so the policy is not independently updatable.
- **What policy can do today.** It can only narrow: `caps.intersect(p)`. The file has no rollback counter and no end-of-body check. A single key (`FLEET_ROOT_PUBKEY`) verifies it, and the signer can only sign with the dev seed, which is committed in the repo.
- **Method limit.** I had no shell, so I ran no tests, no `git` and no builds. Everything below comes from reading the code.

## 1. Catalog (`kernel/src/catalog.rs`, `kernel/src/catalog/gui.rs`)

**`Cell` struct** (`catalog.rs:69-80`, default `ROW` at `:82-89`):

| Field | Meaning | Read by |
|---|---|---|
| `path` | Install-path key | `find()` `:699` (first match) |
| `request: CapSet` | Authority the path asks for beyond its manifest. `request()` `:705-713` ORs in `LEGACY` (X/M/W = `observe_tasks`, `observe_memory`, `vfs_mutate`, `cap.rs:195`) for non-sandbox paths | `CapSet::with_path_caps` `task/cap.rs:315`; `path_mints_ptrust` `:328` |
| `boot: Option<CapSet>` | Ceiling for a kernel/init spawn (`Spawner::Root`) | `boot()` `:715` → `boot_ceiling::lookup/boot_ceiling` `loader/boot_ceiling.rs:36-42` (unknown path → `EMPTY`) |
| `user_target: Option<CapSet>` | Child ceiling of a reviewed launch edge | `user_target()` `:724` → `reviewed_user_target_ceiling` `launch_profile/targets.rs:15-17` |
| `trusted_core: bool` | Keeps its caps under `DenyAll` | `is_trusted_core` `:747` → `policy.rs:1057` |
| `guest_memory: usize` | VM guest budget, kernel-only, not exported | `governed_spawn.rs:217` → `TaskLaunchState` → cell_quota guest account |

The struct has no path-cap, live-limit or quota fields:
- **Live limits** are a separate table, `task/live_limit.rs:26-30` (`/bin/python` only).
- **Memory quota** is uniform: `cell_quota::default_quota_bytes()` at `governed_spawn.rs:215`.
- **PCI** is keyed by program name, not by row: `PCI_DRIVERS` at `catalog.rs:800`, used by `syscall/dev.rs:558,580` and `authority.rs:122-132`.

**Row sets:**
- `CELLS` `:256`, `gui::GUI_CELLS` `gui.rs:17` (only with `gui-apps`), `TEST_HOOK_CELLS` `:670`, `PHASE04_DRIVER_CELLS` `:678`.
- `production_rows()` `:682` is the core rows chained with the GUI rows.
- `rows()` `:690` adds the fixture rows.
- `GUI_ROW_PATHS` `:39` and `expect_row()` `:63` are `#[cfg(test)]` only. Tests use them to filter out GUI paths in a core build.
- `names_launch_identity` `:743` is a pure prefix/alias rule (`/bin/` and not `/bin/cellbox-ssh`). It reads no row. Its one consumer is `governed_spawn.rs:236`.

**Every kernel consumer of a row:**
- `governed_spawn.rs:137-153`: `requested = manifest|legacy .with_path_caps(path)`.
  - `Root` → `∩ boot_ceiling(path)`.
  - `Ceiling(c)` → `∩ c`.
  - Then `policy::apply` (`:151-152`), skipped only for `Root` while the policy is unresolved.
- `governed_spawn.rs:217`: `find(path).guest_memory`.
- `launch_profile/profiles.rs:13-56` (`init_profile`):
  - `INIT_BOOT_CELLS` → `init_edge()` = `boot_ceiling(target)`.
  - `DEMAND_ENGINES` → `None`.
  - The fixed core list → `init_edge()`.
  - Any other target → `reviewed_user_target_ceiling` ("init-autoload-edge").
- `profiles.rs:66-96`: fixture launcher uses `boot_ceiling`. `:98-126`: cellbox profile uses `user_target`. `:128-171`: hypha and tool-spawn use `user_target`. `:187-190`: `hypervisor_edge` uses `catalog::boot`.
- `launch_profile/gui.rs`:
  - `INIT_BOOT_CELLS` `:20-30`: compositor, fb-console, desktop, chrome, files, terminal, activator.
  - `DEMAND_ENGINES` `:34`: ocel-js, ocel-quickjs, ocel-pdf.
  - `engine_activator_profile` uses `boot_ceiling` (`:58-68`); `app_launcher_profile` uses `user_target` (`:71-77`).
  - Roles are dispatched from `launch_profile/mod.rs:101-103`; init dispatch is at `:119`.
- `policy.rs:1057`: `is_trusted_core`.
- `task/cap.rs:315-336`: `with_path_caps`, `path_mints_ptrust`.
- `loader.rs:65-67`: `legacy_manifestless`, which is a path-suffix rule, not a row.
- Export: `catalog_export.rs:57-70` writes `production_rows()` (`request`, `ptrust`, `boot`, `user_target`, `trusted_core`; not `guest_memory`) into `scripts/catalog.generated.json`. The host test `catalog_export` (`:113-127`) fails when the committed file is stale.
- `scripts/sign-policy.py:136-149` (`kernel_request`) reads that JSON.
- `scripts/check-catalog.py:56-96` requires every `/bin/` path in `config/services.toml` and in `kernel/src/embedded*/manifest.json` to have a row. It also cross-checks pcie_driver rows against `PCI_DRIVERS`. CI runs it at `ci.yml:149-152`.

**GUI rows** (`gui.rs:17-56`). `L` = LEGACY (X/M/W); `NC` = net_resolve+net_connect. Every row has `trusted_core=false` and `guest_memory=0`.

| Path | Constructor | `request` (row) | `boot` | `user_target` | Kernel edge | DEV_POLICY row (`sign-policy.py`) | Role |
|---|---|---|---|---|---|---|---|
| /bin/activator | explicit | ∅ | L+spawn | – | INIT_BOOT_CELLS; init fixed row | yes, spawn=1 (`:162`) | engine-activator |
| /bin/ocel-js | plain | ∅ | L | L | DEMAND_ENGINES | yes, 0 (`:243`) | – |
| /bin/ocel-quickjs | plain | ∅ | L | L | DEMAND_ENGINES; domain_admission | yes, 0 (`:244`) | – |
| /bin/ocel-pdf | plain | ∅ | L | L | DEMAND_ENGINES | yes, 0 (`:245`) | – |
| /bin/chrome | plain | ∅ | L | L | INIT_BOOT_CELLS | **none** | guest-launcher |
| /bin/files | plain | ∅ | L | L | INIT_BOOT_CELLS | **none** | – |
| /bin/terminal | plain | ∅ | L | L | INIT_BOOT_CELLS | **none** | shell-host |
| /bin/desktop | plain | ∅ | L | L | INIT_BOOT_CELLS; autoload | yes (`:238`) | app-launcher |
| /bin/compositor | boot_only | ∅ | L | – | INIT_BOOT_CELLS; services.toml id 5 | yes (`:239`) | – |
| /bin/fb-console | boot_only | ∅ | L | – | INIT_BOOT_CELLS; autoload | yes (`:240`) | – |
| /bin/doom, /bin/window-policy-probe, /bin/robot-dashboard, /bin/viui-demo, /bin/tetris, /bin/tetris-c, /bin/tetris-lua | target | ∅ | – | L | app-launcher / shell / autoload via `user_target` | **none** | – |
| /bin/ocel | explicit | **NC** | L | L+NC | autoload/launcher via `user_target` | yes, NET_CLIENT (`:242`) | – |

Roles come from `config/launch-roles.toml:12-16`.

## 2. POLICY.BIN end to end

**Format** (`policy.rs:33-67`; `sign-policy.py:4-17`):
- Body: `"VPOL"` u32 LE | version u8 (1..8) | flags u8 (bit0 `MAINTENANCE_PERMITTED`, others → Invalid, `:71-72`) | count u16.
- Each entry: `path_len u8 | path | cap bytes`. The stride is 6/9/10/11/15/18/19/21 bytes depending on version (`cap_bytes_for` `:75`).
- v8 order: bio, net, spawn, hyp, mmio, regions, pcie, platform, supervisor, usb, serial, resolve, connect, listen, l2, obs_tasks, obs_mem, vfs_mut, config_write, kms_sign, kms_admin.
- Signature: trailing 64-byte Ed25519 over the body.
- **No sequence, epoch or rollback field.** `parse` returns at `:423` without an end-of-body check, so trailing bytes are accepted. (The Python decoder does reject them, `sign-policy.py:514-515`.) `docs/abi-boundary-records.md:61,99` records both as gap 6.
- **Defaults for fields an old version lacks.** The privileged fields and KSSH decode as `false`. Network, X/M/W and `config_write` decode as **`true`** (`:337-399`).
- **Domain checks.** Region bits must fit 0b1111; new bytes must be literal 0 or 1.

**Load** (`policy::load_from_vifs1`, `:176-236`; called at `main.rs:235`):
- Order: after `fs::init()` (`:227`) and `system_config::load_from_vifs1` (`:229`); before `task::init()` (`:241`), the Platform Cell, and `spawn_trusted_init` (`:581`).
- `cellos_wide` targets only. RV32 never loads a policy.
- Verify-then-parse against `FLEET_ROOT_PUBKEY` (`:117-123`), which is selected by build:
  - Release builds use `OUT_DIR/release-policy.pub`, copied from `CELLOS_RELEASE_POLICY_PUBLIC_KEY`. The build refuses a missing, zero or dev key (`build.rs:156-161`).
  - `dev-policy-key` builds (in `default`, `Cargo.toml:81`) use `DEV_FLEET_PUBKEY`.
  - Other builds use a zero key, so any present blob is Invalid.
- Result is stored as `POLICY: Spinlock<Option<PolicyState>>` (`:171`).
- `self_test()` (`:431`) is a power-on check (`main.rs:490`). Advisory only.

**Narrowing** (`lookup` `:1022`, `decision_to_caps` `:1064`, `apply` `:1147`):
- Loaded with an entry → `Permit(c)` → `caps ∩ c`. Lookup returns the first match; the kernel does not detect duplicates, the signer rejects them (`sign-policy.py:327-329`).
- Loaded without an entry → `NoEntry{loaded}`:
  - Strip P-TRUST if the path mints it.
  - Always strip KSSH.
  - Under `policy-required`, also → `EMPTY` unless trusted core.
- Absent → `NoEntry{false}`. Dev builds stay permissive; `policy-required` builds → `EMPTY` unless trusted core.
- Invalid → `DenyAll` → `EMPTY` unless trusted core.
- Maintenance bypass needs both the `maintenance-mode` build feature and the signed flag (`:1159-1167`).
- `release-posture` implies `policy-required` and `gui-apps` (`Cargo.toml:130`).

**Signer** (`scripts/sign-policy.py`):
- `DEV_POLICY` table `:152-251`.
- Missing columns are padded from the catalog's request (`full_row` `:285-313`).
- Gates: round-trip through the independent decoder; `/bin/vfs` regions; bcm-display; P-TRUST coverage; network rights must match the kernel.
- `sign()` `:553` uses `DEV_SEED=[0x42]*32` only. **There is no CLI path for a release key.** The docstring mentions `--seed-hex`, but argparse (`:576-581`) has no such option.

**Images that carry it:** always as `/POLICY.BIN` in the root of **`kernel_fs.img`** (VIFS1).
- Producers: `assemble-x86-image.py:448-451,639-641`, `lib-bake-policy.sh`, `gen-disk-ci.sh:379,391`, `gen-disk-aarch64-ci.sh:306,316`, `build-*-ci.sh`, `make-hypervisor-fs*.sh`, `build-aarch64-cells.ps1:407-415`.
- `kernel_fs.img` is compiled into the kernel with `include_bytes!` (`dev/ramdisk.rs:10`; `build.rs:298-300`). On x86, `kernel/src/embedded-x86_64/manifest.json` pins its SHA-256 (`build.rs:349-372`) and lists `/POLICY.BIN` (`:15`).
- The policy never lives on the data disk.

**Another positive use of policy:** `domain_admission.rs:197-203`. `browser_engine_policy_permitted` needs a `Permit` entry for `/bin/ocel-quickjs` as the second factor to admit that engine.

## 3. GUI paths outside the kernel
- **`config/autoload.toml:5-15`**: fb-console and desktop, both `after = ["compositor"]`.
- **`config/services.toml:109-112`**: compositor, `service_id = 5`.
- **`kernel/src/embedded-x86_64/manifest.json`**: no GUI paths.
- **Init fixed rows**:
  - `cells/tools/init/src/service_table.rs:88-102` defines the `activator` row (`OCEL_ACTIVATOR`).
  - `libs/boot-config/src/lib.rs:283-310` makes activator and the three engines reserved paths.
- **`scripts/generate-boot-config.py:49-55`**: feature selection for compositor, fb-console and desktop.
- **Image assembly**:
  - `assemble-x86-image.py:170-177` (`gui=True` cells).
  - `gen-disk-ci.sh:407-414` (ocel and engines into kernel_fs), `:478-500` (doom, tetris*, compositor, fb-console as disk rows).
  - `build-aarch64-cells.ps1:284-289`.
  - `build-phase04-qemu-image.sh:59`, `build-x86_64-c2c-lifecycle-ci.sh:48`.
- **GUI submodule**:
  - `gui/cells/apps/desktop/src/apps.rs:23-71` (launch paths).
  - `gui/libs/ocel-service-proto/src/lib.rs:21-22` (engine paths).
  - `libs/wire/src/mime/registry.rs:26-38`.
- **Other kernel GUI knowledge that is not a catalog row**:
  - `task/syscall/authority.rs:618-625`: activator publishes `OCEL_JS`/`OCEL_PDF`.
  - `domain_admission.rs:203,210`: `/bin/ocel-quickjs`.
  - `boot_ceiling/selftest.rs:187,248,278`.

## 4. Existing docs
- **`docs/decisions/0038-manifest-declared-launch-roles.md`**:
  - `:20` says POLICY.BIN can only narrow.
  - `:48` (item 3) says the format must "carry a reviewed ceiling", gated on an amendment.
  - `:61` (Decision 2) defers that amendment.
  - Option B2 (`:30`): a signed blob that grants authority "needs its own anchor, rollback and revocation story".
  - `:6`: any POLICY.BIN version change needs its own Law-1 checkpoint.
- **`docs/decisions/0024-cell-kernel-authority-contract.md:19`** (§3): "No path, service name, signature… alone grants operation authority. Artifact provenance and launch resource ceilings remain mandatory."
- **`docs/abi-boundary-records.md:45,61,99`**: POLICY.BIN is update class O; gap 6 (no sequence, trailing bytes).
- **`abi-boundary-records.md:230-231`** and **`docs/decisions/0034-hosted-cxx-runtime-profile.md:58`**: a proposed POLICY.BIN **v9** `anon_limit_mib` per-path budget row. It is not implemented: `cap_bytes_for` stops at 8. It is the only prior design for policy carrying a non-narrowing value.
- I found no doc on a "signed catalog".

## 5. Host tests
- **`catalog.rs`**:
  - `ethernet_ids_belong_to_their_driver_program_only`
  - `launch_identity_needs_a_non_alias_install_path`
  - `every_install_path_has_at_most_one_row`
  - `gui_row_paths_name_exactly_the_gui_rows`
  - `class_drivers_cannot_claim_each_other`
- **`catalog_export.rs`**: `catalog_export`.
- **`policy.rs`** (`:1258+`):
  - `boot_self_test_holds_on_host`
  - `v7_entry_round_trips…`, `pre_v7_permit…`, `v6_entry…`, `pre_v6…`, `malformed_observe_mutate…`
  - `v5_entry…`, `v4_permit…`, `malformed_network…`
  - `v8_entry…`, `pre_v8…`, `loaded_policy_without_a_row…`
  - `narrowing_audit_bits…`
  - `signer_v8_output_decodes_with_kernel_rule` (`:1617`): runs `sign-policy.py` and filters with `expect_row`.
- **`launch_profile/tests.rs`**:
  - `engine_edges_belong_to_the_engine_activator_alone` `:44`
  - `init_launches_the_cells_that_left_it_on_their_boot_rows` `:86`
  - `guest_launcher_can_launch_only_its_hypervisor…` `:262`
  - `init_autoload_keeps_reviewed_application_ceiling…` `:1063`
  - `shell_host_owns_exactly_one…` `:1122`
  - `every_pre_annex_target_row_keeps_observe_mutate` `:1282`
  - `every_pre_annex_boot_row_keeps_observe_mutate` `:1457`
  - `core_kernel_has_no_gui_row_or_edge` `:2043`
  - `each_role_reaches_exactly_its_reviewed_edges` `:2121`
  - `a_role_holder_gets_no_edge_from_its_program_name` `:2194`
- **`task/cap.rs`**: `path_requests_follow_the_reviewed_grant_table` (~`:725`, `/bin/ocel` NC).
- **`memory/cell_quota.rs`**: `every_account_bound_fits_the_byte_field` (~`:878`).
- **Boot-time check, not a host test**: `boot_ceiling/selftest.rs::run`.
- **Python**:
  - `scripts/test_assemble_x86_image.py` (`:272,333`)
  - `tests/integration/fixtures/build-incomplete-policy.py`
  - `scripts/check-catalog.py` (CI)
- **Core feature set**: run by `scripts/test-kernel-core.sh` (`Cargo.toml:89-90`).

## Risks for "catalog rows from signed data"
1. **Timing is fine today.** The policy is resolved before init, the Platform Cell or any GUI Cell spawns (`main.rs:235` vs `:241`/`:581`), and it comes from the VIFS1 ramdisk, not from `/bin/vfs`. Moving rows into disk-resident storage (CellosFS or P2) would break this: init's edges and boot ceilings need rows before the VFS is up.
2. **It does not decouple the GUI from the kernel build.** POLICY.BIN lives in `kernel_fs.img`, which is compiled into the kernel and digest-pinned on x86. A GUI row change still means a new kernel binary unless the carrier moves.
3. **Anchor reuse.** One `FLEET_ROOT_PUBKEY` would verify both narrowing and granting. The dev seed is public and `dev-policy-key` is on by default, so in default builds anyone can forge a policy. Harmless while policy only narrows (apart from the maintenance flag and the quickjs factor). Once policy carries ceilings, a forged blob grants authority. ADR-0038 B2 asks for a separate anchor.
4. **Rollback.** There is no epoch, and the kernel accepts trailing bytes. An old, validly signed blob can be replayed to restore a revoked ceiling.
5. **Fail-closed inversion.** Today an absent policy is permissive in dev, and a loaded policy without an entry keeps ordinary caps. Granting rows need the opposite: absent or invalid must mean no row (`boot()` returns `None`, so the ceiling is `EMPTY`). Also, under release `policy-required`, today's DEV_POLICY already has no rows for chrome, files, terminal, doom, window-policy-probe, robot-dashboard, viui-demo and tetris*. A loaded policy without an entry gives `EMPTY`, so those Cells get nothing in release.
6. **Old-version decode widens.** Pre-v5/v6/v7 entries decode network, X/M/W and Q as `true`. A ceiling-carrying format must not reuse these per-field defaults.
7. **Per-path and no-union invariant.**
   - `find()` returns the first match and core rows come first. A signed row for a core path would be silently ignored or shadowed; the kernel must reject it, not take the first.
   - The kernel parser does not reject duplicate paths; only the signer does.
8. **`request` is authority too.** `/bin/ocel`'s NET_CLIENT request comes from its row. If the row leaves the kernel, `request()` falls back to LEGACY only, and ocel loses its network rights unless the signed data carries the request. `trusted_core` and `guest_memory` are kernel-only and must stay out of, or be forbidden in, signed GUI rows. Both are 0 or false for every GUI row today.
9. **No release signing path.** `sign-policy.py` cannot sign with a release key. A release kernel would therefore see every assembled POLICY.BIN as Invalid and fall to `DenyAll`.
10. **Program names stay in the kernel even after the rows move.** `INIT_BOOT_CELLS`/`DEMAND_ENGINES`, `authority.rs` OCEL publication, the `domain_admission` quickjs path, init's `FIXED_PATHS`, `check-catalog.py` (which needs a row for compositor in `services.toml`) and the `catalog.generated.json` export all name GUI paths and would need updating.