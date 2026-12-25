# ABI boundary records

**Status**: convention + census, 2026-11-01 (ginux-lessons Phase 06). Zero ABI
bytes were changed to write it.
**Rule source**: [code standards, Law 1](code-standards.md#boundary-specific-abi-records).
**Related specs**: [Spec 17 IPC wire contract](specs/17-ipc-wire-contract.md)
(Cell↔Cell framing, §4), [Spec 23 §6](specs/23-native-sdk-contract.md#6-compatibility-versions-and-errors)
(frozen ABI, Manifest v2), [Spec 22 §2.7](specs/22-native-domain-cell-implementation-gate.md#27-admission-and-manifest-compatibility)
(no Manifest v3 without its own versioning).

A boundary record is needed where bytes cross a real trust or update boundary:
a serialized record, a guest or native ABI, persisted metadata, or a component
that is built or updated independently of its peer. It is not needed for
same-build typed Rust calls. A Tier-1 SAS method call stays a typed call: do not
add magic, version or size fields, or decode a wire format on every call.
Typed calls still need their bounded holder/rights/live-lineage checks and a
snapshot of mutable shared metadata at admission (Spec 25).

## 1. What a record states

Write these six fields for every boundary record. A field may be satisfied by an
enclosing typed envelope or an exact-length contract; not every record needs its
own header.

| Field | Meaning |
|---|---|
| Identity / type | Magic, tag, section name, or the typed envelope that fixes it (syscall number + fixed size). |
| Version policy | The exact accepted set. A version that policy still supports is not refused for being older (CellManifest v1 is accepted). An unknown version is refused, never ignored. |
| Length | Exact (`!=` refused) or an explicit bound. Trailing bytes are refused unless the record says why they are tolerated. |
| Reserved / unknown bits | Writers emit zero; decoders refuse non-zero reserved fields and undefined flag bits. Feature bits describe real negotiated behavior, never a test stage or a capability grant. |
| Ownership | Producer, consumer and update class (§2). |
| Validation before effect | The full record is decoded and validated before any task, authority, device, resource or persistent state changes. |

Changing a public byte, SDK surface or error meaning still follows Law 1 (CP1
approval before code). Fixing a gap in §4 is such a change when it alters what
a caller observes.

## 2. Update classes

| Class | Boundary | Examples |
|---|---|---|
| S | Same build: the kernel and bytes it embeds | VIFS1 `kernel_fs.img`, embedded init, `system.toml` |
| K | Kernel ↔ independently built Cell | syscalls, ELF sections, `cell_session`, child context, telemetry, completion, caller identity |
| C | Cell ↔ Cell IPC | block wire, KMS frame |
| O | Operator/fleet signed | `__ViCell_sig`, `/POLICY.BIN` |
| P | Persisted across builds | CellosFS, P2 cell table, `/mnt/sd/etc/cellos/*.toml`, KMS records |
| F | Firmware / bootloader | ACPI, Limine responses |
| G | Guest-delivered values | VM exit fields |

## 3. Census

`file:line` references were read on 2026-11-01.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect |
|---|---|---|---|---|---|---|
| Syscall ABI | K | `ViSyscall` numbers (`libs/abi/src/syscall.rs`); unknown → `Unknown` | none (no ABI version) | registers; user buffers bounded | unknown number fails closed, handler never runs (`kernel/src/task/syscall.rs:10036-10038`); flags per syscall, e.g. `TelemetrySnapshot` strict (`kernel/src/task/telemetry.rs:200-205`) | per handler |
| **CellManifest** `__ViCell_manifest` | K, inside signed bytes | magic `0x5649_4345` (`libs/abi/src/manifest_flags.rs:8`) | v2 exact; v1 upcast accepted; others refused (`libs/abi/src/manifest_parse.rs:31-85`) | exactly 8 (v1) or 16 (v2) (`manifest_parse.rs:24`, `kernel/src/loader/manifest_section.rs:48-52`) | undefined flags, v1 padding, v2 `cap_args_off`/`reserved`, class outside 0..=3 and `0xFF` refused (`manifest_parse.rs:34-75`) | classified before signature, owner admission, caps and task preparation (`kernel/src/loader/governed_spawn.rs:45-56` vs :60, :113, :130, :206) — see §5 |
| `__ViCell_sig` | O | one `SHT_PROGBITS` section of 64 bytes (`kernel/src/signing.rs:120-140`) | none (raw Ed25519, compile-time anchor) | exact 64 | n/a | covers every ELF byte except itself (`signing.rs:7-12`); verified before admission (`governed_spawn.rs:60-89`) |
| `__ViCell_syscalls` | K | none (raw u64) | none | ≥ 8 read, trailing ignored | all bits meaningful | **gap 1**: missing/short → `u64::MAX` permit-all (`governed_spawn.rs:14-22`) |
| `__ViCell_cluster` | K | none | none | ≥ 16, trailing ignored | pad and mode byte unchecked | **gap 2**: short/missing → `(0, 0)` (`governed_spawn.rs:24-34`) |
| `/POLICY.BIN` | O | magic `"VPOL"` (`kernel/src/policy.rs:33`) | v1..v8 accepted (`policy.rs:75-87`) | header + signature bounded; **no end-of-body check** (`policy.rs:426`) | header flags refused (`policy.rs:272`) | signature verified before parse (`policy.rs:201-204`); invalid → deny-all (`policy.rs:250`) |
| VIFS1 `kernel_fs.img` | S | FAT image | none | FAT-bounded | n/a | mount failure refuses |
| P2 cell table | P | magic `0x5649_4F53_5F43_454C` (`kernel/src/loader/disk_layout.rs`) | **none** | ≤ 128 entries (`MAX_CELL_ENTRIES`, §14); every blob inside P2 | `_pad` unchecked (`disk_layout.rs`) | magic, count and each entry's blob range checked in `EarlyLoader::probe` (`kernel/src/loader/early.rs`); each ELF later signature-checked |
| Block wire | C | `op: u16` (`libs/types/src/block_wire.rs`) | none | `<` checks, trailing accepted; `OP_READ_GRANT` exactly 24 B prefix | unknown op (including the retired 3) → NotIssued; unknown reply byte → Indeterminate; `OP_READ_GRANT` reserved bytes non-zero → not decoded → NotIssued | parsed before device I/O; since Phase 09C each block Driver Cell serves only the registered VFS provider and answers any other sender NotIssued; `OP_READ_GRANT` see §29 |
| Syscall 416 `RegisterBlockDriver` (Phase 09C) | K | register envelope `a0 = kind`, `a1 = id`, `a2 = a3 = 0` (`libs/abi/src/syscall.rs`, `ostd::syscall::sys_register_block_device`) | none; the closed `kind` set {1 PCI, 2 MMIO} is the policy | four register arguments, exact | unknown kind, PCI id > 0xFFFF, MMIO id 0, non-zero a2/a3 → `usize::MAX - 3`; caller not owning the device → `usize::MAX - 2` | caps, device ownership (BDF lease or exact MMIO window) and the route slot are checked before the slot is written; `RegisterService(BLOCK_DRIVER)` is refused for every caller |
| `ViBlockRouteV1` (syscall 432 `LookupBlockRoute`; Phase 09C) | K | syscall 432 envelope + exact 40 bytes (`libs/abi/src/block_route.rs:15`) | u16 version, set {1}; other → `UnsupportedVersion` (`block_route.rs:132`) | `!= 40` refused (`block_route.rs:117`) | `kind`/`id` outside the device rules refused (`:135`); flag bits outside `FLAG_PROVIDER_LIVE` refused (`:138`); provider fields must be zero unless live (`:146`) | full decode before use (`block_route.rs:115-148`); 432 admits only BlockIoCap or SpawnCap holders |
| `ViMachineFactsV1` (syscall 433 `QueryMachineFacts`; plan 261031-1241 phase 03, ADR-0029 §3) | K | syscall 433 envelope; `out_len` must equal `MACHINE_FACTS_CAPACITY` = 2336 (`libs/abi/src/machine_facts.rs`) | u16 version, set {1}; other → `UnsupportedVersion` | `total_len` = 288 + 8·`pci_count` = bytes present, `pci_count` ≤ 256; anything else → `Length` (no trailing bytes) | flag bits outside `0x7F`, reserved bytes, string bytes past their length and PCI entry reserved bytes refused; strings and UUID only with their flags; PCI entries only with `PCI_ECAM` and in ascending order | full decode before use (`ViMachineFactsV1::decode`); the trailing SHA-256 is an identity handle, not verified (consumers compare whole records); 433 admits only SpawnCap holders, validates `out_len`/a2/a3 before computing, and has no side effect |
| Machine pin file `/srv/.cellos-machine/pin` (phase 03) | P | the exact `ViMachineFactsV1` bytes of the pinned boot | as the record; an unknown version is safe mode, never "no record" | at most 2336 bytes; larger is unreadable | as the record | init decodes it before comparing; equal bytes → continue, any other readable or unreadable content → safe mode; written only by the live `MACHINE_PIN` provider (VFS rule), never on a store read failure |
| `MachinePinRequest` / `MachinePinResponse` (`wire::machine_pin`; phase 03) | C | magic `MACHPINQ` / `MACHPINR` + version byte | exact 1 | request exactly 48 (bytes past it in init's 64-byte payload must be zero), response exactly 80 | unknown op/kind/state/refusal codes, reserved bytes and non-zero unused digests refused | init decodes before any effect; caller identity comes from the kernel trailer, never the frame; `Confirm` needs safe mode, the console shell's tid and the current digest |
| Completion record | K | magic `"VICQ"` | exact v1 | `< 24` refused, longer accepted (`libs/abi/src/completion.rs:97`) | source bits checked | kernel validates the wait mask first |
| `cell_session` | K | `VERSION = 1` at offset 0 | exact | header 24; total length exact | header reserved and flags refused; unknown selector refused | header decoded first |
| Child context | K | u32 version 1 (`kernel/src/task/child_context.rs:35`) | exact | 48..=max, declared == actual (`child_context.rs:33-36`) | reserved fields refused | validated before publication |
| Telemetry snapshot | K | `TELEMETRY_VERSION = 1` | exact | exact | flags/reserved refused | arguments refused before sampling |
| `ViRetirementV1` (syscall 431 `QueryRetirement`; Phase 09B, committed 9d9e1e10a) | K | syscall 431 envelope + exact 96 bytes (`libs/abi/src/retirement.rs:11`) | u16 version, set {1}; other → `UnsupportedVersion` (`retirement.rs:170-172`) | `!= 96` refused (`retirement.rs:143-145`) | `reserved0`/`reserved1` written zero, non-zero refused; undefined `state` and unknown `reasons` bits refused (`retirement.rs:173-181`) | full decode before use (`retirement.rs:142-183`) |
| Caller identity trailer | K | magic `"VICI"` | **none** | last 32 bytes | **gap 5**: bits 8..31 documented must-be-zero (`libs/abi/src/caller_identity.rs:62`) but kept (`caller_identity.rs:167`) | written by the kernel after the payload copy |
| Dir attestation | K | magic `"VIDH"` | exact v1 | `<` refused, trailing accepted (`libs/abi/src/dir_attestation.rs:88`) | reserved word never read | — |
| Service binding | K | none | **none** | `<` refused, trailing accepted (`libs/abi/src/service_binding.rs:74`) | all-nonzero liveness | — |
| KMS frame v1 | C | `abi_version` byte | exact 1 | exact 128 | flags/reserved refused; canonical zero tail | decoded before dispatch; undecodable → no reply |
| CellosFS superblock / inode | P | magic `b"CELL_OSF"`, CRC32C | `FORMAT_VERSION = 1` exact (`libs/cellos-fs/src/format.rs:15`, :163) | 4096 / 512 | **gap 4**: superblock `flags` (`format.rs:50`) never checked; `reserved` not required zero (`format.rs:134`) | **gap 4**: mount writes at once (`cells/services/vfs/src/backend_cellosfs.rs:33`) |
| Boot config TOML | S / P | `version` key | exact 1 | ≤ 16 KiB | unknown fields refused (`deny_unknown_fields`) | validated before any configured cell launches |
| Limine responses | F | base-revision tag | written-back revision not read | null/bounds checked | unknown memmap type → reserved | at boot |
| ACPI tables | F | signatures, checksums | RSDP revision only; SDT revision unchecked | bounded per table | unknown tables skipped | checksum before use; failure closes hardware gates |
| `ViVmExit` | K (values G) | `repr(C, u8)` enum | `VERSION = 2` never sent or checked | size pinned 80 | append-only discriminants | guest decode in HAL |

Not serialized boundaries: `fast_ipc` (zero-sized type token) and `vm.rs`
(`ViVmRuntime`, no users).

## 4. Known gaps

None is fixed in Phase 06. Each fix that changes what a caller, Cell, operator
or volume observes needs its own Law 1 CP1 before code. Each gap names its
current behavior.

1. **Syscall allowlist defaults to permit-all.** A missing, short or unparsable `__ViCell_syscalls` gives `u64::MAX` (`kernel/src/loader/governed_spawn.rs:14-22`). These sections are read by `ElfLoader::get_section` through xmas-elf `find_section_by_name`, with no duplicate check (`kernel/src/loader/elf.rs:405-411`). The bounded `ElfSections` parser used for the manifest and signature refuses duplicates.
2. **The cluster section is lenient.** Its length check is `>= 16`; pad and mode bytes are not range-checked; short or missing becomes isolated (`governed_spawn.rs:24-34`).
3. **A malformed signature section counts as unsigned.** `extract_sig` returns `None` for a wrong size, duplicate or non-`PROGBITS` section (`kernel/src/signing.rs:94-102`, :133). The dev posture then admits the ELF as Tier 2 (`governed_spawn.rs:90-107`). Release posture refuses it (`signing.rs:71-73`).
4. **CellosFS ignores unknown superblock flags and mutates on mount.** An older build can open and then write (`clear_staging`) a volume whose `flags` it does not understand (`libs/cellos-fs/src/format.rs:50`, `cells/services/vfs/src/backend_cellosfs.rs:33`).
5. **Kernel→Cell records accept reserved bits or trailing bytes.** Caller-identity flags 8..31 are documented must-be-zero and kept (`libs/abi/src/caller_identity.rs:62`, :167). Completion, dir attestation and service binding check `<`, not `!=` (`completion.rs:97`, `dir_attestation.rs:88`, `service_binding.rs:74`). Do not copy this pattern into new records.
6. **POLICY.BIN accepts trailing bytes and has no sequence.** It returns after the last entry without an end-of-body check (`kernel/src/policy.rs:426`). An older, validly signed blob is replayable [INFERENCE: the header has no epoch field].
7. **The P2 cell table has no version** and does not check its padding (`kernel/src/loader/disk_layout.rs:62-69`).
8. **There is no syscall ABI version.** Unknown numbers fail closed without an audit record (`kernel/src/task/syscall.rs:10036-10038`).
9. **The audit denial codes collide.** `CellSpawnDenied(0, 1)` means "malformed manifest" in `governed_spawn.rs:49-52` and "domain admission feature disabled" in `kernel/src/loader/domain_admission.rs:49`, :262-265; codes 2 to 4 collide the same way. The ring has no consumer (`kernel/src/audit.rs:250-251`), so this is not a public ABI. The Phase 06 witness separates the two by record sequence (§5). **Update 2026-11-11 (architecture remediation Phase 07):** governed-spawn denials now use the 32-byte `audit::encode_subject` payload (spawner `(cell, generation, tid)`, then code, then manifest flags), while domain-admission denials keep the 8-byte `encode_u32x2(0, code)`. The payload length now tells the two families apart; the codes themselves are unchanged.
10. **The audit docs have drifted.** `AuditEvent::CellSignatureFailed` says "Path is logged separately via `log::warn!`" (`kernel/src/audit.rs:95`), but the signature branch logs nothing (`governed_spawn.rs:72-78`). The module header says new writes are dropped when the ring is full (`audit.rs:16-18`), but the ring evicts the oldest records (`audit.rs:180-185`).

## 5. CellManifest record and refusal evidence

**Record.** 16-byte v2 `{magic u32, version u8 = 2, class u8, flags u16, cap_args_off u32 = 0, reserved u32 = 0}` or 8-byte v1 `{magic, version u8 = 1, flags u8, pad [0; 2]}` (`libs/abi/src/manifest.rs:11-34`). One section per ELF; a named `SHT_NOBITS` section or a duplicate is malformed (`kernel/src/loader/manifest_section.rs:37-46`). Producer: `declare_manifest!` or the Zig v1 emitter. Consumer: the kernel loader. The section is inside the signed bytes.

**Order on the real admission path** (`kernel/src/loader/governed_spawn.rs`), reached from `SpawnFromElf` and `SpawnFromPath` (`kernel/src/task/syscall.rs:6753`, :6499) after the launch-edge gate (`syscall.rs:1959-1994`):

1. `manifest_section::classify` (:45). `Malformed` writes `CellSpawnDenied` with code 1 (since 2026-11-11 the subject layout `[spawner cell, generation, tid][1][0]`; before that `(0, 1)`) and returns `PermissionDenied` (:48-55). No signature work happens, and no task, TID, CSpace, measurement, route or capability is created.
2. Signature (:60-89). A mismatch writes `CellSignatureFailed(0, 0)` and returns `PermissionDenied`.
3. Owner admission (:113), privilege check (:121), capability derivation (:130), platform reservation (:176-183), task preparation (:206), then publication (:241). A published task writes `CellMeasure(tid, …)` and `CellSpawn(tid, 0)` (`kernel/src/task/launch.rs:262-267`).

Both refusals return `PermissionDenied` to the caller and print nothing. The
evidence therefore reads the kernel's own audit ring.

**Fixtures** (`scripts/x86/abi_refusal_fixtures.py`). Each fixture is the manifest-free `echo` cell with one `__ViCell_manifest` section added **before** signing. The fixtures are then signed by the normal test-image route: `scripts/lib-sign-cells.sh` `sign_cells` runs `cellos-sign --sign`, which uses the dev key and passes the F1/F5 check. This route is authorized by the test-key rule in [code standards § Cell Signing](code-standards.md#cell-signing-test-key-vs-release-key), and the user admitted Phase 06's private signed refusal fixtures on 2026-11-01. The signer is not modified. Only `abifx-sigbad` is damaged after signing (one signature bit), and it carries a valid record: it is signature evidence only. Every fixture's signature is checked on the host with `scripts/sign-cell.py --verify`.

The launch-edge gate allows init to launch only exact reviewed paths
(`kernel/src/loader/launch_profile/profiles.rs:55-59`,
`kernel/src/loader/launch_profile/targets.rs:29-71`). Each fixture is therefore
installed at a distinct reviewed `LEGACY` slot in a private image. The slot name
says nothing about the bytes.

| Fixture | Slot | Manifest bytes | Host signature | Expected |
|---|---|---|---|---|
| abifx-v2 | /bin/echo | `4543495602ff00000000000000000000` | valid | admitted (current v2) |
| abifx-badver | /bin/cat | `4543495603ff00000000000000000000` | valid | format refusal (version 3) |
| abifx-v1 | /bin/ls | `4543495601000000` | valid | admitted (older v1) |
| abifx-badflag | /bin/ps | `4543495602ff00100000000000000000` | valid | format refusal (flag bit 12) |
| abifx-v1pad | /bin/free | `4543495601000100` | valid | format refusal (v1 padding) |
| abifx-badrsv | /bin/wx-test | `4543495602ff00000000000001000000` | valid | format refusal (reserved) |
| abifx-capargs | /bin/cfi-test | `4543495602ff00000100000000000000` | valid | format refusal (`cap_args_off`) |
| abifx-badtier | /bin/futex-test | `45434956020400000000000000000000` | valid | format refusal (class 4) |
| abifx-v1len | /bin/tls-test | `45434956010000000000000000000000` | valid | format refusal (v1 tag, 16 bytes) |
| abifx-sigbad | /bin/c-pthread | `4543495602ff00000000000000000000` | **invalid** | signature refusal |
| abifx-v2b | /bin/pipe-peer | `4543495602ff00000000000000000000` | valid | admitted after the refusals |

**Image.** `bash scripts/x86/make-abi-refusal-iso.sh` builds a private image in
`target/abi-refusal-06` with the canonical kernel features (default posture
plus `policy-required`). The kernel, init and signer are unchanged. Its
`autoload.toml` lists only the fixtures, in order.

**Runner.** `python3 scripts/x86/run-abi-refusal-witness.py` boots q35 under
TCG and waits until init has reported every fixture. It then pauses the guest,
copies `audit::RING` (address from the kernel symbol table) with QMP `memsave`,
and matches the trailing admission attempts against the table. A refused
fixture yields one attempt per init route (ELF, then path). A control must show
its own `CellExit` record. Host tests:
`python3 scripts/x86/test_abi_refusal_fixtures.py`.

**Observed** on 2026-11-01. The run was repeated; both runs gave identical
results.

```text
[ INFO] [signing] cell trust posture=dev anchor=[22, fc, 29, 77, 92, f0, b6, ff] unsigned=tier2
ABI-FX: audit ring @0xffffffff8061c3b0 records=77 layout={'buf_offset': 0, 'head': 1386, 'tail': 0, 'dropped': 0}
ABI-FX abifx-v2 /bin/echo: PASS expect=admit observed=['admit'] attempts=1 records=[CellSignatureVerified(0, 0)+CapNarrowedByPolicy(7, 57344)+CellMeasure(7, 2016906938)+CellSpawn(7, 0)] exit(tid=7)=0
ABI-FX abifx-badver /bin/cat: PASS expect=format-refused observed=['format-refused'] attempts=2 records=[CellSpawnDenied(0, 1); CellSpawnDenied(0, 1)]
ABI-FX abifx-v1 /bin/ls: PASS expect=admit observed=['admit'] attempts=1 records=[CellSignatureVerified(0, 0)+CapNarrowedByPolicy(8, 57344)+CellMeasure(8, 2209215457)+CellSpawn(8, 0)] exit(tid=8)=0
ABI-FX abifx-badflag /bin/ps: PASS expect=format-refused observed=['format-refused'] attempts=2 records=[CellSpawnDenied(0, 1); CellSpawnDenied(0, 1)]
ABI-FX abifx-v1pad /bin/free: PASS expect=format-refused observed=['format-refused'] attempts=2 records=[CellSpawnDenied(0, 1); CellSpawnDenied(0, 1)]
ABI-FX abifx-badrsv /bin/wx-test: PASS expect=format-refused observed=['format-refused'] attempts=2 records=[CellSpawnDenied(0, 1); CellSpawnDenied(0, 1)]
ABI-FX abifx-capargs /bin/cfi-test: PASS expect=format-refused observed=['format-refused'] attempts=2 records=[CellSpawnDenied(0, 1); CellSpawnDenied(0, 1)]
ABI-FX abifx-badtier /bin/futex-test: PASS expect=format-refused observed=['format-refused'] attempts=2 records=[CellSpawnDenied(0, 1); CellSpawnDenied(0, 1)]
ABI-FX abifx-v1len /bin/tls-test: PASS expect=format-refused observed=['format-refused'] attempts=2 records=[CellSpawnDenied(0, 1); CellSpawnDenied(0, 1)]
ABI-FX abifx-sigbad /bin/c-pthread: PASS expect=signature-refused observed=['signature-refused'] attempts=2 records=[CellSignatureFailed(0, 0); CellSignatureFailed(0, 0)]
ABI-FX abifx-v2b /bin/pipe-peer: PASS expect=admit observed=['admit'] attempts=1 records=[CellSignatureVerified(0, 0)+CapNarrowedByPolicy(9, 57344)+CellMeasure(9, 2016906938)+CellSpawn(9, 0)] exit(tid=9)=0
ABI-FX: PASS
```

What this shows:

- **Refused before effect.** None of the 14 format attempts or the 2 signature attempts has a `CellSignatureVerified`, `CellMeasure` or `CellSpawn` record. The controls on either side were published as consecutive TIDs 7, 8 and 9, so the 16 refused attempts allocated no TID. A format refusal stops before the signature check.
- **Signature-invalid and format-invalid are distinct.** A signature refusal is `CellSignatureFailed(0, 0)`. A format refusal is `CellSpawnDenied` with code 1 (`(0, 1)` in the transcript above; the subject layout since 2026-11-11, which `abi_refusal_fixtures.py` reads) with no preceding `CellSignatureVerified`, even though every format fixture's signature is valid on the host. That sequence excludes the colliding domain-admission code (gap 9), which can only follow a verified signature for a signed ELF.
- **Compatible records still run.** v1 and current v2 were admitted, published, ran and exited with status 0. In the same boot the image's real cells with built-in v2 manifests were also admitted: platform, ahci, vfs (flags `0x00c1`) and input. `serial` has no manifest section.

Ceiling: x86 q35 QEMU/TCG, one vCPU, private image. It is not KVM evidence or
physical-Intel evidence. Existing host coverage of the same decoder:
`libs/abi/src/manifest_compat_tests.rs` and `manifest_tests.rs`, plus the
RV64 test-hooks continuity guard
`tests/integration/tests/manifest-qemu-continuity.rs`.

## 6. Records from ADR-0031 (x86 platform breadth)

Each needs Law-1 CP1 before implementation and CP2 after it.

### 6.1 Implemented in phase 04a (CP2 approved 2026-11-04)

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | Code |
|---|---|---|---|---|---|---|---|
| `ViPcieFunctionV1` (syscall 434 `QueryPcieFunction`) | K | syscall 434 envelope + exact 584 bytes | u16 version, set {1} | `out_len != 584` → `InvalidInput` | flag bits beyond 0-3 (bit 3 `DMA_REMAPPED`, CP2 amendment 2026-11-04), BAR kinds above 3, BAR flag bits beyond 0-1, `reserved*`, cap entries past `cap_count` and cap bytes past `len` all zero (`ViPcieFunctionV1::decode` refuses otherwise); `a3` zero | caller holds `PcieDriverCap` and owns the BDF; the record is assembled before the copy-out | `libs/abi/src/pcie_function.rs`; `kernel/src/task/drivers/pcie_msi/record.rs` |
| `AllocPcieIrq` result (syscall 435) | K | register envelope; return `first_irq \| count<<8 \| kind<<16` | none (register form) | n/a | `want` outside 1..=32, empty mode or mode bits beyond 0-1 refused; `a3` zero | ownership, capability presence, carve rule and FADT MSI flag checked before any config write | `kernel/src/task/drivers/pcie_msi.rs` |
| 418/424 lookup semantics | K | unchanged 48-byte `PcieDeviceInfo` | unchanged | unchanged | unchanged | skip devices owned by another live task (semantic change only) | `kernel/src/task/drivers/pcie_ecam.rs` (`find_class_where`, `find_vendor_device`) |

Error sentinels for 434/435 (`abi::pcie_function::ERR_*`): `usize::MAX`
permission denied, `MAX - 2` no function, `MAX - 3` invalid input,
`MAX - 5` not supported, `MAX - 6` vectors exhausted. Cells reach them through
`ostd::syscall::{sys_query_pcie_function, sys_alloc_pcie_irq}`.

Envelope: the cell syscall stub carries four arguments, so "`a3..a5` zero" in
CP1 is enforced as `a3` zero; `a4`/`a5` never reach the kernel.

### 6.2 Implemented in phase 06 (CP2-06 pending owner decision)

Implemented on `feat/x86-s2-phase06-power` ([CP2-06](../.agents/261103-2218-x86-platform-breadth/cp2-06-system-power.md)); not frozen until the owner approves CP2-06. CP1: [package](../.agents/261103-2218-x86-platform-breadth/cp1-pcie-irq-power-abi.md) §5.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | Code |
|---|---|---|---|---|---|---|---|
| `SystemPower` (syscall 436) | K | register envelope; `a0` 1 reboot, 2 poweroff; no return on success | none (register form) | n/a | unknown action or non-zero `a1..a3` → `InvalidInput` (checked after the gate) | `SupervisorCap` (allowlist bit 49) before any argument is acted on; poweroff needs a static `\_S5_` and an I/O PM1 control block, else `NotSupported` before any write | `kernel/src/task/syscall.rs` (`system_power`); `kernel/src/acpi/power.rs` |

Error sentinels for 436 (`abi::syscall::system_power::ERR_*`): `usize::MAX`
permission denied, `MAX - 3` invalid input, `MAX - 5` not supported (the
434/435 values). Same four-argument envelope: `a4`/`a5` never reach the kernel.
Cells reach them through `ostd::syscall::sys_system_power`.

## 7. Records from ADR-0033 (Intel iGPU compute)

CP1 confirmation 1 was approved on 2026-11-04 ([package](../.agents/261104-0801-x86-igpu-compute/cp1-gpu-kernel-abi.md), [approval](../.agents/261104-0801-x86-igpu-compute/cp1-approval.md)). The GPU requests themselves are the existing Linux `xe` uAPI carried over IPC; Cellos adds no GPU ABI.

**437/438/439 and `ViDmaExportV1`: approved 2026-11-10 by user decision (implement per CP1 §5); implemented 2026-11-10; CP2 confirmed by the user on 2026-11-10, frozen.** Numbers, record and sentinels are exactly CP1 §5 (D-G13). Constants and codec: `libs/abi/src/dma_export.rs` (`ERR_*`: `MAX` denied, `MAX-1` try again, `MAX-2` not found, `MAX-3` invalid, `MAX-4` buffer too small, `MAX-5` not supported, `MAX-6` out of memory, `MAX-7` unknown = 438 published-unconfirmed); kernel: `kernel/src/task/dma_export.rs` (lease table, state machine `Live → Revoking → dropped`, host tests in `dma_export_tests.rs`), the arms and `encode_dma_export_result` in `kernel/src/task/syscall.rs`, the window map/unmap in `kernel/src/task/drivers/iommu_x86.rs` (`map_window_for_cell`, `unmap_window_for_cell`, `bdf_translating`) and `iommu_pt.rs` (`VtdSlpt::{window_free, map_window}`, `R`-only leaves), the owner-range lock and `ReleaseKey::DmaExport` in `kernel/src/memory/pin.rs`; cells: `ostd::syscall::{sys_export_dma_range, sys_map_dma_export, sys_map_dma_export_into, sys_revoke_dma_export}`, `ostd::dma::{DmaBuf::export, map_export, revoke_export}`. Kernel-internal choices (no wire change): an exported range must lie inside one live SAS Grant the caller owns (private-root callers are refused `PermissionDenied` until D-G0 memory exists; a range under a live VFS lease is refused); limits 4096 leases, 1024 per owner, `EXPORT_MAX_BYTES` 2^32; windows are first-fit in `[2^38, 2^39)` per holder task (2 MiB aligned when ≥ 2 MiB) and are reused only after the drain is acknowledged; 438 charges an upper bound of the window's SLPT pages to the holder Cell's DMA quota and refuses a window that would overwrite any present leaf; exports are refused (`NotSupported`) unless VT-d translation is active and RAM ends below 2^38; `DMA_EXPORT_SERVICES = [XE_GPU]`, plus the test-only id `0x7AE0` in `test-hooks` kernels. Death ordering: owner death revokes the owner's leases first in `reap_retired_task_resources` (before its grants are reaped; unacknowledged → frames quarantined under `DmaExport{owner, holder_cell, export_id}` and freed only by the acknowledged per-pass retry); holder death drops its leases only after `teardown_dma_authority` acknowledged the whole-domain teardown. QEMU evidence: `scripts/x86/qemu-edu-export-test.sh` (lanes L1-L5; L6 fault injection not built).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP1 |
|---|---|---|---|---|---|---|---|
| `ExportDmaRange` (syscall 437) | K | register envelope `a0 va, a1 len, a2 holder_service, a3 flags` → export id `1..=isize::MAX` (boot-wide counter, never reused) | none | n/a | `va`/`len` 4 KiB aligned, `1 ≤ len ≤ 2^32`, `a2 ≤ 0xFFFF`, `flags ⊆ {EXPORT_DEVICE_WRITE}` else `InvalidInput` | service in `DMA_EXPORT_SERVICES` (else `PermissionDenied`); translating remapper (else `NotSupported`); live bound provider (else `FileNotFound`) holding `PcieDriverCap` and not the caller's incarnation (else `PermissionDenied`); lease table room (else `OutOfMemory`); range inside one live caller-owned Grant, proved and locked in one grant-table transaction (else `PermissionDenied`) — every refusal before any lease, lock, window or SLPT change; no allowlist bit | package §5.1; implemented 2026-11-10, CP2 confirmed 2026-11-10 |
| `MapDmaExport` (syscall 438) → `ViDmaExportV1` | K | syscall 438 envelope `a0 export_id, a1 bdf, a2 out_ptr, a3 out_len` + exact 48 bytes | u16 version, set {1} | `out_len != 48` → `InvalidInput`; `out_ptr` probed writable before any effect | `bdf ≤ 0xFFFF`; record `reserved0` zero, flags ⊆ {`EXPORT_DEVICE_WRITE`}; decoder refuses other versions, lengths, reserved bytes and flags | allowlist bit 48 (shared with `GrantDma`); `PcieDriverCap` and BDF ownership (else `PermissionDenied`); caller incarnation is the lease holder (else `PermissionDenied`); lease Live (else `FileNotFound`); the BDF's unit translating (else `NotSupported`); window space, SLPT quota, a free window (else `OutOfMemory`); the `GrantDma` retirement barrier is held across publication; the record is built before the copy-out; an unacknowledged invalidation → `Unknown`, lease stays mapped-unconfirmed until revoke/death, bus mastering not enabled; repeat call → same record (another owned BDF of the same holder task joins the same window) | package §5.2; implemented 2026-11-10, CP2 confirmed 2026-11-10 |
| `RevokeDmaExport` (syscall 439) | K | register envelope `a0 export_id` → 0 | none | n/a | `a1..a3` zero, else `InvalidInput` | caller incarnation is the lease owner or holder; anyone else (and an unknown or dropped id) gets `FileNotFound`; clears the window leaves and drains the domain IOTLB (re-drained on every retry); unacknowledged → `TryAgain`, lease Revoking, range locked, retried each scheduler pass | package §5.3; implemented 2026-11-10, CP2 confirmed 2026-11-10 |
| `service::XE_GPU = 21` | K | registry constant | n/a | n/a | n/a | init-registered with `OWNER_WATCH` (`ostd::service::namespace_flags`; Phase 11 D1) | package §5.4 |
| `AnonMemory` (syscall 440), op-multiplexed map / unmap / protect | K | register envelope | none | n/a | per package; `prot` ∈ {none, R, RW}, never EXEC | x86_64 private-root callers only (others `NotSupported`); commit charged against the `POLICY.BIN` v9 `anon_limit_mib` budget before any frame is mapped; ranges under a live DMA export return `TryAgain`; no allowlist bit | [package](../.agents/261104-0801-x86-igpu-compute/cp1-tier2-large-memory.md) (approved 2026-11-04, [record](../.agents/261104-0801-x86-igpu-compute/cp1-tier2-large-memory-approval.md)) |
| `POLICY.BIN` v9 `anon_limit_mib` | K, inside signed bytes | policy version 9 | v9 | per package | per package | per package | same package (D-M4) |

## 8. Records from the x86 Tier-2 runtime plan (slice RE)

CP1 AX-1…AX-8 approved 2026-11-04 ([package](../.agents/261104-0802-x86-tier2-gpu-runtime/cp1-cell-initial-stack-auxv.md), [approval](../.agents/261104-0802-x86-tier2-gpu-runtime/cp1-cell-initial-stack-auxv-approval.md)); implemented in slice RE; **CP2 approved 2026-11-04, frozen** ([package](../.agents/261104-0802-x86-tier2-gpu-runtime/cp2-cell-initial-stack-auxv.md), [approval](../.agents/261104-0802-x86-tier2-gpu-runtime/cp2-cell-initial-stack-auxv-approval.md)). The host tests in `libs/cell-initial-stack` pin the layout.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| Cell initial stack v1 (argc, argv, envp, auxv at the entry `sp`) | K | layout pinned by `libs/cell-initial-stack` (64-bit LE words, `sp` 16-byte aligned) | v1 = this layout; no version word — a change is a new CP | bounded: ≤ 16 program headers, ≤ 8 auxv pairs, ≤ `MAX_BYTES` (1072) | `argc` = 0, argv/envp empty; `AT_BASE` carries the load base (Cellos meaning); unknown auxv keys are not emitted | built before the task exists; a header table that is not 56-byte entries or exceeds 16 entries refuses the spawn (`InvalidInput`) | CP2 approved, frozen |

## 9. Records from the `/srv/sshd` image-identity slice (audit §9)

Approved and frozen on 2026-11-05 by two explicit user confirmations. 437-440 stay reserved for §7.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `ResolveCellImage` (syscall 441) → `CellImage` record | K | syscall 441 envelope; request = `CellOwnerRequest` (16 bytes, a0/a1), output a2/a3 ≥ 80 bytes (`libs/abi/src/cell-image.rs`) | u16 version, set {1}; other refused by `CellImage::from_bytes` | exact 80 written; decode refuses `!= 80` | reserved bytes 4..8 zero; anchor ∈ {0 unsigned, 1 dev, 2 release, 3 private}; `name_len` ≤ 24, name bytes past it zero; a name only under a signing anchor; zero cell/generation refused | the caller task must belong to the registered VFS Cell, or hold `SupervisorCap` and ask about a Cell whose root was launched from a kernel-resolved `/bin` install (`Task::launch_named`; architecture remediation Phase 06 CP1 option A, 2026-11-11), and `(cell_id, generation)` must be live, else `PermissionDenied`; the record is read from the root task's immutable `Task::image`, bound once before publication (`kernel/src/task/cell-image.rs`); no allowlist bit | approved 2026-11-05, frozen |
| `__ViCell_image` | K, inside signed bytes | one non-`NOBITS` section, emitted by `scripts/sign-cell.py` from the artifact name minus `service-`/`app-`/`driver-` | none (raw name) | 1..=24 bytes `[a-z0-9_-]` | absent, duplicated, `NOBITS` or invalid → no name, the image still loads | read with the duplicate-refusing `ElfSections` parser and believed only when the signature verified (`kernel/src/loader/image-name-section.rs`) | approved 2026-11-05, frozen |

## 10. Records from the compositor Grant-owner slice (audit H-27)

Approved and frozen on 2026-11-06 by two explicit user confirmations. No new syscall number: GrantSlice's previously ignored `a2` (always passed as 0) gains a meaning, and `a2 = 0` keeps the old behavior.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `GrantSlice` (syscall 210) `a2 = expected_owner_tid` | K | register envelope `a0 = grant_id`, `a1 = size_out` pointer, `a2 = expected_owner_tid` (`libs/abi/src/syscall.rs`) | none (register form) | n/a | `a2 = 0`: no owner expectation (unchanged). `a2 ≠ 0` and not the tid that allocated/registered the Grant → `usize::MAX`, exactly the unknown-id result: checked at the point an unknown id is refused, before any log, receiver mapping or VFS lease, so `size_out` handling and every other effect match an unknown id | compared under the grant-table lock that resolves the row, on the SAS and the private-root path (`kernel/src/task/syscall.rs`, `grant_owner_expected`); cells reach it through `ostd::syscall::sys_grant_slice_with_len_owned_by`, which refuses `owner_tid = 0`; every other wrapper passes 0 | approved 2026-11-06, frozen |

## 11. Records from the non-x86 boot-MMIO hardening completion (5fabb206f follow-up)

Approved on 2026-11-10 by explicit user choice ("finish the hardening: new read-only ProbeVirtioMmio syscall"). Boot MMIO on riscv64/aarch64 is kernel-only, so a VirtIO Cell can no longer read the transport header before it owns the slot.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `ProbeVirtioMmio` (syscall 442) → packed slot identity | K | register envelope `a0 = slot base`; success word = device id (bits 0..16) \| status byte (bits 16..24) (`libs/abi/src/syscall.rs` `virtio_probe`) | none (register form) | n/a | `a1..a3` must be 0, else `usize::MAX - 3`; no VirtIO magic or device id > 16 bits → `usize::MAX - 2`; x86_64 → `NotSupported` | caller must hold `PcieDriverCap` (else `usize::MAX`); `a0` must equal one of `virtio_common::virtio_slots()`; the kernel reads magic/device id/status through its own mapping, no user mapping is created and no ownership is taken; shares allowlist bit 40 with `RequestMmio` | approved 2026-11-10 |

## 12. Records from the Intel iGPU driver service (ADR-0033, `XE_GPU` IPC)

Implemented on 2026-11-10 as the user-approved follow-up "finish the Intel GPU driver IPC"; approved and frozen on 2026-11-10 by explicit user confirmation of this wire (Law-1; CP1 had approved `service::XE_GPU = 21` and the `xe` uAPI as the request format, this records the framing). The frames carry one Linux `xe`/DRM ioctl unchanged; the framing adds only the DRM file lifecycle and the user ranges a struct points at. Codec and host tests: `libs/intel-gpu-core/src/wire.rs`, `server.rs`; driver `cells/drivers/intel-gpu/src/service.rs`; client `cells/runtimes/mesa-anv/src/shim.rs`.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `XE_GPU` request (client → driver, `IpcSubmit` or `Send`) | C | service id 21 (init-registered); 16-byte header `op u8 ∈ {1 OPEN, 2 CLOSE, 3 IOCTL}`, `segment_count u8 ≤ 4`, `arg_len u16`, `file u32`, `request u32` (full Linux ioctl code), `reserved u32`; then `segment_count` × `{addr u64, len u32, flags u32}`, the `arg` bytes, the bytes of every `IN` segment | none: the `xe` request code and struct size identify the payload | bounded by `MAX_REQUEST_LEN` (4064 = `IPC_BUF_SIZE` − caller-identity trailer); the header counts define the frame because a receive reports no length, so bytes after it in the receive buffer are ignored (the driver zeroes the buffer before each receive) | header `reserved` must be 0; segment `flags` ⊆ `{IN, OUT}` and non-zero; unknown `op` → `EINVAL`; `arg_len` ≠ `ioctl_size(request)` → `EINVAL` from the decoder | the whole frame is decoded, the caller identity attested (`sender_tid` must equal the kernel-reported sender) and the file resolved per sender tid before the ioctl runs; reads outside `IN` segments and writes outside `OUT` segments fail `EFAULT` | approved 2026-11-10, frozen |
| `XE_GPU` reply (driver → client) | C | 16-byte header `errno u32` (0 = success), `value u32` (OPEN: file id), `arg_len u16`, `write_count u8 ≤ 8`, `reserved u8`, `reserved u32`; then `write_count` × `{addr u64, len u32, reserved u32}`, the `arg` (copied back as `drm_ioctl` does, even on error), the bytes of each write | none | exact (`IpcTake` reports the length), ≤ 4096 | reserved fields must be 0, else the client refuses the reply (`EIO`) | the client decodes the whole reply and refuses it whole (`EFAULT` → `EIO`) if any write leaves the `OUT` ranges it declared, before copying the `arg` back or applying a write | approved 2026-11-10, frozen |
| `XE_GPU` export attachment (amendment to the request row; CP1 D-G1 option B "export id as a transport attachment") | C | a segment descriptor `{addr = export id, len = 0, flags = SEG_EXPORT (1 << 2)}`; no header change; the `drm_xe_gem_create` struct travels unchanged | none | counts toward `segment_count ≤ 4`; carries no data bytes | id in `1..=i64::MAX`, `len` 0, `SEG_EXPORT` alone; else `EINVAL` from both `encode_request` and `decode_request` | only `GEM_CREATE` may carry one, and exactly one (`EINVAL` otherwise, including on OPEN/CLOSE); the driver maps it with 438 and refuses (`EPERM`) unless the record's `owner_cell_id`/`owner_generation` equal the request's kernel-attested caller identity; `len < size`, a misaligned IOVA or a lease already backing another object → `EINVAL`. Codec `libs/intel-gpu-core/src/wire{,/request}.rs`; driver `cells/drivers/intel-gpu/src/{gpu,service}.rs`; shim `cells/runtimes/mesa-anv/src/{shim,memory}.rs` | implemented 2026-11-10, CP2 confirmed 2026-11-10 |

## 13. Records from the compositor Grant-lease slice (pixels.rs owner-free window)

Approved 2026-11-10 by user decision; CP2 confirmed by the user on 2026-11-10, frozen. No new syscall number: GrantSlice's previously ignored `a3` (every caller passed 0) gains flag bits, and `a3 = 0` keeps the old behavior. Constants: `libs/abi/src/syscall.rs` `grant_slice`; kernel: `kernel/src/task/syscall.rs` (`lease_grant_slice_locked`, `end_grant_leases_at_send`, the receive hook in `handle_syscall_inner`) and `kernel/src/memory/pin.rs` (`lease_grant`, `release_grant_holder_leases`, `release_grant_leases_to_owner`); cells reach it through `ostd::syscall::sys_grant_slice_with_len_leased_owned_by`. Receive forms: `Recv`, `RecvTimeout`, `TryRecv`, `RecvScatter` (masked or not). Send forms: `Send`, `TrySend`, `SendGather`, `IpcSubmit`, and `Reply` (addressed to the caller's current IPC caller); `IpcReply` is not a boundary. A leased domain receiver keeps the frames out of the allocator, but owner death still revokes its receiver mapping.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| GrantSlice (syscall 210) a3 = flags, bit 0 LEASE | K | register envelope a0 = grant_id, a1 = size_out, a2 = expected_owner_tid (≠ 0 when LEASE), a3 = flags | none (register form) | n/a | a3 bits other than 0 → usize::MAX; LEASE with a2 = 0 → usize::MAX; holder lease table full → usize::MAX | resolve, owner check and lease publication in one grant-table transaction; the lease ends at the holder's next receive, its next send to the Grant owner, or holder death; meanwhile the owner's GrantFree/GrantUnregister → PermissionDenied and owner death quarantines the frames until release | approved 2026-11-10, CP2 confirmed 2026-11-10 |

## 14. Records from the P2 cell-table bound and P2/P3 resize (2026-11-10)

Directed 2026-11-10 by Main after `scripts/qemu-lua-vnet.py` hit the 64-entry cap and the shipped `disk_v3.img` was found writing cell blobs up to LBA ~572,077, past P2's end (560,000) into the P3 snapshot partition. CP2 (post-implementation confirmation) pending. The cell-table record format is unchanged (header `count`, one sector per entry, explicit `data_lba`); only acceptance bounds and two partition addresses move. Constants: `libs/abi/src/disk.rs`; kernel: `kernel/src/loader/disk_layout.rs`, `kernel/src/loader/early.rs`; writers `tools/write-cell-table.py`, `tools/add-cell-to-disk.py`, `tools/write-mbr.py`, `tools/write-rpi3-mbr.py --tier3`; parity and bound tests `tools/test_cell_table.py`.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| P2 cell table entry bound | P | `MAX_CELL_ENTRIES` 64 → 128 in the kernel and both writers (a reader acceptance bound, not a layout offset) | none (unchanged) | `count ≤ 128`; header + 128 entries + P6's 65,536 sectors fit P2 (kernel `const` assert) | an older kernel rejects a > 64-entry table whole and resolves through VIFS1 | writers refuse > 128 entries and any table whose last blob would end past P2 (exit 1 before writing); the probe refuses a table with an entry whose blob starts before the end of the entry array or ends past P2 | CP2 confirmed 2026-11-10 |
| MBR partition map P2/P3 | P | P2 0x7F `526,336 + 33,664` → `526,336 + 73,664`; P3 0x7D `560,000 + 240,000` → `600,000 + 200,000`; P1, P4, P5, P6 and P3's end (800,000) unchanged; contiguity is a `const` assert in `abi::disk` | none | P3 still ≥ 64 MiB heap + headers (~97 MiB); snapshot capacity bound derives from `PART_SNAPSHOT_SECTORS` | an image written with the old map gets the `verify_mbr` drift warning; a snapshot at the old P3 base is not found (cold boot) | snapshot restore validates header magic/geometry at the new base before any write; an old image's cell table (blobs < 600,000) still passes the new P2 bound | CP2 confirmed 2026-11-10 (user accepted the layout change; existing images must be regenerated) |

## 15. Records from the per-Cell forward-edge CFI opt-in (item 3, BTI / CET-IBT)

Approved 2026-11-10 by user decision; CP2 confirmed by the user on 2026-11-10, frozen. No syscall, auxv or layout change: the kernel loader starts *reading* a standard ELF note the toolchain already emits, and the behaviour of every image without it is unchanged. Parser and arming: `kernel/src/loader/gnu_property.rs`; GP bit: `hal/arch/arm/src/aarch64/paging.rs` (`PageFlags::GUARDED`); U_CET switch: `hal/arch/x86/src/x86_64/cet.rs` (`switch_user_cet`), called from `kernel/src/task/scheduler.rs`. The aarch64 cell cannot read `ID_AA64PFR1_EL1`, so no hardware-capability channel was added (user decision 2026-11-10, option B: `scripts/qemu-cfi-test.sh` judges BTI enforcement from the boot log).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| Cell ELF `PT_GNU_PROPERTY` forward-edge CFI opt-in | K (+O: inside the signed image) | `p_type 0x6474e553`; one `NT_GNU_PROPERTY_TYPE_0` note, name `GNU\0`; aarch64 reads `GNU_PROPERTY_AARCH64_FEATURE_1_AND` (0xc0000000) bit 0 BTI, x86_64 reads `GNU_PROPERTY_X86_FEATURE_1_AND` (0xc0000002) bit 0 IBT; other machines/bits ignored | none (GNU gABI note) | segment ≤ 1024 bytes and inside the file; `n_descsz` a multiple of 8; each `pr_data` padded to 8; feature word `pr_datasz` = 4 | absent segment, ELF32, or bit clear → not opted in (unchanged behaviour); other `pr_type`s skipped | read from the admitted bytes before any mapping; more than one segment, wrong name/type, truncation, unsorted/duplicate `pr_type`, or a feature word of another size → spawn refused (`InvalidInput`), like Linux `ENOEXEC`. Armed only when the CPU implements the mechanism: aarch64 FEAT_BTI → executable pages mapped with stage-1 GP (bit 50); x86_64 CPUID IBT + CR4.CET → task `IA32_U_CET = ENDBR_EN \| NO_TRACK_EN` (legacy bitmap off), saved/restored with tracker state on switch, inherited by the Cell's threads (state bits cleared); a CPL3 `#CP` / EL0 EC 0x0D terminates only that Cell | approved 2026-11-10, CP2 confirmed 2026-11-10 |

## 16. Records from the CellOS Linear chrome slice (compositor appearance)

Approved 2026-11-11 by user decisions (new op chosen over a desktop-only theme; push event chosen over a start-up query; CP2 confirmation pending). Two new compositor opcodes and one new compositor event; no existing frame or discriminant changes. Wire type: `libs/display-proto/src/appearance.rs`; sender: `ostd::display::ViSurface::set_appearance`; consumer: `gui/cells/services/compositor/src/appearance.rs`.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `compositor_ops::SET_APPEARANCE` (0x12) `SetAppearance` | C | opcode byte 0x12; LE `opcode:u8, palette:u8, reserved:[u8;2], cap:u32, revision:u32` | none (fixed frame) | exactly 12 bytes; no reply | reserved ≠ 0 → refused; `palette` outside Light 0 / Dark 1 / Paper 2 → refused (`InvalidDiscriminant`) | the full frame decodes first; then `cap` must be a Panel surface owned by the sender (only the shell holds Panels) and, for the same owner, `revision` must exceed the last accepted one (a new Panel owner starts its own sequence). Only then does the chrome palette change and the screen repaint; a refused frame has no effect | CP1 2026-11-11 (user), CP2 pending |
| `compositor_events::APPEARANCE_CHANGED` (0xA3) `AppearanceChanged` | C | opcode byte 0xA3; LE `opcode:u8, palette:u8, reserved:[u8;2], generation:u32` | none (fixed frame) | 8 bytes, read from the head of a receive buffer | reserved ≠ 0, `generation` 0 or an unknown palette → ignored as not-this-event. `generation` starts at 1, so a `CREATE_SURFACE` reply (`cap:u32` + four zero bytes) is never taken for it (ostd `create_surface` relies on this) | compositor sends it to every surface owner after an accepted palette change and to a client after each successful `ATTACH_GRANT` reply; frames from one compositor arrive in order and the latest wins. ostd records it on every compositor receive path (`ostd::display::appearance`), Lipos paints with it (`lipos::theme::system`); nothing else changes state | CP1 2026-11-11 (user), CP2 pending |
| `compositor_ops::SET_ICON` (0x13) `SetIcon` | C | opcode byte 0x13; LE `opcode:u8, icon:u8, reserved:[u8;2], cap:u32` | none (fixed frame) | 8 bytes, read from the head of the request | reserved ≠ 0 → refused; `icon` must be a `lipos_raster::icons::LineIcon` wire value known to this compositor (append-only enum), else refused | decoded first; `cap` must be a surface owned by the sender; only then the Cell Tab icon changes and the tab repaints. A surface that never sends it shows `LineIcon::Application` | CP1 2026-11-11 (user), CP2 pending |

## 17. Records from the Tier 3 Chrome launcher session (ADR-0017 §5d, plan phase 3)

Launcher ↔ hypervisor protocol `wire::vmm_session` (sender `gui/cells/apps/chrome/src/guest.rs`, consumer `cells/services/hypervisor/src/app_session_x86.rs`; events the other way from `virtio_gpu/client_scanout.rs`). The session binds to the sender of the first accepted LAUNCH of a hypervisor spawned as `/bin/hypervisor app`; every later frame from any other sender is dropped. CP1 pending (user), CP2 pending.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `VMM_OP_LAUNCH_APP` (1) request / `VmmLaunchReply` | C | opcode byte 1; LE `opcode:u8, reserved:[u8;3], width:u32, height:u32, app_name:[u8;32]`; reply LE `status, session_id, reserved, scanout_width, scanout_height` (u32 each) | none (fixed frame) | request 44 bytes, reply 20 | reply word 2 (formerly `surface_cap`) is now reserved, written 0 | the size must satisfy `display_size_valid` (64..=4096 per edge) before the session binds and the guest boots; a refused size answers `VMM_STATUS_INVALID_ARG` and binds nothing. The reply's `scanout_width` is the guest's display width: the requested width rounded down to 8 pixels (Linux virtio-gpu's CVT mode granularity, phase 6) | CP1 pending |
| `VMM_OP_RESIZE_APP` (2) `VmmResizeRequest` | C | opcode byte 2; LE `opcode:u8, pad:[u8;3], session_id:u32, width:u32, height:u32` | none | 16 bytes; no reply | pad written 0, ignored | bound sender, `session_id` and `display_size_valid` checked before the GPU display size changes (width rounded down to 8 pixels, as at LAUNCH) and the config-change interrupt is raised | CP1 pending |
| `VMM_OP_FORWARD_INPUT` (3) `VmmInputForwardRequest` | C | unchanged layout | none | 16 bytes | accepted pairs: `EV_KEY`/any code (value ≠ 0 = pressed), `EV_ABS`/`ABS_X`,`ABS_Y` (value clamped to `0..=ABS_MAX` 0x7fff), `EV_REL`/`REL_WHEEL`; relative `REL_X`/`REL_Y` are no longer accepted (the guest device is a tablet); others dropped | bound sender and `session_id` checked before the event is queued | CP1 pending |
| `VMM_OP_TERMINATE_APP` (5) | C | opcode byte 5, 3 pad bytes | none | 4 bytes | — | bound sender only; the hypervisor then stops the vCPU, posts `VMM_EVT_EXITED` and exits | CP1 pending |
| `VMM_EVT_SCANOUT` (0x81) / `VMM_EVT_DAMAGE` (0x82) / `VMM_EVT_EXITED` (0x83) `VmmEvent` | C | opcode byte; LE u32 words at 4..20: SCANOUT `grant, width, height, 0`; DAMAGE `x, y, width, height`; EXITED `code, 0, 0, 0` | none | 20 bytes, posted (never sent) | unused words 0; any other opcode is not an event | launcher maps only a Grant owned by the hypervisor tid it spawned (`sys_grant_copy_rows_owned_by`, leased per copy) and clips every damage rectangle to both the Grant and its surface before copying | CP1 pending |
| ostd `sys_grant_copy_rows_owned_by` + `GrantRows` | K (SDK) | safe facade over `GrantSlice` (owner-checked, leased) | — | — | — | every row bound-checked against the leased Grant length and the destination before any copy; refuses a Grant not owned by `owner_tid` | CP1 pending |
| Launch edge `chrome` → `/bin/hypervisor` | K | `kernel/src/loader/launch_profile/gui.rs` `guest_launcher_profile` (role `guest-launcher` since §34) | — | — | — | Path route only, this one target; child ceiling = the hypervisor's reviewed row (same as the shell's `hv` edge) | CP1 pending |

## 18. Records from Tier 3 guest networking beside the host stack (plan phase 5)

The net service's L2 bridge no longer needs the `service-net/hypervisor-bridge` build: every build bridges guests beside its host stack through per-client bridge ports (`cells/services/net/src/bridge-ports.rs`). Sender `cells/services/hypervisor/src/net_backend.rs`; consumer `cells/services/net/src/handlers.rs`. Wire layouts of `NetRequest::L2Send` / `L2Recv` are unchanged (postcard enum, `libs/wire/src/ipc.rs`); their meaning and one error code are new. CP1 pending (user), CP2 pending.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `NetRequest::L2Recv { guest_mac }` | C | postcard `NetRequest` variant (unchanged) | none | `IPC_BUF_SIZE` bound (unchanged) | — | `L2` right first (kernel-attested flags; catalog grants it to the hypervisor only); then the caller's port opens at `guest_mac` only if it is a unicast, non-zero address that is neither the host stack's nor another port's, and fewer than 8 ports are open. An open port keeps its address. Empty poll now answers `Ok` (was `Err(0)`), as the type's documentation always said | CP1 pending |
| `NetRequest::L2Send { data }` | C | postcard `NetRequest` variant (unchanged) | none | frame 14..=1514 bytes (unchanged) | — | `L2` right; then the frame's source MAC must pass the same address check as `L2Recv` for this caller before anything is queued; a passing source becomes the port's address (learning bridge). A refused frame is answered and never sent | CP1 pending |
| `NET_ERR_ADDR_IN_USE` (0xFB) `NetResponse::Err` code | C | new code beside 0xFC..0xFF | — | — | — | answered for an address the caller may not use (host's or another port's); 0xFD for no free port, 0xFF for a zero or multicast address | CP1 pending |
| Bridge port lifetime | C | one port per caller Cell owner generation | — | at most 8 ports, 64 queued frames each (newest dropped when full) | — | released by the owner death watch with the owner's sockets, so a later session can reuse the address | CP1 pending |

## 19. Records from the hypervisor launch narrowing (Tier 3 Chrome plan, follow-up)

`/bin/hypervisor` holds `hypervisor + net_l2`; its catalog row had a generic `user_target`, so every launcher that grants reviewed user targets (desktop route, Hypha `tool-spawn`, init autoload, the shell on the ELF route) could start it. CP1 2026-11-12 (user), CP2 pending.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| Catalog row `/bin/hypervisor` | K | `kernel/src/catalog.rs`, exported to `scripts/catalog.generated.json` | — | — | — | `user_target` is now `None`; `boot` unchanged (`LEGACY + hypervisor + net_l2`) | CP1 2026-11-12 |
| Launch edges to `/bin/hypervisor` | K | `launch_profile/profiles.rs` `hypervisor_edge` | — | — | — | only init (boot edge), the shell (`cellbox`, Path route: `hv`) and a `guest-launcher` role holder (Path route; §34) authorize it, each with exactly the boot ceiling; every other caller name and role is refused on both routes (host tests `only_init_the_shell_and_chrome_reach_the_hypervisor`, `each_role_reaches_exactly_its_reviewed_edges`) | CP1 2026-11-12 |

## 20. Records from multi-sector block reads (plan `.agents/261112-1035-multi-sector-block`)

A block read moved one 512-byte sector per VFS→driver round trip, which held the Chrome guest's disk at ~2 MB/s. CP1 2026-11-12 (user: take over the multi-sector plan), CP2 pending. Opcode 3 was retired on 2026-11-26 for `OP_READ_GRANT` (§29) and is not reused.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `OP_READ_RUN` (3) request | C | `block_wire::ReadRunRequest`: `op u16, count u16, reserved u32 = 0, sector u64` | none (new opcode; old drivers answer NotIssued) | 16 B, longer frames accepted | non-zero reserved or `count` outside `1..=MAX_RUN_SECTORS` (7) → not decoded → NotIssued | sender is the registered VFS; `sector + count` within the device (NVMe, AHCI check before any command; virtio-blk, pvscsi, virtio-scsi by the device). Every driver reads a run with one device command (pvscsi and virtio-scsi split it only when the device's transfer limit is smaller); NVMe also refuses a run that would cross its bounce page | CP1 2026-11-12 |
| `OP_READ_RUN` reply | C | outcome byte + `count * 512` data | — | `1 + count*512` (≤ `MAX_REPLY_SIZE` 3585 ≤ `IPC_BUF_SIZE`) when Completed, else 1 B | all-or-nothing: no partial counts; the VFS copies data only on Completed | VFS sizes its receive buffer to `reply_len()`; a provider answering anything but Completed fails the read (no per-sector retry) | CP1 2026-11-12 |

## 21. Records from the Chrome guest's interrupt delivery and idle (plan `.agents/261125-1100-chrome-kiosk-guest-resources`, phases 03-04)

On x86 `InjectIrq` dropped a vector the guest could not take at that instant, and `RunVcpu` ignored `budget_ns`; an idle guest came back to its VMM 2,000 times a second and a busy one got its timer ticks at the host's 100 Hz. No layout, number or `ViVmExit` discriminant changes: these are the meanings a hypervisor Cell observes. CP1 2026-11-25 (user, plan checkpoint: the `InjectIrq` text and the VMX kernel/HAL hand-over), CP2 2026-11-26 (user).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `InjectIrq` (225) on x86 | K | syscall 225, `a2 = intid`; text in `libs/abi/abi/syscalls.toml` | none | registers | `intid` outside 16..=255 raises nothing and still returns 0 (before: truncated to 8 bits) | VM and vCPU must be the caller's (unchanged). The vector joins a per-vCPU set and is injected when the guest has `RFLAGS.IF` set, no STI/MOV-SS shadow and a task priority below the vector's class; VMX asks for an interrupt-window exit to learn of that moment, SVM retries at each `RunVcpu`. A vector raised while it waits is one interrupt | CP1 2026-11-25 |
| `RunVcpu` (223) `budget_ns` on x86 | K | syscall 223, `a2 = budget_ns` (unchanged text: "until exit or `budget_ns` ns expire") | none | registers | 0 = no bound (unchanged) | VMX: the guest is off the CPU `budget_ns` after the call at the latest and the Cell gets `Preempted` (VMX-preemption timer; without that timer, at the first exit after the bound). SVM: unchanged, the run ends at the host tick | CP1 2026-11-25 |
| `ViVmExit::Hlt` on x86 | K (values G) | discriminant unchanged | `VERSION = 2` unchanged | 80 bytes unchanged | — | VMX, a call with a budget on a CPU that can re-enter a halted guest: a guest `HLT` no longer ends the run; the vCPU waits halted in the guest and the Cell gets `Preempted` at the budget or at a host interrupt. A call without a budget, a CPU without the timer, and SVM still report `Hlt` | CP1 2026-11-25 |
| x86 guest local APIC | K (values G) | the page at GPA `0xFEE0_0000` and MSR `IA32_TSC_DEADLINE` (0x6E0) of a VMX guest; CPUID.1:ECX[24] and CPUID.6:EAX[2] set where the CPU has the VMX-preemption timer | — | 32-bit registers; other widths write nothing and read 0 | reserved register bits keep their values; vectors 0-15 are not requested; the timer's one-shot and periodic count modes are not modelled (no interrupt, as before) | a write reaches only this vCPU's model in the kernel; before, the page was plain RAM the guest could fill with anything and the deadline MSR was dropped. SVM guests keep the RAM page | CP1 2026-11-25 |

## 22. Records from the Chrome guest's memory (plan `.agents/261125-1100-chrome-kiosk-guest-resources`, phase 06)

The Chrome guest had 1536 MiB, mapped in 4 KiB leaves. CP1 2026-11-25 (user, plan checkpoint: `guest_memory` 1544 -> 3080 MiB), CP2 2026-11-26 (user).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| Catalog row `/bin/hypervisor` `guest_memory` | K | `kernel/src/catalog.rs` (not part of `scripts/catalog.generated.json`) | — | 1544 MiB -> 3080 MiB | — | the guest charge is still taken before any frame (`create_vm`); a VM the rest cannot cover is refused with `Budget`. The Cell tries 3072, then 2048, then 1536 MiB, and logs `[hv-x86] guest RAM: N MiB (3072 MiB did not fit)` when it settles for less | CP1 2026-11-25 |

## 23. Records from the Chrome guest's processors (plan `.agents/261125-1100-chrome-kiosk-guest-resources`, phase 05)

On x86 a VM had one vCPU that could run: a second `CreateVcpu` made a vCPU entering at `entry_pc` like the first, and `RunVcpu` held the VM registry across every guest entry, so two vCPUs could never be in the guest at the same time. CP1 2026-11-25 (user, plan checkpoint: the `CreateVcpu` text and the hypervisor Cell's thread right), CP2 2026-11-26 (user).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `CreateVcpu` (221) on x86 | K | syscall 221; text in `libs/abi/abi/syscalls.toml` | none | registers | VMX: `entry_pc` of vCPU 2 and later is ignored | VM must be the caller's (unchanged). VMX: up to one vCPU per kernel-supported CPU (`MAX_HARTS`), refused with `NotSupported` before any charge; vCPU N > 1 is an application processor with APIC ID N - 1 that `RunVcpu` reports as `Hlt` until INIT and a start-up IPI reach it, then runs in real mode at the start-up vector's page. SVM: a second vCPU is `NotSupported` (before, it was created and could not run beside the first) | CP1 2026-11-25 |
| x86 guest local APIC, interrupt command and IDs | K (values G) | ICR (0x300/0x310), ID (0x20), LDR/DFR (0xD0/0xE0) of a VMX guest's APIC page; CPUID leaves 1, 4, 0xB, 0x1F | — | 32-bit registers | delivery modes other than fixed, lowest priority (delivered as fixed to every addressed vCPU), INIT (assert) and start-up deliver nothing; cluster logical mode is not modelled | fixed interrupts, INIT and start-up go to the vCPUs of the same VM the destination names (physical ID, flat logical mask, shorthands); a vCPU running on another CPU is interrupted to take them. CPUID reports one package of N single-threaded cores, N = vCPUs in the VM | CP1 2026-11-25 |
| `RunVcpu` (223) on x86 VMX | K | syscall 223 (unchanged text) | none | registers | — | the VM registry is released before the guest is entered; only the vCPU's own lock is held, so other vCPUs of the VM run on other CPUs. A run also ends `Preempted` when an INIT or start-up IPI arrives for it. With a budget, a host interrupt no longer ends the call before the budget: the kernel takes it with the vCPU's lock released (the scheduler may run other tasks meanwhile) and enters the guest again; §21's "a host interrupt" exit remains for a call without a budget and for SVM. Not a CP1 item: found during the phase's measurements and confirmed at CP2 | CP2 2026-11-26 (user) |

## 24. Records from the Chrome guest's vector state (plan `.agents/261125-1100-chrome-kiosk-guest-resources`, phase 07)

A VMX guest saw no XSAVE or AVX, and its x87/SSE image was switched around every entry. CP1 2026-11-25 (user, plan checkpoint: the VMX kernel/HAL hand-over, phases 02-07), CP2 2026-11-26 (user, AVX kept on despite the nested per-call cost).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| x86 VMX guest XSAVE/AVX | K (values G) | CPUID leaf 1 ECX (XSAVE, OSXSAVE, AVX), leaf 7 (AVX-512/AMX hidden), leaf 0xD (components 0-2, 832 bytes, XSAVEOPT only); the guest's `XSETBV` | — | XCR0 64-bit | XCR0 bits outside x87/SSE/AVX are refused; XSAVES/XSAVEC/XGETBV(1) not shown | where the host CPU has AVX: `XSETBV` with OSXSAVE clear is #UD; at CPL > 0, ECX ≠ 0, x87 off, AVX without SSE or any other bit is #GP(0); a valid value becomes the guest's XCR0, in the register for each whole run. Each vCPU's x87/SSE/AVX state is its own, starting in reset state. SVM unchanged (XSAVE hidden) | CP1 2026-11-25 |
| x86 host XCR0 | K | `init_sse` on every CPU | — | — | — | `CR4.OSXSAVE` set and XCR0 = x87 \| SSE where the CPU has XSAVE: Cells see OSXSAVE in CPUID and XCR0 without AVX through `XGETBV`; AVX instructions still #UD in Cells | CP1 2026-11-25 |

## 25. Records from the Chrome window's pointer (plan `.agents/261125-1100-chrome-kiosk-guest-resources`, phase 08)

The pointer over the Chrome window was always the compositor's arrow: the guest's cursor commands were dropped in launcher mode. CP1 2026-11-25 (user, plan checkpoint: compositor opcodes and vmm_session frames), CP2 2026-11-26 (user).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `SET_POINTER_IMAGE` (0x14) compositor request (`display_proto::SetPointerImage`) | C | opcode byte; `kind:u8` (0 arrow, 1 hidden, 2 image), `reserved:[u8;2]`, `cap:u32`, `grant:u32`, `width:u16`, `height:u16`, `hot_x:u16`, `hot_y:u16`, LE | none | 20 bytes, posted, no reply | reserved bytes 0; for kinds 0 and 1 every field after `cap` 0; other kinds refused (`InvalidDiscriminant`) | decoded first (`OutOfRange` for an edge outside 1..=64 or a hot spot outside the image); the surface must be the sender's; an image is copied from `grant` through `sys_grant_copy_rows_owned_by(grant, sender, …)`, so a Grant the sender does not own, or one shorter than the image, changes nothing. The look applies where the surface takes pointer events (content or its pointer capture); decorations, menus and drags keep the arrow. New `DisplayProtocolError::OutOfRange = 8` | CP1 2026-11-25 |
| `VMM_EVT_POINTER` (0x84) `VmmEvent::{Pointer, PointerHidden}` | C | opcode byte; byte 1 = 0 (image) or 1 (hidden), bytes 2-3 0; LE words at 4..20: `grant`, `width \| height << 16`, `hot_x \| hot_y << 16`, 0 | none | 20 bytes (unchanged `VmmEvent::LEN`), posted | hidden: every byte after byte 1 is 0; an edge outside 1..=64 or a hot spot outside the image, or another byte-1 value, is not an event | the hypervisor writes the guest's cursor resource (≤64x64, its fourth byte as alpha) into a 16 KiB Grant it owns and shares read-only with the bound launcher; the launcher copies it with an owner check against the hypervisor's tid before it asks the compositor. Guest resource 0 hides; `MOVE_CURSOR` changes nothing in launcher mode | CP1 2026-11-25 |

## 26. Records from the clipboard (plan `.agents/261125-1100-chrome-kiosk-guest-resources`, phase 09)

CellOS had no shared clipboard: each app kept its own. The compositor now holds one text clipboard, Terminal uses it, and the Chrome launcher bridges it into the guest. CP1 2026-11-25 (user, plan checkpoint: compositor opcodes and vmm_session frames), CP2 2026-11-26 (user).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `CLIPBOARD_SET` (0x15) compositor request (`display_proto::ClipboardSet`) | C | opcode byte, `reserved:[u8;3]`, `cap:u32`, `grant:u32`, `len:u32`, LE | none | 16 bytes, posted, no reply | reserved bytes 0 (`NonZeroReserved`); `len` outside 1..=65536 is `OutOfRange` | `cap` must be the sender's and hold keyboard focus; the text is copied through `sys_grant_copy_rows_owned_by(grant, sender, …)` and must be UTF-8, or nothing changes. Text equal to the current text changes nothing (no serial step), so an echo cannot loop | CP1 2026-11-25 |
| `CLIPBOARD_GET` (0x16) compositor request (`display_proto::ClipboardGet`) | C | opcode byte, `reserved:[u8;3]`, `cap:u32`, LE | none | 8 bytes, posted; answered by `CLIPBOARD_CHANGED` | reserved bytes 0 | answered only when `cap` is the sender's and holds keyboard focus; otherwise no answer at all | CP1 2026-11-25 |
| `CLIPBOARD_CHANGED` (0xA4) compositor event (`display_proto::ClipboardChanged`) | C | opcode byte, `reserved:[u8;3]`, `cap:u32`, `grant:u32`, `len:u32`, `serial:u32`, LE | none | 20 bytes, `sys_try_send` (dropped when the queue is full and retried next turn) | reserved 0; `len` ≤ 65536; `grant` 0 exactly when `len` 0, else `OutOfRange` | sent to the focused surface's owner when the text changed since that surface last saw it, and in answer to a get. The compositor's Grant is re-shared read-only with each receiver before the event (the kernel keeps one receiver per Grant, so an earlier receiver loses access); receivers copy owner-checked against the compositor and check UTF-8 | CP1 2026-11-25 |
| `VMM_OP_CLIPBOARD` (6) `wire::vmm_session::VmmClipboardRequest` | C | opcode byte, `reserved:[u8;3]`, `session_id:u32`, `grant:u32`, `len:u32`, LE | none | 16 bytes, posted | reserved 0; `len` outside 1..=65536 refused | only from the bound launcher with the session id; copied owner-checked against the launcher's tid, must be UTF-8; queued for the guest's console, newest replacing an undelivered one | CP1 2026-11-25 |
| `VMM_EVT_CLIPBOARD` (0x85) `VmmEvent::Clipboard` | C | opcode byte, bytes 1-3 0; LE words at 4..20: `grant`, `len`, 0, 0 | none | 20 bytes (unchanged `VmmEvent::LEN`), posted, retried until taken | other bytes nonzero or `len` outside 1..=65536 is not an event | the hypervisor writes the guest's text into one 64 KiB Grant it owns and shares read-only with the bound launcher; the launcher copies it owner-checked against the hypervisor's tid and checks UTF-8 before setting the clipboard (which the compositor accepts only while the Chrome window has focus) | CP1 2026-11-25 |
| x86 guest virtio-console (virtio-mmio slot 2, `0xd0000400`, IRQ 3 shared) | G | device id 3, features VERSION_1 only (no SIZE, no MULTIPORT); announced only on the Chrome guest's command line | virtio 1.x | receiveq 0, transmitq 1 | lines that do not start with `C` are ignored | one line per text: `C`, RFC 4648 base64 of 1..=65536 UTF-8 bytes, `\n`. A line over 90000 bytes is discarded through its newline; an incomplete UTF-8 tail is trimmed, other invalid UTF-8 or empty text dropped; a transmit buffer is read up to 128 KiB. Bytes for the guest go only into buffers the guest posted | CP1 2026-11-25 |

## 27. Records from the Chrome guest's Downloads share (plan `.agents/261125-1100-chrome-kiosk-guest-resources`, phase 10)

Chromium's downloads stayed in the guest's tmpfs and were lost at exit. A host folder is now shared with the guest over virtio-9p, and VFS renames on data disks so that a download can finish (Chromium renames each `.crdownload`). Owner decision 2026-11-26 (route a: VFS FAT rename under `/mnt/disk/`). No `libs/wire` or `libs/abi` change: `RenameAt` already existed and only its admission widens. CP2 2026-11-26 (user).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| x86 guest virtio-9p (virtio-mmio slot 5, `0xd0000a00`, IRQ 3 shared) | G | device id 9, feature MOUNT_TAG; config `tag_len:u16` LE + `downloads`; one request queue; announced only on the Chrome guest's command line | 9P2000.L (other versions answered `unknown`) | msize ≤ 128 KiB + 24 | unknown message types and xattr/readlink/symlink/mknod/link/getlock answer `Rlerror(EOPNOTSUPP)`; Tlock always succeeds | every length checked before use (short header answered with NOTAG; size below 7, past the bytes sent or over msize refused); ≤ 256 fids, ≤ 16 names per walk, walks name by name below the share root (`..` stops at the root; separators, controls, `.` refused); attributes are fixed (dirs 040777, files 0100666, uid/gid 0, times 0), mode/owner/time changes ignored; truncate only to 0 or the current size; a write past the end zero-fills (≤ 64 MiB); written files are synced at clunk. Root: `/mnt/disk/<first mount>/Chrome`, else `/tmp/Chrome` | owner 2026-11-26 |
| VFS `RenameAt` / path `Rename` admission | S | existing request; now also when both names are under the same `/mnt/disk/<device>` FAT volume | — | — | `/srv/` unchanged; mount points and ancestors `Denied`; across volumes `Unsupported`; anything else `Denied` | mutate right and write access to both names; POSIX replace (file over file, directory over empty directory), not atomic; names FAT cannot hold refused before anything changes; a directory moved across parents is rebuilt so its `..` is right. Handles name paths: those under either name are flagged (`modified` / `CHANGED`), never moved | owner 2026-11-26 |
| VFS `RenameAt` / path `Rename` on `/data` | S | existing request; now also when both names are under `/data/` (CellosFS P4) | — | — | `/srv/` still moves files only (a directory answers `Unsupported`: its namespace ledger reserves the two names, never a subtree); `/data` mount point and ancestors `Denied`; anything else as above | mutate right and write access to both names; no replace (existing name `Io`); a directory moves with its subtree in one superblock flip (entries name inodes, no `..` to rewrite); moving a directory into itself or below refused (`Io`) before anything changes; quota records move with the tree | owner 2026-12-10 |

## 28. Records from the Chrome guest's sound (plan `.agents/261125-1100-chrome-kiosk-guest-resources`, phase 11)

CellOS played no sound: no driver, no service, and syscall 218 `AudioPlay` retired. CP1 2026-11-25 (user, plan checkpoint: service id `AUDIO`, `wire::audio`, catalog rows); owner go-ahead 2026-11-26 including the re-pinned x86 image recipe. CP2 pending.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `abi::syscall::service::AUDIO` | S | well-known service id 22, registered by init for `/bin/virtio-snd` | — | u16 | not in `namespace_flags` (no OWNER_WATCH) | below `PRIVATE_ID_BASE`: only init or a supervisor may register it | CP1 2026-11-25 |
| `wire::audio` `AudioOpen` (1) / `AudioWrite` (2) / `CLOSE` (3), reply `AudioReply` | C | opcode byte, `reserved:[u8;3]`, then `grant:u32` (open) or `len:u32` (write), LE; reply `status:u32, queued:u32` | none (format fixed: 48 kHz, 2 ch, S16LE) | 8 bytes each (CLOSE: opcode byte, posted); reply 8 bytes | reserved bytes 0; a write length that is 0, over 16384 or not whole frames is not a request | one client holds the stream (others `IN_USE`); a write from another sender is `NOT_OPEN`; PCM is copied from the holder's Grant owner-checked before the reply; a full queue answers `BUSY` and drops the chunk, so no client waits on audio | CP1 2026-11-25 |
| x86 guest virtio-sound (virtio-mmio slot 6, `0xd0000c00`, IRQ 3 shared) | G | device id 25; config jacks 0, streams 1, chmaps 1 (FL/FR); queues control, event, tx, rx; announced only on the Chrome guest's command line | virtio 1.x | control requests exactly their struct size; tx chain = 4-byte header + ≤ 512 KiB whole frames + 8-byte status | unknown control codes and JACK_REMAP `NOT_SUPP`; any format other than S16 / 48 kHz / 2 channels / no features `NOT_SUPP` | query ranges, strides (1..=1024) and reply room checked (`BAD_MSG`); period whole frames, buffer a multiple of it and ≤ 512 KiB; state changes follow the spec's stream lifecycle; ≤ 256 tx buffers held, completed at playback pace (192000 B/s) whether or not an `AUDIO` service exists; PCM forwarded through a 256 KiB queue, overflow dropped | owner 2026-11-26 |
| virtio-mmio `MAX_QUEUES` | K (hypervisor Cell) | 2 → 4; queue registers use each device's own queue count | — | — | other devices unchanged (`QueueNumMax` 0 beyond their queues) | — | owner 2026-11-26 |

## 29. Records from 64 KiB block reads (2026-11-26, no plan directory)

An `OP_READ_RUN` moved at most 7 sectors per VFS→driver round trip, inline in the reply, because the VFS could not read back a Grant it owned while serving a request (§20, deviation of 2026-11-12). The kernel now lets a caller-retaining service slice its own Grants at any time, and a read lands in a per-device VFS Grant. CP1 2026-11-26 (user, form: "Sửa kernel" for the GrantSlice rule, and the wire change); CP2 pending.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `GrantSlice` (syscall 210) by a `RETAINS_OUTER_CALLER` provider (the VFS) | K | register form unchanged (`kernel/src/task/syscall/grant.rs` `authorize_grant_slice_locked`, `VfsScope`) | none | n/a | — | a Grant the caller owns resolves whether or not it is serving a request, and publishes no request lease (the owner alone can free it). Before: refused outside a request (`MissingContext`), during a revoke, and during a request unless the requester owned it. A requester's Grant shared to the VFS still resolves only during that requester's request, with its lease (unchanged). Host test `a_caller_retaining_service_slices_its_own_grant_in_and_out_of_a_request` | CP1 2026-11-26 |
| `OP_READ_GRANT` (4) request | C | `block_wire::ReadGrantRequest`: `op u16, count u16, reserved u32 = 0, sector u64, grant u64` | none (new opcode; a driver without it answers NotIssued) | 24 B, longer frames accepted | non-zero reserved or `count` outside `1..=MAX_GRANT_SECTORS` (128) → not decoded → NotIssued | sender is the registered VFS; `sector + count` within the device (NVMe, AHCI before any command; virtio-blk, pvscsi, virtio-scsi by the device). The driver reads into its own DMA buffer (NVMe: up to MDTS per command, 64 KiB with a PRP list; the others: one 4 KiB page per command), then copies the whole run into the Grant through `sys_grant_copy_from_slice_owned_by(grant, vfs_tid, ..)`, which refuses a Grant the VFS does not own or one shorter than the run | CP1 2026-11-26 |
| `OP_READ_GRANT` reply | C | outcome byte | — | 1 B | all-or-nothing: the Grant is written only after every piece completed; a Grant that cannot be filled is NotIssued | the VFS copies the Grant out only on a 1-byte Completed reply. Its Grant (64 KiB, one per device, allocated on first use) is shared write-only with the provider and re-shared when the provider tid changes; after a request the provider took but never answered it is retired (kept allocated, never reused) and a fresh one replaces it | CP1 2026-11-26 |
| ostd `sys_grant_copy_from_slice_owned_by` | K (SDK) | safe facade over `GrantSlice` (`a2 = owner_tid`) | — | — | `owner_tid = 0` refused | copies all of `src` to the Grant's start or nothing; shares the one `unsafe` copy with `sys_grant_copy_from_slice` | CP1 2026-11-26 |

## 30. Records from batched guest networking (2026-11-26, no plan directory)

A guest's frames crossed the hypervisor Cell, the net service and the NIC driver one IPC round trip per frame per hop, and the e1000 driver held 16 receive descriptors: an 8 MiB guest download ran at 0.4 MiB/s. User request 2026-11-26 ("làm tiếp phần mạng để tải trang nhanh hơn"); CP2 approved by the user 2026-12-03.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| Net raw request `l2_batch::OP_SEND` (0x40) | C | `[0x40][records]`, records `[len u16 LE][frame]` (`wire::l2_batch`) | none (new raw opcode; `NetRequest` discriminants end at 0x14 and raw TLS uses 0x15, 0x30-0x32, pinned by a host test) | ≤ IPC buffer less the identity trailer | a record out of 14..=1514 or past the buffer ends the batch | admitted with the L2 right (`rights::admit`, host test); each frame passes the `L2Send` source check (`admit_port_tx`) and is queued for the NIC; reply `NetResponse::Frames { count, bytes }` counts the leading frames queued, without waiting for the driver | user 2026-11-26 |
| Net raw request `l2_batch::OP_RECV` (0x41) | C | `[0x41][guest_mac 6][max_frames u16 LE][grant u64 LE]`, 17 B | none | 17 B prefix | short → `Err(Failure)` | the L2 right; opens the port as `L2Recv` does; pops up to `max_frames` queued frames and copies them as records to the start of the caller's Grant in one `sys_grant_copy_from_slice_owned_by(grant, sender, ..)` (refused unless the sender owns it and shared it to the service); reply `Frames { count, bytes }`, `count` 0 = nothing queued. The driver is not asked during the request (its IPC would end the caller context the Grant copy needs); the turn's pump drains it before every receive | user 2026-11-26 |
| `NetResponse::Frames { count: u16, bytes: u32 }` | C | appended variant (index 10) | — | postcard | — | answers only the two raw batch requests | user 2026-11-26 |
| NIC wire `OP_RX_BATCH` (3) | C | `[3][grant u64 LE]` → `[NicStatus][count u16 LE][bytes u32 LE]` (`wire::proto::nic`) | none (a driver without it answers one `Failed` byte; the net service then uses `OP_RX` for that driver) | 9 B / 7 B | — | only the live net service is served (unchanged gate); the driver receives every ready frame that fits 64 KiB into a staging buffer and copies the records into the service's Grant owner-checked; a frame is taken from the device only when any frame still fits. Implemented in `libs/nic-driver` for every chip on it; virtio-net and DWC2 keep `OP_RX` | user 2026-11-26 |
| Net service → NIC driver commands | C | the same requests as one exact operation (`ostd::ipc::call_bytes`, 20 ticks) instead of a rendezvous send followed by a masked receive | — | — | — | a command the driver never took (`PreDispatchTimeout`, `Busy`) keeps the driver cached; one it took and did not answer, or a driver death, drops it. Measured: driver deadlines in a bench run 5-34 → 0 | user 2026-11-26 |
| Syscall allowlists | K (catalog of the Cells' own `declare_syscalls!`) | `/bin/net` + `GrantSlice`, `GrantAlloc`, `GrantShare`; the nine `libs/nic-driver` Cells + `GrantSlice` | — | — | — | `GrantSlice` resolves only Grants shared to the caller (or its own); the service owns the driver batch Grant and shares it write-only | user 2026-11-26 |

## 31. Records from the x86 guest's 8259 in the kernel (plan `.agents/261203-1900-chrome-guest-net-latency`, phase 03)

Every guest interrupt cost four 8259 port accesses (mask, unmask, EOI), each a return from `RunVcpu` to the hypervisor Cell: 27.7k of 69.6k returns in a Chrome bench run, under a nesting where each return costs ~10 trapped VMX/MSR operations. CP1 2026-12-04 (user: "làm 1, anh duyệt CP1 cho phase 03"), CP2 2026-12-04 (user). No layout, number or `ViVmExit` discriminant changes.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `InjectIrq` (225) on x86, `intid` 0..=15 | K | syscall 225, `a2 = intid`; text in `libs/abi/abi/syscalls.toml` | none | registers | before: raised nothing; now ISA line `intid` of the VM's 8259 pair. 16..=255 unchanged (vector, returns 0); larger values raise nothing | VM and vCPU must be the caller's (unchanged). The line is latched while the guest masks it or has not set the master's vector base, then raised once as vector base + line on the VM's first vCPU (mailbox and kick on VMX, the vCPU's pending set on SVM); a base that maps a line below vector 16 raises nothing; slave lines are latched, never delivered. Returns the master's interrupt mask (before: always 0) | CP1 2026-12-04 |
| `ViVmExit::PortIn` / `PortOut` on x86 | K (values G) | discriminants unchanged | `VERSION = 2` unchanged | 80 bytes unchanged | — | ports 0x20, 0x21, 0xA0, 0xA1, 0x4D0, 0x4D1 are no longer reported: the kernel serves them (VMX inside the run, SVM between entries) with the model the Cell had: ICW1-4, OCW1 mask, command ports read 0, data ports read the mask, ELCR kept; `IN` merges into AL/AX, zero-extends EAX. The VMM's own 8259 model is removed | CP1 2026-12-04 |

## 32. Records from the directed yield on async IPC (plan `.agents/261203-1900-chrome-guest-net-latency`)

A task that parked for a reply let every task queued before its peer run first, and a provider that replied and parked left its caller behind the same queue: commands between the net service and a NIC driver took 1-5 ms. CP1 2026-12-03 (user, both halves), CP2 2026-12-04 (user). No syscall, layout or record changes: only which ready task a hart picks next.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| Async IPC wait (`IpcWait`, `WaitCompletion` with the IPC source) and reply completion | K (scheduling, observable as latency) | `kernel/src/task/async_ipc.rs` `run_pending_peer_next`, `terminal`; `sched::hart_local::ready::run_next` | — | — | — | a task about to park for a reply, whose pending operations are all with one peer, moves that peer to the front of the peer's own priority queue on the current hart (a task waiting on several peers moves none, so none is starved); a reply moves the caller it wakes the same way. Only an entry already queued on this hart moves; priority classes and other harts are untouched. Measured: net service ↔ driver commands 1-5 ms → under 250 µs | CP1 2026-12-03 |

## 33. Records from the x86 guest's virtio interrupt status in the kernel (plan `.agents/261204-1546-virtio-mmio-isr-in-kernel`, phase 02)

Every guest virtio interrupt cost a status read (slot offset 0x060) and an acknowledgement write (0x064) per device on the line, each a return from `RunVcpu` to the hypervisor Cell: 48 % of all returns in a Chrome soak, 40 % from line 3 alone, which five devices share. CP1 2026-12-04 (user: "làm phase 02, anh duyệt CP1 theo phương án a3"). No layout, number, allowlist bit or `ViVmExit` discriminant changes.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `InjectIrq` (225) `a3` on x86, `intid` 0..=15 | K | syscall 225, `a3`; encoders `abi::hypervisor::virtio_isr_set` / `virtio_isr_clear`; text in `libs/abi/abi/syscalls.toml` | none | registers | before: `a3` ignored; now `0` unchanged, `0x8000_0000 \| slot \| bits << 8` (bits 1 used buffer, 2 configuration change) sets the slot's status and raises line `intid` on the slot's rising edge, `0x4000_0000 \| slot` clears the slot. Any other value, a non-zero `a3` with a vector, or on AArch64: `InvalidInput`, no effect | VM and vCPU must be the caller's (unchanged); slot 0..=31; the kernel's decoder is checked against the ABI's encoders at compile time. Returns the master 8259 mask as for a line | CP1 2026-12-04 |
| `ViVmExit::MmioRead` / `MmioWrite` on x86 | K (values G) | discriminants unchanged | `VERSION = 2` unchanged | 80 bytes unchanged | — | 4-byte reads of slot offset 0x060 and 4-byte writes of 0x064 in the virtio-mmio window (`0xd000_0000`, 32 slots of 0x200) are no longer reported: the kernel serves them (VMX inside the run, SVM between entries). A read returns the slot's status bits zero-extended; a write clears the written bits and, if bits remain, raises the slot's line again. Other widths and offsets are reported as before | CP1 2026-12-04 |

## 34. Records from launch roles (ADR-0038 B1, plan `.agents/261207-1600-adr0038-launch-roles`)

The kernel selected the GUI launch edges and the Ocel engine publish right by the caller's signed program name (`desktop`, `terminal`, `chrome`, `activator`). They are now selected by a signed launch role; the kernel names no GUI caller. ADR-0038 B1 accepted 2026-12-07; CP1 2026-12-07 (user approved the exact `libs/abi/src/launch-role.rs` delta), CP2 2026-12-07 (user, after the diff, host tests, the Tier 3 Chrome and Ocel QuickJS lanes and an independent review). No syscall, record, manifest or allowlist byte changes; `CellImage` (syscall 441) does not carry the role.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `__ViCell_role` | K, inside signed bytes | one non-`NOBITS` section, emitted only by `scripts/sign-cell.py` from `config/launch-roles.toml` (program name → role); any copy in the input is removed first | none (raw value) | exact ASCII `app-launcher`, `shell-host`, `guest-launcher` or `engine-activator` (`abi::launch_role::LaunchRole`) | absent, duplicated, `NOBITS` or any other value → no role, the image still loads | read with the duplicate-refusing `ElfSections` parser; believed only for a signature-verified image whose Cell root the kernel launched from a kernel-resolved `/bin` install (`Task::launch_named`); bound once with the image (`Task::bind_image`) and shared by the Cell's threads; trusted init holds none | approved 2026-12-07, frozen |
| Role edges | K | `kernel/src/loader/launch_profile/gui.rs` `role_profile`, `gui-apps` only | — | — | — | `app-launcher`: reviewed user targets with their reviewed ceiling (Path, Elf); `shell-host`: `/bin/cellbox` with `SHELL_EDGE` (Path); `guest-launcher`: `/bin/hypervisor` with its boot row (Path); `engine-activator` with `SpawnCap`: the three demand engines with their boot rows, lifecycle authority required (Path, Elf). Each equals the named edge it replaces. A role holder is judged by its role alone, never also by its program name; a core kernel honours no role (host tests `each_role_reaches_exactly_its_reviewed_edges`, `a_role_holder_gets_no_edge_from_its_program_name`, `core_kernel_has_no_gui_row_or_edge`) | approved 2026-12-07, frozen |
| `RegisterService` `OCEL_JS` / `OCEL_PDF` | K | `kernel/src/task/syscall/authority.rs` | — | — | — | caller holds `engine-activator` (was: program name `activator`), `flags = 0`, target is a live root it launched; `gui-apps` only | approved 2026-12-07, frozen |

## 35. Records from signed row classes (ADR-0039, plan `.agents/261208-0900-gui-catalog-row-classes`)

The graphical stack's 18 catalog rows (`kernel/src/catalog/gui.rs`), init's GUI boot edges (`INIT_BOOT_CELLS`), the engine activator's targets (`DEMAND_ENGINES`) and the browser-engine profile's `/bin/ocel-quickjs` literal left the kernel. The image installed at such a path declares a row class; the kernel holds only the closed set of class rows. CP1 2026-12-08 (user approved the exact `libs/abi/src/row-class.rs` delta), CP2 2026-12-08 (user, after the diff, host tests, the Tier 3 Chrome and rv64 Ocel QuickJS lanes and an independent review). No syscall number, record, manifest, policy or allowlist byte changes; `RegisterService` refuses `OCEL_ACTIVATOR` except for init's engine-activator child.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `__ViCell_class` | K, inside signed bytes | one non-`NOBITS` section, emitted only by `scripts/sign-cell.py` from `config/launch-classes.toml` (program name → class); any copy in the input is removed first | none (raw value) | exact ASCII `boot-app`, `boot-service`, `app`, `net-client-app`, `demand-engine`, `browser-engine` or `engine-activator-service` (`abi::row_class::RowClass`) | absent, duplicated, `NOBITS` or any other value → no class, the image still loads | read with the duplicate-refusing `ElfSections` parser and believed only for a signature-verified image, on any route (it is the signed program's own row); honoured only in a `gui-apps` kernel, only at a `/bin/` non-alias path the kernel catalog does not name (`catalog::row_for`). On a caller-owned ELF route the path is the caller's label and the bytes still get only their own class row; `/bin/shutdown` and `/bin/hotswap` carry bare kernel rows so no class applies there | CP1 2026-12-08 |
| Class rows | K | `kernel/src/catalog/classes.rs`; exported as `row_classes` in `scripts/catalog.generated.json` | — | — | — | each class row equals the removed path row it replaces (host test `gui_paths_get_their_former_rows_only_from_their_class`); no class row carries `trusted_core` or guest memory | CP1 2026-12-08 |
| Deferred edge ceilings | K | `kernel/src/loader/launch_profile/class_ceiling.rs`, `task::cap::Spawner::Class` | — | — | — | an edge to a `/bin/` target without a kernel row (init, reviewed-target launchers, the engine activator, supervisor hot-swap) resolves its child ceiling from the measured class at admission; unresolved refuses the spawn before the task exists (audit code 5); a missing image on such an edge is refused the same way (`PermissionDenied`, not `NotFound`), so the edge is no existence oracle; the caller-owned ELF route without lifecycle authority accepts only a capability-free class row; the Cell-session commit re-checks with the staged class | CP1 2026-12-08 |
| Browser-engine domain admission | K | `kernel/src/loader/domain_admission.rs` | — | — | — | boot enables the profile when a verified policy is loaded; each admission needs class `browser-engine`, a capability-free grant and a capability-free policy `Permit` for the admitted path (was: the literal path `/bin/ocel-quickjs`, with the policy row checked at boot) | CP1 2026-12-08 |
| `RegisterService` `OCEL_ACTIVATOR` (19) | K | `kernel/src/task/syscall/authority.rs` | — | — | — | init's fixed activator row became a configured row (`config/services.toml`), so the kernel binds the id like `MACHINE_PIN`: only trusted init, only for its own live child holding the signed `engine-activator` role; a core kernel admits nobody (host test `register_service_admits_the_activator_endpoint_only_for_inits_role_holder`) | CP1 2026-12-08 |

## 36. VFS symbolic links (`Symlink`, `ReadLink`; CellosFS link mode)

SFTP `SYMLINK`/`READLINK`/`LSTAT` over the dev sshd. Links are stored and never followed. User approved scope a1 on 2026-12-12: the link text only, an added CellosFS inode mode with no `FORMAT_VERSION` bump, two VFS requests appended to the enum, and no resolution in the VFS or sshd.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `VfsRequest::Symlink { path, target }` (`0x30`) | W, cell ↔ VFS | appended after `Truncate` (`0x2f`); `libs/wire/src/ipc.rs` | none (positional enum) | two length-prefixed UTF-8 strings inside `IPC_BUF_SIZE` | an older VFS decodes `0x30` as unknown → `Malformed` | path-addressed and mutating. Passes the central `may_mutate` gate, then `paths::symlink_file`: not a guest-disk path, `can_write`, the `/srv` namespace lease, a healthy mount, an absent name (never replaces), quota charged at `target.len()` bytes. Only CellosFS keeps links; every other backend returns `Unsupported`. The target is opaque text and no policy checks it, because nothing resolves it. Host tests: `symlink_and_read_link_append_after_truncate`, `symlink_tests` | approved 2026-12-12 (a1) |
| `VfsRequest::ReadLink(path)` (`0x31`) | W, cell ↔ VFS | appended; replies `Data(target bytes)` | none | one string; reply ≤ 428 bytes | as above | `can_read`. Not a link or missing → `Err(Io)`; non-CellosFS → `Unsupported` | approved 2026-12-12 (a1) |
| Listing / stat of a link | W | unchanged replies | — | — | — | `ListDir`/`ListAtPage` report a link as `EntryKind::Other` (no new kind byte). `Stat` reports `(target length, is_dir = false)`. `Read`/`Write` on a link fail because the engine does not follow it. `Unlink` removes the link and leaves its target alone | approved 2026-12-12 (a1) |
| CellosFS `INODE_MODE_LINK` (3) | D, on disk | `libs/cellos-fs/src/format.rs`; a directory entry's `file_type` equals its inode mode | `FORMAT_VERSION` unchanged (added mode) | target stored inline: `flags = INLINE`, `size = inline_size` in 1..=428, no extents, UTF-8 without NUL | an engine built before this mode refuses a volume that holds a link as `Corrupted`; it never misreads one | `validate_inode` and the mount-time tree walk check the inline shape and match the entry type to the inode mode. `lookup` through a link as a directory is `NotADirectory`. Host tests: `libs/cellos-fs/tests/symlink.rs` | approved 2026-12-12 (a1) |
| SFTP `SYMLINK` (20) / `READLINK` (19) / `LSTAT` (7) | W, ssh client ↔ sshd (`dev-sshd-sftp` only) | `cells/services/sshd/src/sftp.rs` | SFTP v3 | `SYMLINK` uses OpenSSH argument order (target, link path) | — | the link path is normalised and protected like every path. A target that resolves into sshd's own store (relative to the link's directory) is refused with `PERMISSION_DENIED`. `STAT` and `LSTAT` both describe the link (mode `0120777`). `OPEN` on a link fails. Host test `links_are_stored_read_back_and_never_followed` | approved 2026-12-12 (a1) |

## 37. Shell SpawnCap (`/bin/cellbox` catalog row, 2026-12-12)

The owner chose to give the interactive shell `SpawnCap` on every image, canonical and release included, so Ctrl-C and job control can stop any non-system Cell. No syscall number, record, manifest flag or allowlist byte changes; the `__ViCell_manifest` of `cellbox` still declares `spawn = false`.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| Catalog row `/bin/cellbox` | K | `kernel/src/catalog.rs`; exported in `scripts/catalog.generated.json` | — | — | — | `request` and `boot` gain `spawn`; `SHELL_EDGE` (shell host, sshd, Phase04 driver) equals the boot row. Every other path that runs the same ELF (`/bin/cellbox-ssh`, sandbox paths) requests nothing new. Boot self-test pins that the shell keeps spawn and still pins "not a union" with `/bin/net` and `/bin/sshd`. Host tests `config_write_is_held_only_by_the_shell_edges`, `every_pre_annex_boot_row_keeps_observe_mutate` | owner 2026-12-12 |
| Operator policy row `/bin/cellbox` | P, signed | `scripts/sign-policy.py` `DEV_POLICY` | entry layout unchanged | — | — | the spawn column goes 0 → 1; a policy signed before this change narrows the shell back to no SpawnCap (own-child rule only), which is safe | owner 2026-12-12 |

## 38. VFS modification time (`StatEx`, `SetTimes`; plan P4, D1)

`ls -l`, `stat`, `find -newer`, `touch` and SFTP attributes need a file's modification time. The owner approved D1 with the plan `.agents/261213-1200-cli-dev-parity` on 2026-12-13: two VFS requests and one reply appended to their enums, `Stat` unchanged for older clients, and no CellosFS format change (the inode already carried `atime`/`mtime`/`ctime`, always 0 until now).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `VfsRequest::StatEx(path)` (`0x32`) | W, cell ↔ VFS | appended after `ReadLink` (`0x31`); `libs/wire/src/ipc.rs` | none (positional enum) | one string | an older VFS decodes `0x32` as unknown → `Malformed`; clients fall back to `Stat` | path-addressed, read-only: refused to a sealed cell, `can_read`. Missing → `Err(Io)`. Host tests `stat_ex_and_set_times_append_after_read_link`, `mtime_tests` | approved 2026-12-13 (D1) |
| `VfsResponse::StatEx { size, kind, mtime_ns }` (`0x11`) | W | appended after `FsStat` (`0x10`) | none | `kind` is `vfs_stat_kind` `FILE` 0, `DIR` 1, `SYMLINK` 2; `mtime_ns` is ns since the Unix epoch | a client meeting an unknown `kind` treats it as a file | `mtime_ns` 0 means "no time": a machine without an RTC, an entry written before this change, a directory on FAT, a mount-table directory, BootFS | approved 2026-12-13 (D1) |
| `VfsRequest::SetTimes { path, mtime_ns }` (`0x33`) | W | appended | none | one string, one varint | as `StatEx` | path-addressed and mutating: central `may_mutate`, then `paths::set_times_file`: not a guest-disk path, `can_write`, the `/srv` namespace lease, a healthy mount. Never creates; charges no quota (no bytes change). CellosFS stages it like any mutation (generation advances, synced); RamFS only under `/tmp/`; FAT only for regular files (2-second precision, clamped to 1980–2107); other backends `Unsupported` | approved 2026-12-13 (D1) |
| CellosFS `InodeRecord.mtime` / `ctime` | D, on disk | `libs/cellos-fs/src/format.rs` bytes 40..56 (already serialized) | `FORMAT_VERSION` unchanged (field existed) | u64 ns | 0 = unknown | the engine has no clock of its own: the VFS sets one before each mutation (`CellosFs::set_now`, from `GetTime` op 2, already in its allowlist). Every staged inode (written file, changed directory) takes `mtime = ctime = now`; with no clock nothing is stamped. `set_mtime` writes the requested time and stamps `ctime`. Host tests `libs/cellos-fs/tests/mtime.rs` | approved 2026-12-13 (D1) |
| FAT entry times | D | `cells/services/vfs/src/backend_fat.rs` `WallClock` replaces `fatfs::NullTimeProvider` | — | DOS date/time, UTC | no RTC → 1980-01-01, as before | fatfs stamps created and written files from the RTC; `StatEx` reads the entry's modified time back. Host test `wall_clock_stamps_writes_and_reads_back_as_epoch_ns` | approved 2026-12-13 (D1) |

## 39. CellosFS long names (`INODE_FLAG_LONG_NAMES`, 2026-12-15)

A git repository a host packed holds `objects/pack/pack-<40 hex>.idx` (49 bytes) while a CellosFS slot holds 46 name bytes, so `scp -r` of a packed repository into `/data` failed. The owner approved the format change on 2026-12-15 (choice "a"). Directory slots keep their 56-byte layout; a long name spans continuation slots, and only a directory that holds such a name changes shape.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| CellosFS `INODE_FLAG_LONG_NAMES` (`1 << 3`) | D, on disk | `libs/cellos-fs/src/format.rs`; only together with `INODE_FLAG_DIR_BLOCKS` | `FORMAT_VERSION` unchanged (added flag) | with the flag, `inline_size` counts 56-byte slots, not entries. A long entry is a head slot (`name_len` 47..=255, the first 46 bytes) followed by `ceil((len - 46) / 56)` continuation slots of raw name bytes, zero padded; an entry may cross a block boundary | an engine built before the flag refuses such a directory as `Corrupted` (unknown flag); it never misreads one. A volume without long names is byte-identical to before | `dir_entries` checks the flag combination, that at least one long head exists, that every continuation fits inside `inline_size` and that padding is zero; otherwise `Corrupted`. `store_dir` sets the flag exactly while a long name is present and never stores such a directory inline (a rename back to short names restores the older inline/block shape). Names are 1..=255 bytes (`NAME_MAX`); longer is `InvalidName`. The host-only CoW experiment keeps 46. Host tests `libs/cellos-fs/tests/long_names.rs` | owner 2026-12-15 (a) |

## 40. VFS permission bits (`SetMode`, `GetMode`; CellosFS `perm`, 2026-12-15)

`chmod` checked its mode and changed nothing, and SFTP reported every file as `0644`. Scripts made executable on a host lost the bit after `scp -p`/`sftp put` and `ls -l` could not tell them apart. The owner approved the wire and format change on 2026-12-15 (choice "c"). The bits are labels: neither the VFS nor any CellosFS code consults them, and authority stays capabilities and path policy (`docs/security-model.md`).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `VfsRequest::SetMode { path, mode }` (`0x34`) | W, cell ↔ VFS | appended after `SetTimes` (`0x33`); `libs/wire/src/ipc.rs` | none (positional enum) | one string, one varint `u16` | an older VFS decodes `0x34` as unknown → `Malformed`; `chmod` reports the failure | path-addressed and mutating: central `may_mutate`, then `paths::set_mode_file`: not a guest-disk path, `can_write`, the `/srv` namespace lease, a healthy mount. Keeps `mode & 0o777`; never creates; charges no quota. CellosFS stages it like any mutation (generation advances, `ctime` stamped) and refuses a link; RamFS only under `/tmp/`; other backends (FAT, mount-table directories, BootFS) `Unsupported`. Host tests `set_mode_and_get_mode_append_after_set_times`, `mtime_tests::set_mode_stores_advisory_bits_and_needs_mutation_authority` | owner 2026-12-15 (c) |
| `VfsRequest::GetMode(path)` (`0x35`) | W | appended | none | one string | as `SetMode` | path-addressed, read-only: refused to a sealed cell, `can_read`. Missing → `Err(Io)` | owner 2026-12-15 (c) |
| `VfsResponse::Mode(Option<u16>)` (`0x12`) | W | appended after `StatEx` (`0x11`) | none | `None`, or the stored `0o777` bits | — | `None` means "never set" (or a backend that keeps none): the client shows `0644` for a file, `0755` for a directory | owner 2026-12-15 (c) |
| CellosFS `InodeRecord.perm` | D, on disk | `libs/cellos-fs/src/format.rs` bytes 500..502 (were zero padding) | `FORMAT_VERSION` unchanged (reserved bytes; checksum covers them) | u16 LE: `PERM_SET` (`1 << 15`) plus the `0o777` bits | 0 = never set, which every inode written before this change reads as; an older engine (checksum still valid: it covers bytes 0..508) ignores them and drops them when it rewrites the inode | `set_perm` refuses a link (`InvalidName`) and a missing path; the CoW experiment refuses all. Host tests `libs/cellos-fs/tests/perm.rs` | owner 2026-12-15 (c) |

## 41. Net socket listing (`wire::net_list`, raw opcode `0x42`, 2026-12-15)

`netstat`/`ss` had no source: no net request listed sockets. The owner chose visibility "A" on 2026-12-15: a caller sees its own sockets and every TCP listener (an open port is visible from the network anyway); other Cells' connections and UDP sockets only in a service built with `dev-netstat-all`, which only `scripts/build-dev-sshd-image.sh` (`CELLOS_DEV_SSHD=1`) enables.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| net list request `[0x42][after u32 LE]` | W, cell → service-net, raw bytes | first byte `wire::net_list::OP_LIST`; typed `NetRequest` ends at `0x14`, raw TLS takes `0x15`/`0x30-0x32`, L2 batches `0x40-0x41` (pinned by `the_opcode_stays_off_every_other_net_request_byte`) | none | 5 bytes; raw IPC carries no length, so the service reads the zero-padded window and refuses any nonzero byte past 5 | an older service-net reads `0x42` as a raw TLS request it cannot parse and drops it: the client times out and reports "does not list sockets" | `rights::admit` admits it with no right (it creates no reach) before the raw TLS branch; `handlers::handle_request` serves it after L2 batches. A shorter request or nonzero trailing bytes → `NetResponse::Err(Failure)`. Read-only: no socket state changes | owner 2026-12-15 (a) |
| list reply `NetResponse::Data(page)` | W | existing `NetResponse::Data` | none | page = `[next u32][count u8]` + `count` × 28-byte records (`proto, state, flags, pad, local addr/port, remote addr/port, recv-Q, send-Q, owner cell id u64`); ≤128 records (3589 B). Revised 2026-12-15 (owner "c"): 20 → 28 bytes for the owner Cell id; client and service ship in the same image, so no version byte | `next` 0 ends the listing; `flags` bit 0 = the caller's own socket, other bits 0; owner cell id 0 = no recorded owner | the service lists caps above `after` in cap order and filters each by owner (`SocketOwner`, cell id + generation): own, TCP `Listen`, or everything under `dev-netstat-all`. Management sockets (DHCP, DNS) hold no cap and never appear. The client refuses a page whose length disagrees with `count` and stops after 8 pages. Host tests `handlers::list::tests`, `rights::tests::a_socket_listing_needs_no_right`, `cmd_sys::tests::netstat_*` | owner 2026-12-15 (a) |

## 42. Cell stop/continue and foreground input suspend/resume (plan `.agents/261220-1520-cell-stop-continue-job-control`)

Job control (`Ctrl-Z`, `bg`, `fg`, `jobs [-l|-p]`, `kill -STOP/-TSTP/-CONT`) and background job output relay during bare external commands are implemented strictly inside the existing dispatch-gated `CellSessionV1` (syscall 262) and `wire::session` boundaries, without adding a syscall number, `__ViCell_syscalls` allowlist bit, or POSIX signal table. Every `ObjectRefV1` (`op`, `receipt`, `session`, `child_op`) is 16 bytes (`id: u64, generation: u64`). Stop reason constants: `STOP_REASON_USER = 1`, `STOP_REASON_TSTP = 2`, `STOP_REASON_TTIN = 3`. Owner approved CP1 and CP2 on 2026-12-21.

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `CellSessionV1` `StopOperation` | K, kernel lifecycle op | `KernelOp = 31` (`libs/abi/src/cell_session.rs`) | v1 | req 24 B (`op: ObjectRefV1, reason: u32, rsv: u32`); rep 16 B (`stop_seq: u64, live: u32, rsv: u32`) | `rsv != 0` or `reason ∉ 1..=3` → `Malformed` | `actor == op.owner` OR live registered `service::INPUT` holding an active (`kind=1, state=1, !restored`) receipt in `op`'s subtree (`WrongOwner`); `op` active (`Cancelled`); ≥1 live committed stage (`Stale`); Critical Service Guard checked across all live stages in subtree before stopping any (`Denied`) | CP1+CP2 2026-12-21 |
| `CellSessionV1` `ContinueOperation` | K, kernel lifecycle op | `KernelOp = 32` | v1 | req 24 B (`op: ObjectRefV1, rsv: u64`); rep 8 B (`resumed: u32, rsv: u32`) | `rsv != 0` → `Malformed` | `actor == op.owner` (`WrongOwner`); `op` active (`Cancelled`); ≥1 live committed stage (`Stale`); clears stop state, restores paused heartbeat deadlines, wakes all `Stopped` threads in subtree | CP1+CP2 2026-12-21 |
| `CellSessionV1` `SuspendSessionInput` | K, kernel input-binding op | `KernelOp = 33` | v1 | req 40 B (`receipt: ObjectRefV1, session: ObjectRefV1, rsv: u64`); rep 0 B | `rsv != 0` → `Malformed` | `actor == receipt.issuer` (`service::INPUT`, `WrongOwner`), `receipt.kind == 1`, `receipt.state == 1`, `seal.session == session` (`WrongSession`), `!restored && !suspended` (`Denied`), target child live (`InvalidChild`) and target `op` already stopped (`Denied`); flushes controller baseline rings, wakes readers blocked on child stdin into `Stopped`, marks `receipt.suspended = true`, keeps `producers` open | CP1+CP2 2026-12-21 |
| `CellSessionV1` `ResumeSessionInput` | K, kernel input-binding op | `KernelOp = 34` | v1 | req 40 B (`receipt: ObjectRefV1, session: ObjectRefV1, rsv: u64`); rep 0 B | `rsv != 0` → `Malformed` | `actor == receipt.issuer` (`WrongOwner`), `receipt.kind == 1`, `receipt.state == 1`, `seal.session == session` (`WrongSession`), `suspended && !restored` (`Denied`), target child live (`InvalidChild`), no other active non-suspended kind-1 receipt on `session` (`WrongEpoch`); clears `receipt.suspended = false` | CP1+CP2 2026-12-21 |
| `CellSessionV1` `QueryOperationStop` | K, kernel lifecycle query | `KernelOp = 35` | v1 | req 24 B (`op: ObjectRefV1, rsv: u64`); rep 24 B (`stopped: u32, reason: u32, stop_seq: u64, live: u32, rsv: u32`) | `rsv != 0` → `Malformed` | `actor == op.owner` OR live receipt issuer in `op`'s subtree (`WrongOwner`); read-only; unledgered | CP1+CP2 2026-12-21 |
| `InputOp` `SuspendForeground` | W, controller ↔ `service-input` | `InputOp = 32` (`libs/abi/src/cell_session.rs`) | v1 | req 48 B (`session: ObjectRefV1, epoch: u64, child_op: ObjectRefV1, rsv: u64`); rep 16 B (`next_epoch: u64, saved_mode: u32, rsv: u32`) | `rsv != 0` → `Malformed` | `sender == session.controller` (`WrongOwner`), `epoch == session.epoch` (`WrongEpoch`), not frozen/pasting and `suspended.len() < 8` (`WouldBlock`), active committed `foreground.operation == child_op` (`InvalidChild`); ensures `child_op` stopped, cancels open trust prompt, calls `SuspendSessionInput`, saves child modes/cursor into `session.suspended`, advances `session.epoch` | CP1+CP2 2026-12-21 |
| `InputOp` `ResumeForeground` | W, controller ↔ `service-input` | `InputOp = 33` | v1 | req 48 B (`session: ObjectRefV1, epoch: u64, child_op: ObjectRefV1, rsv: u64`); rep 16 B (`next_epoch: u64, restored_mode: u32, rsv: u32`) | `rsv != 0` → `Malformed` | `sender == session.controller` (`WrongOwner`), `epoch == session.epoch` (`WrongEpoch`), not frozen/pasting and no active un-restored foreground (`WouldBlock`), `child_op` in `session.suspended` (`InvalidChild`); calls `ResumeSessionInput`, restores child modes/cursor and `reader_epoch = f.bound_epoch`, queues `RESIZE`, advances `session.epoch` | CP1+CP2 2026-12-21 |
| `wire::session::event_kind::SUSPEND` | W, session control event | `kind = 11` (`libs/wire/src/session.rs`) | v1 | standard 24 B `EventHeaderV1` envelope (`flags = 0, payload_len = 0`) | non-zero `flags` (`InvalidFlags`) or non-empty payload (`Malformed`) | Emitted only by `service-input` on `KEY('z'\|'Z', CONTROL, pressed=1)` when `!raw_mode`, `!in_paste`, and no active foreground child | CP1+CP2 2026-12-21 |

## 43. Varlink-inspired declarative C2C contracts, bulk upgrade, and dev guest bridge (plan `.agents/261221-0825-varlink-inspired-c2c-evolution`)

Userspace C2C contract envelope, caller-allocated `LocalPipe` bulk framing, and dev-only Tier-3 guest bridge frames. Owner approved all six proposals and the five-phase plan on 2026-12-21. Zero `libs/abi`, `libs/types`, or `kernel` byte changes (`Law 1` frozen surfaces untouched).

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `C2cMethodHeader` (`wire::c2c_schema`) | C | byte-0 magic/version `0xC2` (`Spec 17 §3`), 16 B LE `{magic_ver: u8, mode_flags: u8, export_id: u16, payload_len: u16, reserved: u16, schema_digest8: u64}` | `0xC2` (v1); any other byte refused | 16 B header + `payload_len` (`0..=4048`) inside the `4064 B` attested receive window; bytes past `16 + payload_len` are ignored zero-padding | `reserved != 0` or `mode_flags & !FLAG_GUEST_PROXIED != 0` refused (`MalformedHeader`); `export_id == 0` refused | `Incoming::has_operation()` checked before any reply (raw mailbox posts never answered); full header, `schema_digest8`, `export_id`, and `FLAG_GUEST_PROXIED` (`sender_is_live_provider(HYPERVISOR)` + `guest_exportable` + strip `caller.flags` into `CallerOrigin::GuestBridge`) validated before payload decode or handler execution | owner 2026-12-21 (no Law-1 delta) |
| `LocalPipe` bulk upgrade stream (`wire::c2c_upgrade`) | C | negotiated via `UpgradeHandshake` over `0xC2`; chunks `[chunk_len: u32 LE (>0), bytes]` terminated by 17 B sentinel `[0u32, status: u8, total_bytes: u64 LE, crc32: u32 LE]` | v1 (enclosing `0xC2` schema) | `chunk_len <= 16 KiB`, cumulative bytes `<= max_bytes`, exact 17 B sentinel trailer (trailing bytes refused) | unknown `status != 0` aborts stream; duplicate active pipe id or mismatched `PipeEnd` bit (`peer_end & 1`) refused at handshake | caller allocates pipe (`Account::Memory` billed to caller) and immediately closes local `peer_end` copy; raw `Ok(0)` EOF prior to the 17 B sentinel or CRC32/length mismatch classifies as `CallOutcome::Uncertain` (never silent truncation) | owner 2026-12-21 (no Law-1 delta) |
| `C2CB` guest-bridge frame (`wire::c2c_guest_bridge`) | G | magic `"C2CB"`, 36 B LE header `{magic[4], version: u8, kind: u8, flags: u16, request_id: u64, service_id: u16, export_id: u16, credit: u16, payload_len: u16, deadline_ms: u32, reserved: u32, crc32: u32}` over VirtIO-MMIO Slot 7 (`0xd000_0e00`) | exact `version = 1`; other refused | 36 B header + `payload_len` (`0..=3_712`) | `kind` outside `1..=15`, `flags` outside `CONTINUES \| UPGRADED \| FIN_TX`, `reserved != 0`, or IEEE CRC-32 mismatch refused and stream buffer cleared | Host VMM treats all guest bytes as untrusted root-forgeable input: verifies CRC-32, bounds, and `GuestBridgeGate` (`service_id <= 31` hard-denied, exact export/digest allowlist, `FLAG_GUEST_PROXIED` stamped, virtualized `GuestStreamTable`) outside `Mutex<Machine>` before any `PendingCall::submit` | owner 2026-12-21 (dev-only `guest-c2c-bridge-dev`) |
| `/etc/cellos/guest-c2c-bridge.cfg` (`service-hypervisor::c2c_bridge_gate`) | S | UTF-8 line-oriented policy file (`version = 1` + `allow = <service_id>:<export_id>:<schema_digest8>:<mode>:<max_credit>:<max_deadline_ms>`) loaded via handle-addressed VFS traversal (`OpenRootDir("/") -> OpenDir("etc") -> OpenDir("cellos")`) or VIFS1 `sys_open_cap` | exact `version = 1`; missing or other version fails closed (zero exports allowed) | `1..=4_096 B` (`<= 32` `allow` rows) | unknown keys, malformed fields, duplicate `(service_id, export_id)`, `service_id < 0x0100` (including all `service_id <= 31`), `export_id == 0`, or `export_id >= 0xFFF0` reject the entire policy file fail-closed | Full policy parsed and validated before `GuestBridgeGate` enables any export; `service_id <= 31` remains unconditionally denied in code regardless of policy contents | owner 2026-12-21 (dev-only `guest-c2c-bridge-dev`) |
