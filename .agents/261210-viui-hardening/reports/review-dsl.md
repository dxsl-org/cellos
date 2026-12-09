**VERDICT:** BLOCKED for publishing. The parser rewrites passthrough source text, some values miscompile without any error, the generated code is tied to `alloc::` and to internal `viui::node_widgets` paths, and the DSL has no normative grammar.

I ran the 72 compiler tests, the 2 `viui-build` tests and the 2 eject tests in `viui`; all pass. The findings marked "probe" come from running the `vi-compiler` binary on `.vi` files I wrote in `/tmp`. Line numbers are relative to `gui/`. Every fix below can be undone with a git revert. The one step that can't be undone is a crates.io publish: published versions can't be deleted and crate names stay taken, so every High item must be settled first.

## High

**[HIGH] `tools/vi-compiler/src/parser.rs:292-313`, `:795-812` (with `lexer.rs:120`) — passthrough text gets rewritten.**
- **Problem:** `if`/`for` heads and callback bodies are rebuilt by joining token text with spaces. The lexer has already removed the string quotes.
- **Probes:**
  - `clicked => { log("hi"); }` becomes `log ( hi ) ;`.
  - `Foo::bar()` becomes `Foo : : bar ( )`.
  - `if self.s == "on"` becomes `*s.get() == on`. If a binding named `on` is in scope, this is a different program and still compiles.
- `%` gives a lex error (`lexer.rs:326`) even though `BinOpKind::Rem` exists (`ast.rs:137`).
- **Fix:** slice the original source using `Span.start`/`len`, which tokens already carry (`token.rs:216-217`). Size: **S**.

**[HIGH] `tools/vi-compiler/src/eval.rs:339-368`, `:319-336`; `codegen/flex.rs:32,42` — wrong values, no error.**
- **Probes:**
  - `padding: 16px + 4px` becomes `.padding(16.0)`.
  - `spacing: 50%` becomes `50.0`.
  - `8em` is treated as 8 px.
  - `#ff000080` is accepted by the lexer but `parse_color` only handles 3 or 6 digits, so `.color(#ff000080)` is pasted into the Rust.
  - Flex typos (`justify: centre; wrap: yes;`) are dropped silently.
- **Fix:**
  - Give lengths a unit-aware type.
  - Report errors for unsupported units, arithmetic and keywords.
  - Support 8-digit colours or reject them.
- Size: **S–M**.

**[HIGH] `parser.rs:427-445`, `ast.rs:186-191` — no defined grammar.**
- **Problem:** expression parsing can't fail. Anything it doesn't recognise becomes `Expr::Raw` and is pasted into the output as Rust.
- **Probes:** `b ? "a" "c"` (no `:`) compiles to an if/else, and `text: ) ;` only fails on the `;`. The real language is "whatever rustc accepts later", and those errors point into `OUT_DIR` code.
- **Docs:** the only `.vi` documentation is one example plus a coverage paragraph (`docs/guides/viui-guide.md:135-163`, `docs/specs/28-viui.md:83-86`).
- **Accepted but ignored or rejected:**
  - `import` and `callback` declarations are parsed and then dropped.
  - `export`, `else` and `animate` are keywords that the parser rejects.
  - One component can't use another (probe: `unknown widget 'A'`).
- **Wrong claim:** the crate description says "Slint-compatible syntax" (`tools/vi-compiler/Cargo.toml:11`), but §6 of the spec rejects Slint compatibility.
- **Fix:**
  - Write a normative spec (EBNF plus semantics) at `docs/specs/xx-vi-dsl.md`.
  - Make `parse_expr` return `Result`.
  - Replace implicit Rust passthrough with an explicit escape, or keep a closed expression grammar.
  - Make every reserved keyword give a "reserved" error.
- Size: **M** (spec) + **M** (parser).

**[HIGH] `codegen/mod.rs:65,91,112`; `codegen/element.rs:41`; `codegen/flex.rs:10`; `eval.rs:516-518`; `codegen/text.rs:224,289-295`; `codegen/binding.rs:44` — generated code is tied to internal paths.**
- **`alloc::`:** the output uses bare `alloc::` paths, so std crates need `extern crate alloc` (`libs/viui-winit/examples/counter.rs:4` already works around this).
- **`viui::`:** it uses `viui::` rather than `::viui::`, which breaks if the dependency is renamed or a local `mod viui` exists.
- **Internal paths:** it names `viui::node_widgets::column::Column::new` and the `flex_box` enums directly.
- **No version check:** nothing checks that `vi-compiler` 0.1.0 and `viui-build` 0.1.0 match `viui` 0.2.0.
- **Fix:**
  - Add a `#[doc(hidden)] pub mod __vi` facade to `viui` that re-exports `String`, `Box`, `Vec`, `format!`, `Column`, the flex enums and the prelude.
  - Emit only `::viui::__vi::…` paths.
  - Emit `const _: () = ::viui::__vi::ABI_V1;` so a version mismatch fails to compile.
  - `viui::__private` (`lib.rs:69`) already uses this pattern.
- Size: **M**.

## Med

**[MED] `src/error.rs:57-63`; `src/parser.rs:59-66`; `src/lexer.rs:326-328`; `codegen/emit.rs:107`; `libs/viui-macros/src/lib.rs:38,42,49,51,55,84` — error reporting.**
- **Parse errors:**
  - They give only `line:col`, with no snippet, even though spans already hold byte ranges.
  - Messages expose `Debug` token names, e.g. `expected ';' but got 'RParen())'`.
  - A non-ASCII character prints as mojibake (`unexpected character 'Ã'`).
  - `ParseError::UnexpectedEof` is never constructed.
- **Codegen errors:**
  - They are `compile_error!("… at line N")` strings with no file name, which is ambiguous when `viui-build` compiles several files.
  - Inside `vi_design!` the line is relative to the string, not the Rust file.
- **Proc macro:** it panics, so users see "proc macro panicked".
- **Fix:**
  - Use a `Diagnostic { file, byte span, message, severity }` type, printed with a source snippet.
  - Have codegen return `Result<String, Vec<Diagnostic>>`.
  - The macro should emit a spanned `compile_error!`.
  - The build script should print to stderr and exit non-zero instead of panicking.
- Size: **M**.

**[MED] `codegen/mod.rs:68,89-103` — generated names are not hygienic (probes).**
- Property `root` produces both `pub root: Signal<i32>` and `root: Box<dyn ViNode>`.
- Property `type` produces `pub type: Signal<i32>`.
- A component named `Signal`, `Color` or `String` shadows the prelude glob import.
- Duplicate components produce duplicate modules.
- Duplicate bindings: the first one wins silently (`element.rs:66`).
- An unused private property produces `let unused = Signal::new(..)`; only `non_snake_case` and `unused_imports` are allowed, so it will warn [INFERENCE — I saw the emitted `let`, not the warning].
- **Fix:**
  - Add a semantic pass that rejects keywords, reserved names and duplicates.
  - Rename the internal field to `__vi_root`.
  - Add `unused_variables`, `dead_code` and `clippy::all` to the allow list.
- Size: **S**.

**[MED] `ast.rs:93`; `codegen_tests.rs:209-212`; `eval.rs:23` — `#=` and expression bindings.**
- `#=` is documented as "auto-recomputes", but codegen ignores the mode and a test pins it to behave like `:`.
- `text: self.n * 2` is evaluated once, while `text: self.n` updates (probe). The difference is silent.
- `ExprCtx::Reactive` is never used.
- **Fix:** either implement it (a single-signal expression becomes `.map`/`Computed`, more than one signal is an error) or remove `#=` before 1.0. Size: **M** to implement, **S** to remove.

**[MED] `eval.rs:171-368` vs `parser.rs:427-760`; `codegen/emit.rs:134` — two expression pipelines doing the same job.**
- The parser builds a typed `Expr`, while `eval_binding`, `eval_property` and `eval_callback` re-lex the raw text into a second type, `TypedExpr`.
- `\{…}` interpolation is scanned twice (`parser.rs:674` and `eval.rs:274`).
- `self.x` is rewritten with string replacement.
- Only `+=`/`-=` with an integer are recognised in handlers (`eval.rs:206`).
- **Fix:** keep one typed AST with spans and add a lowering pass; delete `TypedExpr`, `Raw` and `desugar_prop_refs`. Size: **L**. Most of the fixes above depend on this.

**[MED] `src/widget-properties.rs:9-31` vs `codegen/element.rs:66-160` — widget list kept twice; gaps against the builder.**
- **Duplication:** the widget list appears in both files, and nothing ties either to `viui::build`.
- **Builder widgets missing from `.vi`:**
  - `dropdown` is rejected on purpose.
  - `Image` is always an empty 0×0 slot (`element.rs:135`).
- **Builder methods `.vi` can't reach:**
  - Callbacks: only `Button.clicked` works (`element.rs:186`), so `TouchArea` has no `on_tap`/`on_drag` and is useless. `Slider.on_change`, `CheckBox.on_toggle`, `TextEdit.on_submit`, `ListView.on_select`, `RichText.on_link` and `Canvas.on_event` are also missing.
  - `CheckBox.label`, `TextEdit.placeholder`, `ListView.selected`/`item_heights`.
  - `Card.bg`/`border`/`padding`, `Divider.color`.
  - `ProgressBar.track`/`vertical`/`with_label`.
  - Flex `shrink`/`align_self`/`flex_child`.
- **In `viui` but in neither the builder nor `.vi`:** charts, `Dialog`, `Toast`, navigation.
- **Aliases:** eight widgets have several names: `VBox`/`Column`/`VerticalLayout`, `HBox`/`Row`/`HorizontalLayout`, `Label`/`Text`, `Progress`/`ProgressBar`, `CheckBox`/`Checkbox`, `TextInput`/`TextEdit`, `List`/`ListView`, `ScrollView`/`ScrollArea`.
- **Fix:**
  - Keep one declarative table per widget: name, builder function, typed modifiers and callback signatures.
  - Generate both validation and codegen from it.
  - Add a fixture that uses every entry and compiles it in `vi_eject_tests`.
  - Pick one canonical name per widget before publishing.
- Size: **M**.

**[MED] `tools/viui-build/src/lib.rs:27,50,98-110`; `tools/viui-build/.cargo/config.toml:3`.**
- `rerun-if-changed` is emitted only for files that already exist, so adding a new `.vi` file doesn't trigger a rebuild.
- The output is named after the file stem, but the doc comment says the component name.
- Parse errors panic, which adds backtrace noise.
- `config.toml` hard-codes `x86_64-pc-windows-msvc`, so `cargo test` run from that directory fails on Linux and macOS.
- **Fix:**
  - Also emit `rerun-if-changed` for the directory.
  - Offer a `try_compile(..) -> Result` API.
  - Put the file path into diagnostics.
  - Delete the config file.
- Size: **S**.

**[MED] `libs/viui-macros/src/lib.rs:60-84`; no `tests/` directory.**
- String-literal decoding is hand-rolled and applies replacements in the wrong order: the Rust literal `"a\\nb"` (a backslash then `n`) becomes a real newline.
- `\u{}`, `\x`, `\0` and line continuations aren't handled.
- The macro crate has no tests at all.
- **Fix:** decode with `litrs` or `syn::LitStr::value()`, and add trybuild pass/compile-fail tests. Size: **S**.

**[MED] Packaging: `libs/viui/Cargo.toml:14`; `tools/vi-compiler/src/lib.rs:9-15`.**
- `viui` always depends on `viui-macros`, so every `no_std` build also compiles the proc macro and the compiler on the host.
- The compiler makes `ast`, `lexer`, `parser`, `token` and `eval` public, so all of them become part of its semver surface.
- `CodeGen::generate(&mut self)` takes `&mut` on a unit struct.
- There are three entry styles: `compile` versus `compile_str` + `CodeGen`.
- Licences are inconsistent (`viui-macros` is MIT; compiler and build are Apache-2.0 OR MIT).
- `repository`, `readme` and `rust-version` are missing from the manifests.
- **Fix:**
  - Put the macros behind an optional `macros` feature (on by default).
  - Make the public API `compile(src, &Options) -> Result<Output, Vec<Diagnostic>>`, with everything else private or `#[doc(hidden)]`.
  - Use one licence.
- Size: **S**.

## Low

**[LOW] Dead code:** `parser.rs:764` (`parse_expr_raw_until_semi` under `#[allow(dead_code)]`); the comment in `parse_cmp` describes a type-angle heuristic that does nothing; tokens `KwReturn`, `At`, `Assign`, `Ampersand`, `Pipe`; `std::prelude::v1::*` imports in a std crate; stale phase notes P03/P04 in `lib.rs:6-7`.

**[LOW] `tests/snapshots/widgets.rs` (`([ 1 , 2 ])`):** layout only "matches rustfmt" through hand-tuned widths in `emit.rs`, and passthrough text isn't normalised at all. Once a byte-exact output contract is promised, small changes become breaking. Promise output stability only for the ejected code; optionally format it with `prettyplease` in the CLI.

**[LOW] `lexer.rs:188-196`:** identifiers are ASCII-only. Document it, and report the character properly instead of a byte.

## Tests

- **Compiler:** 72 tests: lexer 9, eval 9, codegen 22, expressions 15, parser 12, diagnostics 5.
- **Syntax-only check:** codegen output is checked only with `syn` (it parses but isn't type-checked), except for 2 snapshots that `viui` compiles and renders.
- **`viui-build`:** 2 tests for file discovery only.
- **`viui-macros`:** none.
- **Missing:**
  - Negative tests that the output compiles or fails as expected (trybuild).
  - Fuzzing; I found no panic paths by reading the code, but nothing guards against regressions.
  - Tests for `if`/`for` semantics and for every widget-table entry.
- **Consumers:** only `gui/cells/demos/viui-demo/build.rs` and the `viui-winit` example.

## Separate crate or merged?

Keep the compiler as its own crate.
- It needs `std` and runs on the host, while `viui` is `no_std`.
- A proc-macro crate can't export library items, so `viui-macros` must stay separate anyway.
- Rename it `viui-compiler` for a consistent crates.io namespace [INFERENCE: `cargo search` returned nothing, so name availability is unconfirmed].
- Publish `viui`, `viui-compiler`, `viui-macros` and `viui-build` from one workspace with the same version, enforced by the ABI constant above.
- Folding `viui-build` (131 lines) into `viui_compiler::build` would also work, but a thin `-build` crate follows the usual Rust pattern (`prost-build`, `cxx-build`, `slint-build`).
- In the new repo, drop the per-crate `[workspace]` sections and `Cargo.lock` files.

## Must be settled before publishing

1. A normative grammar and semantics spec, plus an explicit Rust escape (or a closed expression language).
2. The generated-code ABI: the `::viui::__vi` facade plus the version-check constant.
3. A diagnostics API with spans and file names; no panics.
4. One widget table and one canonical name per widget.
5. Reserved syntax (`#=`, `import`, `export`, `callback`, `animate`, `else`, `@`): implement each or reject it with an explicit error.
6. A minimal public compiler API.

## Keep as is

- **[POSITIVE] `libs/viui/src/vi_eject_tests.rs:41-53`:** the ejected snapshot renders pixel-identically to hand-written builder code. This is a strong contract test.
- **[POSITIVE] `codegen/emit.rs`:** `rust_str` escapes through `{:?}`, so `.vi` text can't inject code, and a test covers it.
- **[POSITIVE] Error recovery:** each failing widget becomes a `compile_error!` and the rest still type-checks. Unknown properties are reported with widget and line, and overlay widgets are rejected with an actionable message (`element.rs`).
- **[POSITIVE] No dependencies:** the lexer and parser are hand-written, and emit order is deterministic (`viui-build/src/lib.rs:88-90`).
- **[POSITIVE] Output shape:** each component becomes a module with a `Default` and `IntoNode` impl and its public properties as `pub Signal` fields. This is a clean model for ejecting to plain Rust.
- **[POSITIVE] `scripts/check-viui-standalone.sh`:** the standalone gate already includes `vi-compiler` and `viui-build`.

**Checks to run after fixes:** `cargo test` for `tools/vi-compiler` and `tools/viui-build`, `cargo test -p viui --lib vi_eject`, the new trybuild suite for `viui-macros`, and `scripts/check-viui-standalone.sh`.