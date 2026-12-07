# ADR-0038 B1 groundwork: where launch roles come from today

Today a launch edge is chosen by the caller's signed **program name**. The signer takes that name from the artifact file name. It is not a manifest field, and the task name is never used. The signed cell manifest is a fixed 16-byte v2 record with no spare room for a role. The kernel converts it into a capability set when the cell is launched and then throws the record away. A `launch_role` field needs four things: a version bump, a new per-task field, a rule that the role is believed only when the signature verified (as is already done for the image name), and a signer-side review of which crates may claim a role.

## 1. Where `CallerLaunchState` is built and where `caller.name` comes from

**The two places that build it:**
- `kernel/src/task/syscall/spawn.rs:319-354` `authorize_launch_edge`. It calls `caller_launch_state(caller_id)` and falls back to `"<unknown>"` with no rights. It is used by:
  - `spawn_from_path` (`:779`, `LaunchRoute::Path`)
  - `spawn_from_elf` (`:884`, `Elf`)
  - `spawn_pinned` (`:960`, `Pinned`)
  - `spawn_from_mem` (`:1056`, `Mem`)
  - `spawn_replacement` (`:1298`, `Path`)
  - `session_launch_request` (`:356-361`), which `kernel/src/ipc/cell_session.rs:3104` calls.
- `kernel/src/task/launch.rs:654-668` `SessionPublication::current()` repeats the check at commit time under SCHEDULER. It uses `launch_identity_in` and then `authorize(...)`, and checks that `granted ∩ child_ceiling == granted`.
- A test-only constant `SHELL` is in `kernel/src/loader/boot_ceiling/selftest.rs:19`.

**Where the name comes from** (`spawn.rs:300-317` `launch_identity_in`, wrapped by `caller_launch_state` at `:119-125`):
```rust
if init_tid != 0 && task.root_tid == init_tid { "init" } else {
  sched.tasks.get(&task.root_tid).filter(|root| root.launch_named)
    .and_then(|root| root.image()).filter(|image| image.is_signed())
    .and_then(|image| from_utf8(image.name()).ok().map(String::from)).unwrap_or_default()
```
- **Task fields used** (`kernel/src/task/tcb.rs:298-306`):
  - `image: Option<ImageIdentity>`: private, and written only once by `bind_image` (`:627-640`).
  - `launch_named: bool`.
  - Threads use their Cell root's identity.
- **How the fields are set** (`kernel/src/loader/governed_spawn.rs:97, 229-235`):
  - `image = image_name_section::measured_identity(elf, digest, signature.is_some())`.
  - `launch_named = request.kernel_resolved_path && catalog::names_launch_identity(path)`. The path must start with `/bin/` and must not be in `IDENTITY_ALIASES` = `["/bin/cellbox-ssh"]` (`kernel/src/catalog.rs:735-745`).
  - Both are copied onto the task in `kernel/src/task/launch.rs:208-212` and `:582-585`.
  - Which routes can name the child (`spawn.rs:98-108` `names_child`): Path and Pinned, or ELF/Mem bytes from trusted init. Any other caller's ELF or Mem bytes give an empty identity.
- **The name itself** is the `__ViCell_image` section, which `kernel/src/loader/image-name-section.rs:16-45` reads. It is believed only when `verified`. If the section is duplicated, `NOBITS`, out of bounds, or not a valid name, it counts as absent. The value must match `[a-z0-9_-]{1,24}` (`libs/abi/src/cell-image.rs:40-54`).
- **The signer writes the name, not the crate.** `scripts/sign-cell.py:92-101` `image_name_for` uses the basename of the signed artifact with the `service-`, `app-` or `driver-` prefix removed. `:250-280` passes `--remove-section=__ViCell_image` and then adds a new one, so only the signer decides names. The GUI artifacts map like this:

  | Artifact signed | Signed name |
  |---|---|
  | `service-activator` | `activator` |
  | `desktop` | `desktop` |
  | `terminal` | `terminal` |
  | `chrome` (bin of `app-chrome`) | `chrome` |
- **The task name is only the path basename** (`governed_spawn.rs:187`, `name = path.rsplit('/')...`). It is never authority.
- **The dispatch:** `kernel/src/loader/launch_profile/mod.rs:61-133`, `match caller.name { ... }`. The GUI arms are at `:69`, `:87-90` and `:96-97`. The edge functions are in `launch_profile/gui.rs`: `activator_profile` (Path|Elf to `DEMAND_ENGINES`, `requires_lifecycle_authority=true`), `desktop_profile` (Path|Elf to `reviewed_user_target_ceiling`), `chrome_profile` (Path to `HYPERVISOR` only) and `terminal_profile` (Path to `/bin/cellbox` with `SHELL_EDGE`).

## 2. What a signed cell manifest is today

**ELF sections:**

| Section | Contents | Source |
|---|---|---|
| `__ViCell_manifest` | Capability manifest | `declare_manifest!` in crate source |
| `__ViCell_sig` | 64-byte Ed25519 signature, `SHT_PROGBITS` | Signer |
| `__ViCell_image` | Program name | Signer |
| `__ViCell_syscalls` | u64 syscall allowlist | Crate (`governed_spawn.rs:162`) |
| `__ViCell_cluster` | First byte = cluster mode | Crate (`governed_spawn.rs:24-30`) |

**Manifest layout** (`libs/abi/src/manifest.rs:11-22, 47-63`; 16 bytes, little-endian):
```
0-3 magic 0x5649_4345 | 4 version=2 | 5 tier (PROTECTION_CLASS_*, 0xFF=LEGACY) | 6-7 flags u16 | 8-11 cap_args_off (RESERVED=0, "do not repurpose") | 12-15 reserved=0
```
- The flags are block_io, network, spawn, gpio, uart, hypervisor, part_data, part_lfs, can, adc, i2c and spi, with mask `0x0FFF`. They are defined in `libs/abi/src/manifest_flags.rs`.
- Cells embed it with `declare_manifest!` (`libs/abi/src/manifest_macro.rs`), a `#[link_section = "__ViCell_manifest"]` static.

**Kernel parsing:**
- `kernel/src/loader/manifest_section.rs:25-62` `classify` returns `Absent`, `Valid{manifest, version}` or `Malformed`. It accepts only an 8-byte v1 record or a 16-byte v2 record, and treats a duplicate or `NOBITS` section as malformed.
- `libs/abi/src/manifest_parse.rs:23-89` `CellManifest::from_bytes` checks the exact length, the magic, the tier range, the flags mask, and that `cap_args_off` and `reserved` are zero.

**Signature:**
- `kernel/src/signing.rs` provides `extract_sig` (`:150-159`), `signature_range` (`:173-194`, exactly one `PROGBITS` section of 64 bytes) and `verify_cell_with_key` (`:198-222`). The signed message is every byte of the ELF except those 64 bytes, so the manifest and image sections are covered.
- The trust anchor is chosen by feature: `dev-signing-key` (public seed `[0x43]*32`), `release-signing-key`, or the `phase02` private key (`:36-73`).

**Signer tools:**
- `scripts/cellos-sign`, entry point `scripts/cellos_sign/cli.py`. It is the only allowed signing route and runs the F1/F5 checks plus the tier gate `tier_class.elf_gate` (`cli.py:147`).
- `scripts/sign-cell.py` is the low-level signer. It refuses to sign unless the `_CHECKED` sentinel is set or `--unchecked-dev-signature` is passed.
- Image lanes call `scripts/lib-sign-cells.sh` `sign_cells`.
- `scripts/cellos_sign/signing.py:68-81` holds the per-route allowed binary sets. `_X86_DESKTOP_SIGNED` contains `desktop`, `terminal`, `chrome` and `ocel` but **not** `service-activator`. That is worth checking.
- `scripts/cellos_sign/elf_manifest.py` and `tools/elf_manifest.py` are Python copies of the kernel classifier.

**The kernel's admission order** (`governed_spawn.rs:47-237` `prepare_gated`):
1. Classify the manifest (`:56-67`). Malformed is denied with audit code 1. **This happens before signature verification.**
2. Verify the signature if one is present (`:71-87`). A failed verify is denied. A verified cell is a domain only if its class is FFI or UNTRUSTED.
3. If there is no signature: denied under `browser-engine-profile` or in release posture (`unsigned_admitted()==false`, `signing.rs:79-81`); otherwise admitted as Tier 2 (`:88-106`).
4. Build the image identity, believed only when `verified` (`:111`).
5. Deny any manifest with privilege flags whose path is not under `/bin/` (`:122-130`).

**Every manifest field the kernel reads, and what ends up on the task:**

| Field | Read at | Stored after spawn |
|---|---|---|
| flags | `CapSet::from_manifest` (`kernel/src/task/cap.rs:248-305`) | Only the final `granted` CapSet, via `state.granted.apply_to(&mut task)` (`launch.rs:217`, `:580`) |
| tier / protection class | `is_domain` (`:83-86`), x86 PKU key via `granted_protection_class` (`:171-180`) | `task.pku_key` / `pku_value`, and `is_domain` (domain binding) |
| `declares_any_privilege()` | `/bin/` check (`:122`) | Nothing |
| version | Only the boot fixtures | Nothing |

The record itself is **not kept** on the task. Of everything measured at launch, the only fields kept per task are `image` (digest, anchor, name) and `launch_named` (`launch.rs:23-31` `StagedMeasurement`).

## 3. Closest precedent and how the manifest is versioned

**Precedent: capability requests.** The manifest flags are a *request* that the kernel always narrows:
```rust
let requested = manifest.map(CapSet::from_manifest).unwrap_or_else(|| legacy_path_caps(path)).with_path_caps(path);
Spawner::Root => requested.intersect(boot_ceiling(path)), Spawner::Ceiling(c) => requested.intersect(c)
granted = policy::apply(path, tid, bounded)   // POLICY.BIN can only narrow
```
(`governed_spawn.rs:132-149`). `boot_ceiling` is per path and fails closed to `EMPTY` (`kernel/src/loader/boot_ceiling.rs:1-43`). A launch edge's `child_ceiling` is another intersection operand (`Spawner::Ceiling`).

The other precedent is `declares_any_privilege` requiring `/bin/`: the install path can veto what a manifest claims. A role should get the same two gates:
- the role is valid only from a kernel-resolved `/bin/` path that is not an alias (the same condition as `launch_named`);
- the role maps to a kernel-constant ceiling, never one supplied by the manifest.

**Versioning:**
- `MANIFEST_VERSION=2` and `MANIFEST_VERSION_V1=1` (v1 is upcast).
- An unknown version, a wrong length, unknown flag bits, or non-zero reserved bytes make the manifest Malformed, and the spawn is **denied before the task is created** (`manifest_parse.rs:68-74`: "a future field must not be silently ignored by a kernel that predates it").
- `cap_args_off` is reserved for a future `__ViCell_cap_args` section.

So adding a role means either:
- a v3 record with a new length, which needs new `(len, version)` arms in `manifest_section.rs:50-54`, `from_bytes`, both Python copies and `tools/elf_manifest.py`; or
- a separate signed section, like `__ViCell_image`.

Either way an old kernel refuses the new form. That fails closed, but it breaks images that mix old and new versions.

## 4. How GUI cells get their manifest and signature at build time

- **No Cargo metadata sets the manifest.** There is no `[package.metadata.cellos]` (`grep` found none in `gui/`). Each cell declares it in source:

  | Cell | Manifest declaration |
  |---|---|
  | `gui/cells/apps/desktop/src/main.rs:31` | `abi::declare_manifest!(block_io = false, network = false, spawn = false)` |
  | `gui/cells/apps/terminal/src/main.rs:39` | `(…, spawn = true)` |
  | `gui/cells/apps/chrome/src/main.rs:34` | `(block_io = true, network = true, spawn = true)` |
  | `gui/cells/services/activator/src/main.rs:20` | `(…, spawn = true)` |
- **Package names**, which feed the signed image name:
  - activator: `service-activator`
  - desktop: `desktop`
  - terminal: `terminal`
  - chrome: package `app-chrome`, bin `chrome`
- **Build and sign:**
  - `scripts/gen-disk-ci.sh:156, 194, 505` builds `-p service-activator`, signs it and installs it as `/bin/activator` (`add_row "$REL/service-activator" "/bin/activator"`).
  - `scripts/build-aarch64-cells.ps1:195, 289` does the same.
  - `scripts/build-cloud-images.sh:105` signs `ocel`.
  - `scripts/assemble-x86-image.py` signs through `cellos_sign` (`QUALIFIED_ROUTES`).
- **`scripts/check-catalog.py` never reads ELF manifests.** It compares the kernel catalog export against `config/services.toml` and `kernel/src/embedded*/manifest.json`, which are image file lists (`:56-66`).
- **`scripts/sign-policy.py` never reads ELF manifests.** It signs the per-path `POLICY.BIN` (VPOL v8). `/bin/activator` is a row there (`:162`: spawn only), and its comment at `:159-161` mentions the activator. It narrows; it never grants.

## 5. How `authority.rs` identifies the activator for `OCEL_JS` / `OCEL_PDF`

`kernel/src/task/syscall/authority.rs:617-637` (`register_service`, under `#[cfg(feature = "gui-apps")]`):
```rust
if matches!(service_id, OCEL_JS | OCEL_PDF) && flags == 0
    && caller_launch_state(caller_id).is_some_and(|(identity, _, _)| identity == "activator")
{ let Some((_, cell_id, generation)) = launched_child(caller_id, tid) else { return Err(PermissionDenied) }; ... }
```
It uses the same identity as section 1, compared as a string to `"activator"`. The target must also be a live root that this caller spawned (`launched_child`, which uses `Task::spawner` from `tcb.rs:311-315`). The same pattern for `MACHINE_PIN`/`machine-pin` is at `:604-614`, and it is not GUI. The catalog comment for `/bin/activator` is at `kernel/src/catalog/gui.rs:18-29`.

## 6. Host tests that cover manifest parsing, signature and identity

| File | Tests |
|---|---|
| `libs/abi/src/manifest_tests.rs` | `hardware_bus_flags_are_distinct_and_queryable`, `parser_preserves_i2c_and_spi_bits`, `protection_class_aliases_match_legacy_tier_constants`, `protection_class_accessor_matches_tier_accessor_and_layout` |
| `libs/abi/src/manifest_compat_tests.rs` | `v2_layout_and_aliases_remain_byte_identical`, `every_flag_round_trips_in_its_supported_version`, `parser_requires_exact_versioned_record_boundaries`, `deterministic_mutation_corpus_is_bounded_and_panic_free` |
| `libs/abi/src/cell-image-tests.rs` | `signed_record_round_trips_and_matches_only_its_name`, `unsigned_image_never_matches_a_program`, `constructor_refuses_unknown_anchor_and_bad_names`, `decode_is_strict`, `image_names_are_lowercase_and_bounded` |
| `kernel/src/loader/image-name-section.rs` (`#[cfg(test)]`) | `single_valid_section_is_the_name`, `absent_duplicate_nobits_or_invalid_declares_nothing`, `unsigned_image_named_sshd_carries_no_name`, `verified_image_carries_its_name_under_this_kernels_anchor` |
| `kernel/src/signing.rs` | `anchor_tests::release_key_never_reports_the_dev_anchor`, `tests::split_verification_matches_one_shot_at_every_offset` |
| `kernel/src/task/syscall/tests.rs` | `raw_shutdown_is_accepted_only_for_the_signed_shutdown_image` (`:504`, also checks `caller_launch_state` identities), `register_service_admits_machine_pin_only_for_inits_machine_pin_child`, `register_service_admits_engine_ids_only_from_the_activator_for_its_child` (`:1491`), `register_service_refuses_engine_ids_in_a_core_kernel` (`:1568`). Fixture helper: `with_launched_children` (`:1400`). |
| `kernel/src/task/cell-image.rs` | `bound_identity_is_immutable`, `unmeasured_root_has_no_identity`, `supervisor_is_answered_only_for_named_launches` |
| `kernel/src/loader/launch_profile/tests.rs` | About 35 tests. `caller(name, …)` helper at `:10`. GUI-relevant: `engine_edges_belong_to_the_activator_alone` (`:27`), `only_init_the_shell_and_chrome_reach_the_hypervisor` (`:161`), `chrome_can_launch_only_its_hypervisor_with_its_own_authority` (`:218`), `terminal_owns_exactly_one_capability_free_cellbox_path_edge` (`:1061`), `core_kernel_has_no_gui_row_or_edge` (`:1971`) |
| Python | `scripts/test_cellos_sign.py` (tier and manifest gate, e.g. `test_a_hand_written_manifest_section_reads_as_tier_one`, `test_ffi_and_untrusted_manifests_pass`); `tools/test_check_elf.py::test_malformed_manifest_and_metadata_are_nonzero` |

These are not host tests: `kernel/src/loader/manifest_section_tests.rs` runs at boot on bare metal (`run_all`), and so do the `extract_sig` cases in `kernel/src/loader/elf_tests.rs`. `task/manifest_v2_selftest.rs` is also a boot self-test.

## What could make a manifest-declared role unsafe

1. **The manifest is parsed before the signature is checked, and unsigned cells still use it.** In dev and test posture, `unsigned_admitted()` is true and an unsigned ELF's manifest still drives `requested` (`governed_spawn.rs:56, 88-106, 132`). The role must be believed only from a verified image, the way `measured_identity(…, verified)` handles the name. Store it in `ImageIdentity` or `StagedMeasurement`, not in a separate path.
2. **Route and path laundering.** A role must also need `launch_named`: a kernel-resolved `/bin/` path that is not in `IDENTITY_ALIASES`. Otherwise a signed launcher's bytes sent through `SpawnFromElf`/`Mem` by another caller, or copied under `/home`, would carry the role. Today's identity code already blocks this (`spawn.rs:98-108`, `catalog.rs:735-745`).
3. **Who chooses the value moves to the cell author.** The signer *rewrites* `__ViCell_image` from the artifact name. A manifest field comes from crate source (`declare_manifest!`), and the signer passes it through unchanged. So a role is only as reviewed as the signer's gate. Nothing in `cellos_sign` checks a role today; `tier_class.elf_gate` checks only the protection class. A role allowlist (role → reviewed artifacts) is needed in `cellos_sign`, or the signer should inject the role the way it injects the name.
4. **The dev anchor's seed is public** (`cell-image.rs:12-14`, `signing.rs:36-40`). Under `ANCHOR_DEV` anyone can sign any role, the same as any name. Consider tying role validity to the anchor class.
5. **There is no room in v2.** `cap_args_off` and `reserved` must be zero and are marked "do not repurpose". A new record version is rejected as Malformed by older kernels and by the Python copies, which fails closed but breaks mixed images. The role is also not stored on the task today, so it needs a new field written once, like `bind_image`, and `launch_identity_in` must expose it next to the name. That covers both callers: `authorize_launch_edge` and `SessionPublication::current`.
6. **The activator's service-publication right uses the same name string** (`authority.rs:626`). Under B1 it should move to the `engine-activator` role. Otherwise the name stays in the kernel's trusted computing base.
7. **Possible signing gap.** `_X86_DESKTOP_SIGNED` (`scripts/cellos_sign/signing.py:77-81`) lists no `service-activator`, but gen-disk and aarch64 lanes ship it. Check which lanes actually sign it.