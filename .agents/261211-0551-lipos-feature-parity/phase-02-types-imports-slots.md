# Phase 02: Language — struct/enum, multi-file import, child slots

## Context Links
- [plan.md](plan.md) · [phase-01](phase-01-ids-callbacks-functions.md) · [spec-delta-02](spec-delta-02.md)
  (proposed 2026-12-11) · `docs/lps-language.md` §2–§3

## Overview
Give `.lps` the data types real UIs pass around, let a project split its UI across files, and let a component
wrap children supplied by its user (a `Card`-like or `Page`-like component).

## Key Insights
- Without struct/enum, a list row or a mode switch must go through `rust { }` or several parallel properties.
- Today "a component cannot contain itself" and a component element takes no children; reusable layout shells
  are impossible.
- `lipos-build` compiles each file alone; imports need a resolver shared by `lipos-build` and `lps!`.

## Requirements
- `struct Name { field: type, … }` and `enum Name { A, B }` declared in `.lps`; usable as property, callback,
  function and model item types; field access and enum comparison in expressions.
- Rust-defined types usable in `.lps` through an explicit declaration (so `rustc` checks them), not free text.
- `import { A, B } from "file.lps";` relative to the importing file; cycles are errors; `lps!` may import only
  through `lipos-build`-known paths (documented limitation if needed).
- Child slot: a component marks where the children its user writes go; a component without a slot rejects
  children with a diagnostic.

## Architecture
- Types: generated as Rust `struct`/`enum` with `Clone + PartialEq + Debug`, inside the component module and
  re-exported.
- Imports: `lipos-compiler` gets a `Project` front end (file set + resolver); `compile(src)` stays for single
  files. `lipos-build` passes the directory; cargo `rerun-if-changed` covers imported files.
- Slot: the component's tree builder takes a `Vec<Box<dyn Node>>` for the slot position; `IntoNode` keeps
  working for slot-less components.

## Related Code Files
- `tools/lipos-compiler/src/syntax/*`, `lower/{mod,ty,names,element,emit}.rs`, new `src/project.rs`
- `tools/lipos-build/src/lib.rs`, `libs/lipos-macros/src/lib.rs`
- `libs/lipos/src/lib.rs` (`__lps` additions), `docs/lps-language.md`

## Implementation Steps
1. Spec delta (types, import, slot syntax); owner approval.
2. Types: parse, check, emit; fixtures.
3. Project front end and resolver; `lipos-build` integration; rerun tracking.
4. Slots: parse, check, emit.
5. Tests, docs, AI kit entries.

## Todo List
- [x] spec delta approved (all six open points as proposed; merged into `docs/lps-language.md` §3.5–§3.7)
- [x] struct/enum (+ `extern struct/enum/type`)
- [x] import + resolver (`lipos_compiler::compile_files`, `lipos-build` compiles imports, `$OUT_DIR/lps.rs`)
- [x] slots (`slot;`, `TreeSlot::deferred`/`set_children`, `with_children`)
- [x] tests + docs (AI kit entries move to phase 08)

## Implementation notes (2026-12-11)
- Slotted components build their tree when placed: `TreeSlot::deferred(builder)` holds clones of every
  handle `new()` declared; the user's children arrive through `set_children` (named) or `with_children`.
  Building children eagerly at construction was not possible: a named component's handle exists before
  the actions its children's handlers capture.
- Struct reads in values borrow in place (`contact.name.as_str()` inside `map`); handler reads copy
  (`chosen.value().name`). Field writes are `signal.update(|v| v.a.b = value)`.
- `if`/`for` headers parse `Name {` as the body (like Rust); struct values there go in parentheses.
- Compiler modules split to keep files near the 200-line rule: `records.rs`, `calls.rs`, `assign.rs`,
  `slots.rs`, `methods.rs`, `types.rs`, `project.rs` (largest left: `widget_table.rs` data, 370; `expr.rs`
  301).
- Local gate pitfall: `cargo publish --dry-run --workspace` reused a stale registry-extracted
  `lipos-compiler-0.3.0` from an earlier dry run (same version, older mtimes). Fix: remove
  `~/.cargo/registry/src/*/lipos*-0.3.0` and the matching `target/debug/build/lipos-compiler/<hash>`.
  CI starts clean.
- Two-file success criterion covered by: lipos-build unit test (imported file compiled, watched, included
  in `lps.rs`) + eject tests compiling the two snapshots together with a hand-written twin.

## Success Criteria
- A two-file fixture (`app.lps` importing `row.lps`) builds through `lipos-build`; editing the imported file
  triggers a rebuild (lipos-build test).
- A `Page` component with a slot wraps user children; eject render test matches the hand-written builder.
- Import cycle, unknown import, children on a slot-less component: compile-fail tests.
- `scripts/check.sh` green.

## Risk Assessment
- Medium: the resolver changes `lipos-build`'s contract (directory, not glob). Keep the glob form working.
- Rollback: revert phase commits (unpublished).

## Security Considerations
Imports resolve only inside the crate's source tree; absolute paths and `..` beyond the manifest dir are errors.

## Next Steps
Phase 03 uses struct items for models.
