# ADR-0039 — GUI catalog rows become signed row classes; the kernel keeps no GUI install path

**Date:** 2026-12-08
**Status:** Accepted 2026-12-08 (carrier C, scope "all"); Law 1 CP1 and CP2 approved the same day (`docs/abi-boundary-records.md` §35).
**Decider:** Cellos maintainer (owner).
**Amends:** [ADR-0038](0038-manifest-declared-launch-roles.md) Decision 2 (catalog rows move in a separate amendment).
**Related:** [ADR-0024](0024-cell-kernel-authority-contract.md) §3, `docs/abi-boundary-records.md` §34.

## Context

After ADR-0038 B1 the kernel names no GUI *caller*, but it still names GUI *install paths*:

- `kernel/src/catalog/gui.rs`: 18 rows (path → `request`, `boot`, `user_target`);
- `kernel/src/loader/launch_profile/gui.rs`: `INIT_BOOT_CELLS` (init's fixed edges) and
  `DEMAND_ENGINES` (the engine activator's targets, never init's);
- `kernel/src/loader/domain_admission.rs`: `/bin/ocel-quickjs` as the one domain-admissible
  artifact of the x86 browser-engine profile;
- init (`cells/tools/init`, `libs/boot-config`): the fixed `activator` row and the reserved engine paths.

A GUI repository therefore cannot add or re-scope an application without a kernel change.

`POLICY.BIN` cannot take these rows as it stands: it only narrows, has no epoch or rollback
protection, shares one public dev anchor with every default build, cannot be signed with a
release key, and lives in `kernel_fs.img`, which is compiled into the kernel binary.

## Options

| Option | Summary | Assessment |
|---|---|---|
| A. `POLICY.BIN` v9 grant rows | Policy may add a ceiling | Needs a separate anchor, epoch and release signing path; still rebuilt with the kernel. Rejected. |
| B. Separate signed `CATALOG.BIN` | Own anchor and epoch, in `kernel_fs.img` | Same rebuild coupling plus a new format and key. Rejected. |
| **C. Signed row class in the image** | The signer writes `__ViCell_class` from a reviewed table; the kernel maps a closed class set to kernel-constant rows | Same trust model as `__ViCell_role` (accepted in ADR-0038). No new key, format or rollback story. **Chosen.** |

## Decision

1. **Row classes.** `abi::row_class::RowClass` is a closed set; each class fixes the row the
   kernel used to hold per path. Values (ASCII, in `__ViCell_class`):

   | Class | `request` | `boot` | `user_target` | Init | Replaces |
   |---|---|---|---|---|---|
   | `boot-app` | — | L | L | fixed boot edge | chrome, files, terminal, desktop |
   | `boot-service` | — | L | — | fixed boot edge | compositor, fb-console |
   | `app` | — | — | L | autoload (user target) | doom, window-policy-probe, robot-dashboard, viui-demo, tetris, tetris-c, tetris-lua |
   | `net-client-app` | NET_CLIENT | L | L + NET_CLIENT | autoload (user target) | ocel |
   | `demand-engine` | — | L | L | none; engine activator only | ocel-js, ocel-pdf |
   | `browser-engine` | — | L | L | none; engine activator only; the x86 browser-engine profile's domain-admissible artifact | ocel-quickjs |
   | `engine-activator-service` | — | L + spawn | — | fixed boot edge | activator |

   L = the legacy X/M/W rights. Every class has `trusted_core = false` and no guest memory.
2. **Belief.** A class counts only for a signature-verified image, and only at a `/bin/`
   non-alias path (refined in item 7). Kernel rows win: a class never applies to a path the
   kernel catalog names, so a signed image cannot shadow or widen a core row. Only `gui-apps`
   kernels honour classes.
3. **Deferred edge ceiling.** An edge whose target has no kernel row resolves its child ceiling
   from the child's measured class after signature verification, not from the path. A spawn
   whose image carries no class, or a class without the field the edge uses, is refused before
   the task exists. The Cell-session commit re-check uses the staged class.
4. **Signer.** `config/launch-classes.toml` (program name → class), written by
   `scripts/sign-cell.py` like the role table. The catalog export, `check-catalog.py` and
   `sign-policy.py` read classes from that table for paths the kernel no longer lists.
5. **Init.** The `activator` row moves from init's fixed rows to configuration; the reserved
   engine paths leave `libs/boot-config` (the kernel refuses init → engine on its own). The
   kernel binds `OCEL_ACTIVATOR` registration to init's own child holding the
   `engine-activator` role, as it binds `MACHINE_PIN`.
6. **Unchanged.** `POLICY.BIN` keeps narrowing by path; `/bin/ocel-quickjs` keeps needing a
   policy `Permit` for the browser-engine profile, now checked for the admitted path.
7. **Belief (refined at review, 2026-12-08).** The class is believed for any verified image on
   any route, since it is the signed program's own row; where it applies is decided by the
   path (`/bin/` non-alias, no kernel row). This keeps the caller-owned ELF fallbacks of the
   desktop, the shell and the engine activator working for disk-only GUI programs. Shell-only
   tools keyed by name (`/bin/shutdown`, `/bin/hotswap`) get bare kernel rows so no class can
   reach them.

## Consequences

- Positive: the kernel source names no GUI install path or caller. A new GUI application is a
  table row and a signature; review covers the class set.
- Negative: authority for those paths now depends on the signer table; the edge ceiling is
  known only after the image is measured, so denials move from `authorize` to admission and
  come after the signature check. Unsigned GUI binaries get no row (a dev image used to admit
  them by path).
- Rollback: revert the kernel change; images signed with the section still load on old kernels
  (the section is ignored).
