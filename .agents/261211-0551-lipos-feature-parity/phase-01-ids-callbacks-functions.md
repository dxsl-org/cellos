# Phase 01: Language — element ids, callbacks, functions

## Context Links
- [plan.md](plan.md) · [scout-report.md](scout-report.md) · `docs/lps-language.md` §2–§6

## Overview
Let one element read another's state, let a component expose events with arguments and results, and let `.lps`
compute values with its own functions instead of `rust { }` escapes.

## Key Insights
- Today a handler can only assign properties; a component cannot tell its parent anything except through `pub`
  properties. Every later feature (models, key handlers, timers) needs callbacks.
- Element state (a `TextEdit`'s text, a `Slider`'s value) is reachable only through `@=` into a property.

## Requirements
- Named elements and reading their exposed values: `id.text`, `id.value`, `id.checked`; `root` names the component.
- Component callbacks: declared with typed parameters and an optional return type; invoked from handlers;
  the generated struct exposes `on_<name>(Fn)` for the app, and a parent element can bind a handler to it.
- Functions in `.lps`: typed parameters and return value, expression body, may read properties (reactive when
  used in a value binding, current value in a handler). Purity rule: a function used in a binding cannot assign.
- Handler statements may call callbacks and functions.
- Diagnostics: unknown id/member, wrong argument count/type, a callback used where a value is needed.

## Architecture
- Syntax proposal (owner review, D4), Lipos's own spelling: `Element as name { … }`;
  `callback name(int, string) -> bool;`; `fn name(a: int) -> int { a * 2 }`. The final spelling goes into the
  spec delta for approval before code.
- Lowering: each named element becomes a local in the generated tree builder holding its widget handle; widgets
  that expose readable state get a `Signal` accessor in `widget_table.rs` (new property kind `exposed`).
- Callbacks lower to a `Callback<Args, Ret>` type in `lipos` (`Rc<RefCell<Option<Box<dyn Fn>>>>`), re-exported
  through `__lps`.

## Related Code Files
- `tools/lipos-compiler/src/syntax/{lexer,parser,parse_node,parse_expr,ast}.rs`
- `tools/lipos-compiler/src/lower/{mod,element,expr,handler,names,ty,widget_table}.rs`
- `libs/lipos/src/{lib.rs (__lps), signal.rs}`, new `libs/lipos/src/callback.rs`
- `libs/lipos/src/widgets/{text_edit,slider,checkbox,dropdown,list_view}.rs` (exposed state)
- `docs/lps-language.md`, `tools/lipos-compiler/tests/fixtures/widgets.lps`, snapshots, trybuild cases

## Implementation Steps
1. Spec delta for ids, callbacks, functions; owner approval.
2. AST + parser; diagnostics with spans.
3. `Callback` type in lipos; exposed-state accessors on the widgets listed above.
4. Lowering for ids, callbacks, functions; reactive vs. handler reads as in §4.2.
5. Fixtures, snapshots, eject render test, trybuild fail cases.

## Todo List
- [x] spec delta approved (merged into `docs/lps-language.md` §1–§8)
- [x] parser + AST
- [x] Callback type + exposed state (`Callback`, `TreeSlot`, `Signal::follow`/`bind`/`value`)
- [x] lowering
- [x] tests + docs (AI kit entries move to phase 08, which does not exist yet)

## Implementation notes (2026-12-11)
- Exposed members come from the widget table: a property is a member when the widget writes it back
  (slots `Bound`, `Signal`, new `Index`). `ListView.selection` (Rust value) became `selected` (fixed int,
  member as `Option<usize>` ↔ int).
- Child component bindings lower to `Signal::follow` (`:`) and `Signal::bind` (`@=`), new public API.
- Generated handlers read `signal.value()` (a copy; new public API) instead of `*signal.get()`: a `Ref` held
  across a raised callback could panic when the parent's handler writes the same signal.
- `pub fn` of a child: pure ones callable in handlers only (their reads are the child's private signals);
  action ones as statements.
- Tests: `components.lps` fixture + hand-written twin (sweep + "lipos"/Go → `found`), 4 compile-fail test
  groups (`names_calls_diagnostics_tests.rs`), `Callback`/`follow`/`bind` unit tests.
- Debt: `lower/{functions,component,expr,handler}.rs` are 295–390 lines (rule: 200); split when phase 02
  touches them.

## Success Criteria
- A fixture where a `Text` shows `edit.text` live, a `Button` calls a component callback whose return value
  decides a property, and a function computes a binding — compiles, and the eject test renders it identically
  to the hand-written builder.
- Each new diagnostic has a compile-fail test.
- `scripts/check.sh` green.

## Risk Assessment
- Medium: ids add a scope layer; shadowing rules must stay simple (no id may equal a property or variable).
- Rollback: unpublished; revert the phase commits.

## Security Considerations
Generated code stays inside `__lps` names; no new `unsafe`; `rust { }` rules unchanged.

## Next Steps
Phase 02 builds struct/enum and imports on the new scope rules.
