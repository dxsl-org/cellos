# Phase 05: `.vi` DSL

## Context Links
- [plan.md](plan.md) D4, D5, D7 · [review-dsl](reports/review-dsl.md)

## Overview
Turn `.vi` from "whatever rustc accepts later" into a specified language with real diagnostics and a stable generated-code ABI.

## Key Insights
- Callback and `if`/`for` text is rebuilt token by token. String quotes are lost, so `log("hi")` becomes `log ( hi )`, and `s == "on"` silently changes meaning.
- Unsupported values (`16px + 4px`, `50%`, `8em`, 8-digit colours, flex typos) compile to wrong output without any error.
- Expressions are evaluated by two pipelines (`Expr` and `TypedExpr`); most fixes depend on merging them.

## Requirements
**Specification**
- A normative spec `docs/specs/NN-vi-dsl.md`: EBNF plus semantics, reserved words, and the Rust escape (D4).

**Front end**
- One typed AST with spans and a lowering pass. `TypedExpr`, `Expr::Raw` and string-replace desugaring are deleted.
- Passthrough text is sliced from the source span.
- Unit-aware lengths and colours; unsupported input is an error.
- `#=` removed or implemented (D5).
- Reserved keywords (`import`, `export`, `callback`, `animate`, `else`, `@`) give "reserved" errors.

**Diagnostics**
- `Diagnostic { file, span, message }` with a source snippet.
- The proc macro emits a spanned `compile_error!` and never panics.
- `viui-build` reports to stderr with the file path, re-runs on new files, and offers `try_compile`.

**Generated code**
- Only `::viui::__vi::…` paths.
- `const _: () = ::viui::__vi::ABI_V1;` as a version check.
- Hygienic field names.
- An allow-list for generated-code lints.

**Widgets**
- One declarative widget table that drives validation and codegen. Every builder callback and option is reachable from `.vi`, with one canonical name per widget.

**Macro and compiler crates**
- `vi_design!` string decoding via `syn::LitStr::value()`, with trybuild pass and compile-fail tests.
- `viui-compiler` (rename, D7) with a minimal public API: `compile(src, &Options) -> Result<Output, Vec<Diagnostic>>`.

## Architecture
Pipeline: lex, parse (typed AST + spans), check (names, types, widget table), lower, emit (`::viui::__vi`).

## Related Code Files
`gui/tools/vi-compiler/**`, `gui/tools/viui-build/**`, `gui/libs/viui-macros/**`, `gui/libs/viui/src/{lib.rs (__vi facade),vi_eject_tests.rs}`, `docs/specs/`

## Implementation Steps
1. Write the spec.
2. Fix passthrough slicing (S, independent of the rest).
3. Merge the AST and add diagnostics.
4. Add the semantic checks and the widget table.
5. Switch emission to the `__vi` facade and the ABI constant.
6. Fix `viui-build` and the macro, and add trybuild tests.
7. Rename the compiler crate.
8. Update the eject snapshots and the example.

## Todo List
- [ ] spec
- [ ] passthrough slicing
- [ ] typed AST + diagnostics
- [ ] checks + widget table
- [ ] __vi ABI
- [ ] viui-build/macro + trybuild
- [ ] rename

## Success Criteria
- Every probe in the review either gives the right output or a spanned error.
- The trybuild suite passes.
- A fixture using every widget-table entry compiles and renders.
- No generated path names a `viui` module other than `__vi`.

## Risk Assessment
- Medium: existing `.vi` sources may stop compiling under the stricter grammar.
- Only `counter.vi` and the snapshots exist today, so the cost is low.

## Security Considerations
`.vi` text is compiled into the binary, and string escaping (`rust_str` via `{:?}`) must stay injection-proof. With an explicit escape (D4), Rust passthrough becomes opt-in.

## Next Steps
Phase 06 publishes the compiler with the rest of the set.
