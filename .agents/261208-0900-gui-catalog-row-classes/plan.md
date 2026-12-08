# Plan — GUI catalog rows become signed row classes (ADR-0039)

Goal: the kernel names no GUI install path. `kernel/src/catalog/gui.rs`, `INIT_BOOT_CELLS`,
`DEMAND_ENGINES` and the `/bin/ocel-quickjs` domain-admission literal are replaced by a closed
set of row classes carried in a signer-written `__ViCell_class` section; init's fixed
`activator` row and reserved engine paths move to configuration. Owner choice 2026-12-08:
carrier C, scope "all". Design: [ADR-0039](../../docs/decisions/0039-signed-row-classes-for-gui-catalog.md).
Orientation: [scout-report.md](scout-report.md).

## Phases

| # | Phase | Outcome | Law 1 | Status |
|---|---|---|---|---|
| 01 | [Class carrier (CP1)](phase-01-class-carrier-cp1.md) | owner approves `libs/abi/src/row-class.rs` | CP1 | done: CP1 2026-12-08 |
| 02 | [Kernel measures classes](phase-02-kernel-class-measurement.md) | verified images carry a class; `catalog::row_for(path, class)` | under CP1 | done |
| 03 | [Deferred edge ceilings](phase-03-deferred-edge-ceilings.md) | edges to class targets resolve after measurement; `catalog/gui.rs`, the two path lists and the quickjs literal are deleted | under CP1 | done |
| 04 | [Signer and tooling](phase-04-signer-and-tooling.md) | `config/launch-classes.toml`; export, `check-catalog.py`, `sign-policy.py` read it | none | done |
| 05 | [Init configuration](phase-05-init-configuration.md) | `activator` from config; reserved engine paths gone | none (init is a Cell) | done |
| 06 | [Lanes and CP2](phase-06-lanes-cp2.md) | Chrome, Ocel lanes and CI green; CP2 | CP2 | lanes run; awaiting CP2 |

Dependencies: 01 -> 02 -> 03 -> 06; 01 -> 04 -> 06; 05 -> 06.

## Deviation Log

- 2026-12-08, review: the class is believed for any verified image, not only `launch_named`
  ones (ADR-0039 item 7): `launch_named` broke the caller-ELF fallbacks of the desktop, shell
  and activator for disk-only programs. `/bin/shutdown` and `/bin/hotswap` got bare kernel
  rows so no class reaches them; `OCEL_ACTIVATOR` registration is bound to init's
  `engine-activator` child now that init configures it.
- The browser-engine boot gate is "a verified policy is loaded"; the per-engine policy factor
  moved to admission (`artifact_eligible`), which is stricter per artifact.
- `libs/abi/src/lib.rs` drifts the rust-std PAL manifest again: condition-6 re-pin at commit.

## Rules

- Each class row equals the removed path row value for value (table test against the old rows).
- Kernel rows win over classes; a class never applies to a kernel-catalogued path.
- Nothing in `libs/abi` before CP1; nothing committed before CP2.
- Classes are honoured only with `gui-apps`, like roles.

## Top risks

1. Deferred ceilings move edge refusal after image load: every caller of `authorize` with a
   class target must resolve the class before the task exists (`governed_spawn`,
   `SessionPublication::current`), or a child could run with an unresolved ceiling.
2. The ELF-route rule (authority-bearing ceiling needs lifecycle authority) is decided on the
   ceiling; it must be re-applied after resolution.
3. Unsigned GUI binaries lose their rows; every lane must sign GUI cells through `cellos-sign`.
4. `check-catalog.py` and the catalog export must not silently accept a path with neither a
   kernel row nor a class.
