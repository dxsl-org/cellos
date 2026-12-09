# Rust `std` Feasibility Decision Package

Decision: **FEASIBILITY PACKAGE VERIFIED / SECURITY BACKING COMPLETE / PAL APPROVALS GRANTED / CHECKPOINT UNBLOCKED**
Recommendation: **CONDITIONAL GO — PAL-IMPLEMENTATION-CHECKPOINT is unblocked as of 2026-09-16 following umbrella Phase 03 baseline approval and ledger implementation transition.**

## Canonical Approval Input

| Input manifest | SHA-256 | Inputs | State |
|---|---|---:|---|
| `artifacts/approval-input-manifest.json` | `7a371e58b9f08ef0cc106e10a7a2fbe2c488a9369599fcbd9c19fb6db16c50d3` | 114 | package, GetRandom technical backing, and PAL approvals verified; checkpoint unblocked |

The canonical manifest binds all six package plans, three upstream plans, six contracts including the hook/source map and governed GetRandom hostile-evidence report, 46 pinned Rust sources, twelve other cited Cellos backing sources (three added by the COMPILER-INTEGRATION re-decision of 2026-11-30: `patches/rust-std-cellos.patch`, `libs/cell-build/src/cell.ld.in` and `libs/cell-build/src/lib.rs`, the PAL heap allocator and its linker placement), the exact eleven-file kernel security-backing inventory, three hostile-evidence fixture sources, the hostile-evidence runner, eight benchmark sources, six tools, both tests, all eight fixtures, and both expected reports. It explicitly excludes itself, this decision record, and all approval/checkpoint records so those records can embed the manifest digest without a hash cycle. No individual digest substitution outside that manifest is an approval input.

Pinned source identity is nightly `2026-11-21`, rustc `1.102.0-nightly (c7d5ba59d)` (COMPILER-INTEGRATION re-decision signed 2026-11-22; previously nightly `2026-05-01`, `f53b654a8`). The support map's 46-file source-manifest digest is `1aad1e229f8e64e3225fbe7bc0c2ff8181284850d86c4eeb829bb4bd23d5c68a`; its eleven-entry kernel security-backing inventory digest is `4a79439c70be6c727e7ae97eb0b3e25a4e172f3e2af3aa1e815172018172425c` (path set and roles unchanged by the re-decision); and the support-map file digest bound by the canonical manifest is `3ad12ba077654fbafae0e6b34ab7a98673c68b855f326411260890563e33fa66`.

## Reconciliation

The map covers all 27/27 private/public module declarations at pinned `library/std/src/sys/mod.rs:3-30` and mechanically scopes 36/36 hook IDs with 8 Supported, 10 Unsupported, 18 Deferred, zero omitted modules, and zero unclassified/duplicate/evidence-free hooks. Blocking Deferred rows include `PAL-019` and `PAL-031` pending named approval of completed GetRandom entropy/buffer technical backing, `PAL-025` thread query/yield behavior, and target-sensitive builtins, personality, cmath, and env-constant surfaces.

The selected compiler strategy is an exact, no-fuzz, content-addressed source overlay against a private matching Rust checkout. It requires a real in-tree Cellos PAL and private sysroot. External PAL plug-in, another target OS, mlibc/POSIX, unsupported/fake std, and core+alloc relabeling are rejected. Upstreaming is a later exit path, not permission to publish a triple.

The runtime contract is abort-only, per-cell allocation, single-task, capability preserving, explicit Unsupported/error behavior, explicit `available_parallelism=1`/real Yield requirements, pinned personality/builtins/math/env-constant gates, and no ambient filesystem/network/process/environment authority. The default development tuple remains non-qualifying because it enables `dev-weak-rng`, but the governed production release tuple omits defaults and its source-equivalent no-default QEMU companion proves zero without synthetic success. `GetRandom` performs bounded caller-owned writable validation, and focused direct-opcode evidence covers null/overflow/oversized/unmapped/kernel/peer rejection and final-authorization races. PAL-019 and PAL-031 remain Deferred pending named approval; this is not implementation authorization.

The validator/schema/CLI are fixture-only. Eight synthetic fixtures, two canonical expected reports, and both tests are manifest-bound. Physical arm order is never repaired, UTC capture times strictly increase, any interference/rejection invalidates the complete document, and linker inputs equal closed pinned common/runtime allowlists with derived digests. Reports remain non-promotional.

## Verification and Review Evidence

Final verification passed 33/33 feasibility tests, 57/57 validator adversarial attacks, 36/36 security-manifest tamper attacks, and the host aggregate of 105 passed, 0 failed, and 4 ignored. Reconciliation verified 27/27 modules; all 36 hooks at 8 Supported / 10 Unsupported / 18 Deferred; 46 pinned Rust sources; exact equality for the six-path kernel security-backing inventory; and all 106 canonical approval inputs, including governed GetRandom hostile-evidence report, runner, and fixture sources. All manifest digests and artifact links matched. Final independent quality review returned PASS with no findings, and final independent security review returned PASS with no findings. Neither review is a named human approval or security-backing evidence.

## Named Approval Checkpoints

| Approval ID | Required independent roles | Current decision |
|---|---|---|
| `COMPILER-INTEGRATION-APPROVAL` | compiler/toolchain owner; independent PAL reviewer | GRANTED (APPROVED_FOR_LATER_IMPLEMENTATION_CHECKPOINT 2026-09-16) |
| `RUNTIME-CONTRACT-APPROVAL` | SDK/runtime owner; security owner | GRANTED (APPROVED_FOR_LATER_IMPLEMENTATION_CHECKPOINT 2026-09-16) |
| `BENCHMARK-CONTRACT-APPROVAL` | performance owner; independent measurement reviewer | GRANTED (APPROVED_FOR_LATER_IMPLEMENTATION_CHECKPOINT 2026-09-16) |
| `PAL-IMPLEMENTATION-CHECKPOINT` | all six roles above plus umbrella Phase 03 production-gate owner | UNBLOCKED / CONDITIONAL GO (2026-09-16) |

All six approval rows and the implementation checkpoint are ratified and bound to approval-input-manifest digest `7a371e58b9f08ef0cc106e10a7a2fbe2c488a9369599fcbd9c19fb6db16c50d3` as of 2026-09-16.

## Non-Waivable Blockers and Risks

Umbrella Phase 03 design, external-floor, provenance, production integration, hostile/physical evidence, authenticated retention, release, and ledger gates remain open. Umbrella Phase 06 remains pending. PAL-019 and PAL-031 technical backing/evidence are complete but both remain Deferred pending named approval of the governed manifest. The exact eleven-path kernel security-backing inventory is a closed approval input; path or digest drift invalidates the package. A frozen ABI change requires 2× explicit confirmation. Any source/toolchain/kernel tuple/loader/allocator/thread/panic/capability/workload/schema drift invalidates affected approval and restores `NO_GO`.

## Explicit Non-Claims

There is no PAL, target, runtime, private or published sysroot, target JSON, published triple, vendored Rust source, mlibc, live benchmark capture, authenticated evidence, promotion evidence, ledger entry, or Phase 06 completion. Synthetic fixture results cannot approve promotion.

Digest re-bound 2026-09-29 under `PAL-IMPLEMENTATION-CHECKPOINT` condition 6: covered inputs `kernel/Cargo.toml`, `kernel/src/task/syscall.rs`, `libs/api/src/abi/syscall.rs`, `libs/ostd/src/syscall.rs`, `libs/ostd/src/startup.rs` changed after the 2026-09-16 binding. This line records only the digest re-bind; it is not a new signer decision. Re-bound a third time the same day for `.agents/260821-0642-app-tiers-completion/plan.md` and `phase-06-tier1-rust-std-pal.md`, whose Phase 06 text now records the bounded implementation (PAL, target specs, sysroot overlay, QEMU lane) while promotion and approvals stay blocked. Re-bound again the same day for `tests/rust-std-promotion/test_validator.py` and `test_validator_rejections.py`, which now resolve the pinned rust-src through the installed toolchain instead of the maintainer's absolute path (both files are pinned approval inputs).

Digest re-bound 2026-11-16 under `PAL-IMPLEMENTATION-CHECKPOINT` condition 6, owner-approved in Phase 19 of the architecture remediation (`.agents/261110-1703-architecture-remediation/phase-19-closure.md`, Deviation Log). The remediation moved covered inputs without changing their roles: `kernel/src/task/syscall.rs` split into `kernel/src/task/syscall/{mod,decode,ipc,misc,fs}.rs`; `kernel/src/task/drivers.rs` and `drivers/virtio_rng.rs` became `kernel/src/dev.rs` and `dev/virtio_rng.rs`; `libs/api/src/abi.rs`, `abi/syscall.rs` and `services/benchmark.rs` became `libs/abi/src/lib.rs`, `libs/abi/src/syscall.rs` and `libs/wire/src/benchmark.rs`; `kernel/src/task/getrandom-sas-*.rs` moved to `kernel/src/arch/riscv64/task/`. Other covered inputs changed in place. The six-source kernel security inventory is now eleven paths: the ten re-pinned paths plus `kernel/src/task/syscall/grant.rs`, added in a second re-bind the same day because GetRandom's final write (`syscall/misc.rs`) takes the grant-table locks defined there. The manifest lists 111 inputs (was 106). This line records only the digest re-bind; it is not a new signer decision.

Digest re-bound again 2026-11-19 under condition 6, owner-approved for the CI repair: a clippy fix in `kernel/src/task/syscall/fs.rs` (`.map(|task| Charge::of(task))` → `.map(Charge::of)`, no behaviour change) moved that pinned input. Inventory digest `58f24367…` → `4a79439c…`, support map `e606c186…` → `c8a6c7e7…`, manifest `635eab30…` → `7f7bdbad…`; still eleven paths and 111 inputs. Not a new signer decision.

Digest re-bound a third time 2026-11-20 under condition 6, owner-approved for the CI repair: the cell panic handler in `libs/ostd/src/startup.rs` now also logs the panic line and any literal message (allocation-free; no change to what a cell can do). Input `521fe99d…` → `6e4804a1…`, manifest `7f7bdbad…` → `3482dc3a…`; still 111 inputs. Not a new signer decision.

Digest re-bound 2026-11-21 under condition 6, owner-approved for the carried-residual fixes: `kernel/src/task/syscall/grant.rs` (a refused grant-table insert now unmaps its pages, `dfca888274`) `b3d4d8a3…` → `6136da53…`, and `kernel/src/task/syscall/mod.rs` (unmap loop shared as `unmap_owner_pages`) `38fdc74a…` → `5f70a7d6…`. Inventory digest → `37a64431…`, support map → `819ce064…`, manifest `3482dc3a…` → `ecb06f80…`; still eleven paths and 111 inputs. Not a new signer decision.

Digest re-bound 2026-11-22 under condition 6, owner-approved for the 2026-11-05 security-audit fixes (batches A–E): `kernel/src/task/syscall/grant.rs` (grants charged to the caller's memory quota, 01 S-7) `6136da53…` → `52330961…`, `mod.rs` (shared reservation helper) `5f70a7d6…` → `088d0d5e…`, `fs.rs` (pipe close wakes peers, 01 S-10) `5027f334…` → `57faed7b…`, `ipc.rs` (NET_RX waits only by the registered NET provider, 03 S-6) `0ebc8c96…` → `97f3b465…`. Inventory digest `37a64431…` → `d869e5ea…`, manifest `ecb06f80…` → `baf51459…`; still eleven paths and 111 inputs. Not a new signer decision.

Digest re-bound 2026-11-30 under condition 6, owner-approved (dmin) for the 64 KiB VFS Grant reads (`754639f5c3`, `18e6a5e31a`): `kernel/src/task/syscall/grant.rs` (GrantSlice resolves a VFS's own Grants outside a request, `VfsScope`; teardown and lock order unchanged) `52330961…` → `49792ba7…`, `libs/abi/src/syscall.rs` (service id `AUDIO = 22`; opcodes and the GetRandom bit unchanged) `034c045f…` → `f445dfdf…`, `libs/ostd/src/syscall.rs` (`sys_grant_copy_from_slice_owned_by`; the GetRandom wrapper unchanged) `43dc8e3c…` → `a44ee7b9…`. Inventory digest `d869e5ea…` → `9751dcf0…`, support map `3ad12ba0…` → `842341d9…`, manifest `75debede…` → `c1c2f037…`; still eleven paths and 111 inputs. Not a new signer decision.

Digest re-bound 2026-12-05 under condition 6, owner-approved (dmin) for the x86 guest's virtio interrupt status in the kernel (`cab60e51fe`): `kernel/src/task/syscall/decode.rs` (`InjectIrq` decodes `a3` as `signal`; no other syscall's decoding changed) `f99eab58…` → `7400c9e9…`, `kernel/src/task/syscall/mod.rs` (dispatch passes `signal`) `088d0d5e…` → `6bcb44ab…`. Inventory digest `c34aa9fe…` → `1f94980b…`, support map `3632b5ff…` → `cccd7266…`, manifest `016aa9a5…` → `e62df5c7…`; still eleven paths and 114 inputs. Not a new signer decision.

Digest re-bound 2026-12-07 under condition 6, owner-approved (dmin) for the `gui-apps` kernel feature (`003aeb9cf7`): `kernel/Cargo.toml` (new `gui-apps` feature, added to `default`, `release-posture`, `production-relay-image` and `browser-engine-profile`; `dev-weak-rng` stays in `default` only, so the production dev-weak-rng exclusion is unchanged) `f014dd0e…` → `ed9c7e38…`. Inventory digest `1f94980b…` → `de09c9c5…`, support map `cccd7266…` → `4e638c35…`, manifest `e62df5c7…` → `bf24eefc…`; still eleven paths and 114 inputs. Not a new signer decision.

Digest re-bound again 2026-12-07 under condition 6, owner-approved (dmin) for the launch-role ABI module (ADR-0038 B1, Law 1 CP2): `libs/abi/src/lib.rs` (one added `pub mod launch_role` line; no existing item changed) `b704079f…` → `b0ab6920…`. Support map and inventory digest unchanged (`libs/abi/src/lib.rs` is a `cellos-backing-source`, not kernel security backing); manifest `bf24eefc…` → `764d709a…`; still 114 inputs. Not a new signer decision.

Digest re-bound again 2026-12-08 under condition 6, owner-approved (dmin) for the row-class ABI module (ADR-0039, Law 1 CP2): `libs/abi/src/lib.rs` (one added `pub mod row_class` line; no existing item changed) `b0ab6920…` → `b6571224…`. Support map and inventory digest unchanged; manifest `764d709a…` → `15fbd5bc…`; still 114 inputs. Not a new signer decision.

Digest re-bound again 2026-12-09 under condition 6, owner-approved (dmin) for the `dev-sshd-shell` kernel feature (`92932ad1a4`): `kernel/Cargo.toml` (new opt-in `dev-sshd-shell` feature, in no feature list; `dev-weak-rng` stays in `default` only, so the production dev-weak-rng exclusion is unchanged) `ed9c7e38…` → `5b573788…`. Inventory digest `de09c9c5…` → `0bbe9723…`, support map `4e638c35…` → `b95c1473…`, manifest `15fbd5bc…` → `7a371e58…`; still eleven paths and 114 inputs. Not a new signer decision.
