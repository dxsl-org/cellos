# Plan — ADR-0038 B1: launch edges by signed role, not by GUI program name

Goal: the kernel's GUI launch edges (`desktop`, `terminal`, `chrome`, `activator`) and the
activator's `OCEL_JS`/`OCEL_PDF` publish right are selected by a signed launch role, so the
kernel source names no GUI caller. Owner accepted B1 on 2026-12-07
([ADR-0038](../../docs/decisions/0038-manifest-declared-launch-roles.md) "Decision"). Catalog
rows (`catalog/gui.rs`) and GUI target paths stay: they move in a separate policy amendment.
Orientation: [scout-report.md](scout-report.md).

## Phases

| # | Phase | Outcome | Law 1 | Status |
|---|---|---|---|---|
| 01 | [Role carrier (CP1)](phase-01-role-carrier-cp1.md) | owner approves the exact `libs/abi` delta: `__ViCell_role` section + closed `LaunchRole` set | CP1 | done: CP1 approved 2026-12-07; `libs/abi/src/launch-role.rs` + tests |
| 02 | [Kernel measures and dispatches roles](phase-02-kernel-role-dispatch.md) | verified, launch-named images carry a role; role arms give the same edge as the name arms | under CP1 | done (with 04, see Deviation) |
| 03 | [Signer assigns roles](phase-03-signer-role-table.md) | one reviewed table maps artifacts to roles; the signer alone writes the section | none (tooling) | done: `config/launch-roles.toml`, `sign-cell.py`; every route signs through it |
| 04 | [Cutover (CP2)](phase-04-cutover-cp2.md) | name arms and the `"activator"` string removed; CI green; ADR records done | CP2 | done: CP2 + condition-6 re-pin approved 2026-12-07 |

Dependencies: 01 → 02 → 04; 01 → 03 → 04. 02 and 03 can run in parallel once CP1 is signed.

## Deviation Log

- 2026-12-07: 02 and 04 landed as one change, not name and role arms side by side. Nothing
  is committed before CP2, so a coexistence stage bought no reviewable state; equivalence is
  pinned instead by `each_role_reaches_exactly_its_reviewed_edges` against the edge
  definitions. Keys of the role table are program names (`__ViCell_image`), not artifact
  file names: the kernel identifies programs by that name already.
- `libs/abi/src/lib.rs` is a pinned input of the rust-std PAL approval manifest
  (`.agents/260821-1800-tier1-rust-std-pal-feasibility`); the new module line drifts its
  digest, so the commit needs a condition-6 re-pin (owner).

## Design decision for CP1 (recommended)

Carrier: a **signer-injected section `__ViCell_role`**, read exactly like `__ViCell_image`
(believed only for a verified signature and a `launch_named` caller; duplicate, `NOBITS`,
out-of-bounds or unknown value = no role). Not a manifest v3 field because:

- the signer strips and rewrites it, so a crate cannot self-assign a role (a manifest field comes
  from crate source and passes the signer unchanged, scout §"unsafe" 3);
- no manifest version bump: v2 has no spare bytes (`cap_args_off`/`reserved` are "do not
  repurpose"), and a v3 record breaks four parsers and every older kernel;
- the role → artifact assignment is one reviewed table, so a new GUI launcher is a table row
  and a signature, never a kernel change (ADR-0038 goal).

Values: ASCII `app-launcher`, `shell-host`, `guest-launcher`, `engine-activator`; `LaunchRole`
in `libs/abi` is the closed set. The role is kernel-internal: syscall 441 `CellImage` (80 bytes)
does not change.

## Rules

- Role arms stay behind `gui-apps` in this plan: same exposure as today's named arms. Whether
  generic roles (`app-launcher`, `shell-host`) enter the core kernel is a later owner decision.
- Every role edge is proven equal to its named edge over all routes × targets before cutover.
- Under `ANCHOR_DEV` anyone can sign any role, exactly as any name today; release posture binds
  roles to the release key. No new weakness, none removed.
- Nothing in `libs/abi` is edited before CP1; nothing is committed before CP2.

## Top risks

1. Role laundering through `SpawnFromElf`/`Mem` or a copied path: gated by `launch_named`,
   the same predicate as names (`spawn.rs:98-108`, `catalog.rs:735-745`).
2. A lane that signs `service-activator` outside `cellos_sign` (scout §7) ships no role and loses
   the engine edge at cutover: phase 03 inventories every signing route.
3. `SessionPublication::current` re-checks the edge at commit: it must read the role too, or
   sessions fail after cutover (`launch.rs:654-668`).
