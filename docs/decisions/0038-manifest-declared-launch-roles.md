# ADR-0038 — Launch edges declared by signed manifests; the kernel keeps no GUI program name

**Date:** 2026-11-22
**Status:** Accepted (B1, items 1, 2, 4 and 5) on 2026-12-07 and implemented the same day (Law 1 CP1 and CP2, `docs/abi-boundary-records.md` §34). Item 3 is out of scope; see "Decision".
**Decider:** Cellos maintainer (owner), 2026-12-07.
**Implementation authority:** This acceptance authorises the design only. Every concrete delta (manifest field, signer format, POLICY.BIN version, syscall behaviour) still needs its own Law-1 checkpoint on its exact revision.

## Context

The repository is moving toward a core repository (kernel, HAL, drivers, services, CLI tools) and a separate graphical-stack repository (compositor, `viui`, desktop and GUI applications, Ocel, Chrome). An intermediate step has landed: the kernel's GUI knowledge now sits in two modules behind the `gui-apps` Cargo feature, which is on by default and in every shipping posture.

- `kernel/src/catalog/gui.rs`: 18 catalog rows (`/bin/compositor`, `/bin/desktop`, `/bin/terminal`, `/bin/files`, `/bin/chrome`, `/bin/ocel`, `/bin/activator`, the three Ocel engines, `/bin/fb-console` and the graphical demos).
- `kernel/src/loader/launch_profile/gui.rs`: the launch edges keyed on the caller names `desktop`, `terminal`, `chrome` and `activator`, plus init's fixed edges to the GUI boot cells.
- `kernel/src/task/syscall/authority.rs`: the `activator` identity's right to publish `OCEL_JS` / `OCEL_PDF`, under the same feature.

The user-space side has since moved. The GUI crates form their own Cargo workspace (`gui/Cargo.toml`), and `gui/` is now the git submodule `dxsl-org/cellos-gui`. A core clone without the submodule is the CLI-only Cellos: its gates skip or narrow the GUI parts, and the `cli-only` CI job checks that tree. `scripts/check-gui-boundary.py` keeps the edge one-way: core never depends on `gui/`. The kernel tables above are unchanged by that move; this ADR still governs them.

With the feature off the kernel is a CLI core: those paths fail closed and those caller names have no edge. With it on (every image today) the kernel still compiles GUI program names into its trusted computing base. So a GUI repository cannot add, rename or re-scope an application without a kernel change in the core repository. ADR-0024 §3 already names path/name-selected launch policy as a contradiction to remove ("No path, service name, signature, tier, TID … alone grants operation authority").

`POLICY.BIN` cannot simply absorb these rows: today it can only **narrow** a kernel-held ceiling (request ∩ ceiling ∩ policy). Letting it **add** a launch edge would turn the operator policy into a new source of authority.

## Decision drivers

- The kernel holds no application-specific program name or caller name.
- No new ambient authority: whatever replaces a compiled edge is at most as wide as that edge, is signed, and fails closed when absent or invalid.
- The ceilings stay per path, never a union (the `catalog.rs` invariant).
- Existing images keep their behaviour through the transition. Each step can be reviewed and reverted on its own.

## Options

| Option | Summary | Assessment |
|---|---|---|
| A. Keep compiled GUI modules behind `gui-apps` (current) | Feature-gated rows and edges | Already done. It bounds the GUI code and allows a core build, but a GUI change is still a kernel change. Transitional only. |
| B1. Generic "launcher" role edges | The kernel keeps a few generic edge kinds (e.g. *app launcher: may start any reviewed user target with its own ceiling*; *shell host: may start `/bin/cellbox` with `SHELL_EDGE`*). The signed cell manifest declares which role a program holds; the kernel checks the role against a **kernel-held, closed set of role ceilings**. | Removes program names. Authority stays bounded by kernel-defined role ceilings. Needs a manifest field and a signer change. **Recommended.** |
| B2. Edges carried in a signed launch-policy blob | A new signed section lists (caller, route, target, ceiling) tuples | Most flexible, but the blob becomes an authority source. It needs its own anchor, rollback and revocation story. Not recommended without a separate threat model. |
| B3. Move launching into a userspace launcher service holding delegated spawn capabilities | ADR-0024 object-capability direction | The right long-term end state, but it depends on the Spec 25 capability cutover, which is not implemented. Out of scope for this step. |

## Proposed decision (B1)

1. **Role edges replace named edges.** `launch_profile` dispatches on a *role* taken from the caller's signed manifest, not on `caller.name`. Proposed initial roles, each mapping one-to-one to a current named edge:
   - `app-launcher` — today's `desktop`
   - `shell-host` — today's `terminal`
   - `guest-launcher` — today's `chrome`
   - `engine-activator` — today's `activator`

   The ceilings stay kernel constants; only the assignment of a role to a program moves out of the kernel.
2. **Role-specific targets stay closed.** A role either targets "reviewed user targets with their own ceiling" or a target set derived from catalog data. An example of the latter is the `engine-activator` role's targets plus the service ids it may publish. No role carries a free-form target path.
3. **The catalog rows of GUI programs move to signed data.** This is the larger and riskier half: it needs the policy format to *carry* a reviewed ceiling, not only narrow one. It is gated on an explicit amendment of the policy semantics and is **not** part of the first B1 slice. Until then the rows stay in `catalog/gui.rs`.
4. **Fail closed.** A missing role, an unknown role, a signature failure or a role claimed by an unsigned cell all yield no edge. This matches today's behaviour for unknown caller names.
5. **Transition.** The `gui-apps` feature stays the switch during the move. Each named edge is converted only after its role path passes the same host tests (`launch_profile/tests.rs`), which run in both feature configurations.

## Consequences

- Positive: once 1–2 are done, a GUI repository can ship a new launcher-type application by signing a manifest, without a kernel change. Kernel review shrinks to the role ceilings.
- Negative: the manifest gains an authority-relevant field. Signing and manifest tooling (`sign-policy.py`, the cell signer, `check-catalog.py`) must learn it. The test matrix doubles while both forms coexist.
- Unchanged: the `compositor` service id (`ServiceLookup` name table) and the `GpuFlush`/scanout registration check stay. They key on a registered service role, not on a program name, and belong to display mechanism.

## Decision (owner, 2026-12-07)

1. **B1 is accepted as an authority input under ADR-0024.** A role declared in the signed manifest selects one of a closed set of role ceilings, and those ceilings are kernel constants. Proposed-decision items 1, 2, 4 and 5 are in scope. B3 stays the long-term end state; it does not block B1.
2. **The catalog rows move in a separate amendment of the policy semantics,** not in this ADR. `catalog/gui.rs` keeps its rows until that amendment is accepted.
3. **`fb-console` belongs to the graphical stack.** The current split stands: it is an `INIT_BOOT_CELLS` entry behind `gui-apps`.
4. **Carrier (Law 1 CP1, 2026-12-07).** The role travels in a signer-written ELF section `__ViCell_role`, not in a new manifest version: the signer assigns it from the reviewed table `config/launch-roles.toml` (program name → role) and strips any copy the crate emitted, exactly as it does for `__ViCell_image`. The closed role set is `abi::launch_role::LaunchRole`. A Cell holding a role is judged by its role alone, never also by its program name. Records: `docs/abi-boundary-records.md` §34.
