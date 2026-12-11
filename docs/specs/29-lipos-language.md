# The `.lipos` UI Language

**Status**: Pointer. The normative text lives in the Lipos repository.
**Last Updated**: 2026-12-11

`.lipos` declares Lipos components. `lipos-compiler` turns a `.lipos` source
into Rust builder code, reached from `build.rs` (`lipos-build`), inline (the
`lipos::lipos!` macro) or ejected (`lipos-compiler --emit rust`). There is no
runtime interpreter.

The language is owned by [dxsl-org/lipos](https://github.com/dxsl-org/lipos),
which Cellos vendors under `gui/libs/lipos*` and `gui/tools/lipos-*` (kept
identical to a Lipos commit). Read there:

- [`docs/lipos-language.md`](https://github.com/dxsl-org/lipos/blob/main/docs/lipos-language.md):
  grammar, semantics, widget table and the generated-code ABI (normative; when
  the compiler and that document disagree, the compiler has the bug);
- [`docs/lipos-syntax.md`](https://github.com/dxsl-org/lipos/blob/main/docs/lipos-syntax.md):
  a one-page syntax reference;
- [`docs/slint-to-lipos.md`](https://github.com/dxsl-org/lipos/blob/main/docs/slint-to-lipos.md):
  differences from `.slint` for code ported from Slint.

Source anchors in this tree: `gui/tools/lipos-compiler/src` (the compiler),
`gui/tools/lipos-compiler/src/lower/widget_table.rs` (the widget table) and
`gui/libs/lipos/src/lib.rs` (`__lipos`, the generated-code facade).
