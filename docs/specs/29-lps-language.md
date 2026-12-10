# The `.lps` UI Language

**Version**: 1 (generated-code ABI `ABI_V1`)
**Status**: Normative for `lipos-compiler` 0.3
**Last Updated**: 2026-12-10

`.lps` declares Lipos components. `lipos-compiler` turns a `.lps` source into
Rust builder code. The code reaches a crate in one of three ways:

- `lipos-build` from `build.rs`;
- the `lps!` macro;
- `lipos-compiler --emit rust`, which prints the code so it can be committed (ejected).

There is no runtime interpreter. This document defines the language. When the
compiler and this document disagree, the compiler has the bug.

Source anchors:
- the compiler: `gui/tools/lipos-compiler/src`;
- the widget table: `gui/tools/lipos-compiler/src/lower/widget_table.rs`;
- the generated-code facade: `gui/libs/lipos/src/lib.rs` (`__lps`).

## 1. Lexical structure

- **Whitespace and comments.** Whitespace separates tokens. Comments are `// …` to end of line and `/* … */`; block comments do not nest.
- **Names.** Names are ASCII: `[A-Za-z_][A-Za-z0-9_]*`. Any other character is an error.
- **Numbers.** `42` is an int and `1.5` is a float. A number directly followed by a unit is a length. The only unit is `px`; `%` and other units are errors.
- **Colours.** `#rgb`, `#rgba`, `#rrggbb` or `#rrggbbaa`, in hex. A missing alpha means opaque.
- **Strings.** A string is `"…"` on one line. Escapes are `\"`, `\\`, `\n`, `\t` and `\{expr}` (interpolation); any other escape is an error. The braces of an interpolation may contain strings and braces of their own.
- **Rust blocks.** `rust { … }` holds Rust source, read the way rustc reads it, so braces inside strings, chars and comments do not count. The text is copied into the output byte for byte.
- **Keywords.** `component`, `property`, `pub`, `if`, `else`, `for`, `in`, `self`, `true`, `false`, `rust`.
- **Reserved words.** These have no meaning yet, and using one is an error:
  - `import`, `export`, `callback`, `animate`, `states`, `transitions`, `global`;
  - `struct`, `enum`, `return`, `let`, `fn`, `match`, `while`, `loop`.

  The operators `@` and `#=` are errors too: `#=` was removed, and `:` already follows the properties it reads.

## 2. Grammar

```ebnf
file      = { component } ;
component = "component" NAME "{" { property | node } "}" ;
property  = [ "pub" ] "property" "<" type ">" NAME [ ":" expr ] ";" ;
type      = "int" | "float" | "length" | "string" | "bool" | "color" ;
node      = element | if | for ;
element   = NAME "{" { binding | handler | node } "}" ;
binding   = NAME ( ":" | "@=" ) expr ";" ;
handler   = NAME [ "(" [ NAME { "," NAME } ] ")" ] "=>" "{" { stmt } "}" ;
stmt      = [ "self" "." ] NAME ( "=" | "+=" | "-=" ) expr ";"
          | RUST [ ";" ] ;
if        = "if" expr "{" { node } "}" [ "else" ( if | "{" { node } "}" ) ] ;
for       = "for" NAME "in" expr "{" { node } "}" ;

expr      = or [ "?" expr ":" expr ] ;
or        = and { "||" and } ;
and       = cmp { "&&" cmp } ;
cmp       = add [ ( "==" | "!=" | "<" | "<=" | ">" | ">=" ) add ] ;
add       = mul { ( "+" | "-" ) mul } ;
mul       = unary { ( "*" | "/" | "%" ) unary } ;
unary     = ( "!" | "-" ) unary | primary ;
primary   = INT | FLOAT | LENGTH | COLOR | STRING | "true" | "false"
          | NAME | "self" "." NAME | NAME { "::" NAME } | NAME "(" [ expr { "," expr } [","] ] ")"
          | "(" expr ")" | "[" [ expr { "," expr } [","] ] "]" | RUST ;
```

How the parser tells the forms apart:
- Inside an element, a name followed by `{` starts a child element. Followed by `:` or `@=` it starts a binding; followed by `=>` or `(` it starts a handler.
- Comparisons do not chain: `a < b < c` is an error.

## 3. Components and properties

- **Struct.** A component `C` becomes `pub struct C`. `C::new()` builds its widget tree, `Default` calls `new()`, and `IntoNode` hands the tree to a parent.
- **Properties.** Each property is a `Signal` of its type. A `pub property` is also a field of the struct, which the app reads, writes and subscribes to. Any other property is private to the tree.
- **Types and defaults.**

  | `.lps` type | Rust type | Default |
  |---|---|---|
  | `int` | `i32` | `0` |
  | `float`, `length` | `f32` (a length is in pixels) | `0.0` |
  | `string` | `String` | `""` |
  | `bool` | `bool` | `false` |
  | `color` | `Color` | transparent |

- **Default values.** A default is computed once and cannot read properties.
- **The root.** A component's nodes form its root. Several nodes are stacked in a `Column`.
- **Using another component.** An element may name another component of the same file, with no bindings, handlers or children. A component cannot contain itself.
- **Name rules.**
  - Component, property, variable and parameter names must not be Rust keywords or start with `__lps`.
  - A component must not reuse a widget name or a name the generated code imports (`Signal`, `String`, `Color`, `Box`, …).
  - Duplicate components, properties, bindings and handlers are errors.
  - A variable or parameter must not hide a property or another variable.

## 4. Expressions

### 4.1 Types and operators

Expression types are int, float, string, bool, color, list and `rust`, the opaque value of a `rust { }` block that rustc checks.

**Arithmetic.**
- `+ - * / %` take numbers. Two ints give an int, with integer division; otherwise both sides are floats.
- An int is accepted wherever a float is expected.
- Strings are joined by interpolation, not `+`.

**Comparison and logic.**
- `< <= > >=` compare numbers.
- `== !=` compare numbers, or two values of the same type among string, bool and color.
- `&& || !` take bools.

**Conditional.** `c ? a : b` takes a bool condition and two branches of one type; ints and floats meet as float.

**Text.** `"…\{e}…"` formats each interpolated value, which may be a number, string, bool or `rust` value.

**Lists.** `[a, b]` is a list whose items share one type. Lists feed `for` and list-valued properties.

**Functions.** `min(a, b)`, `max(a, b)`, `abs(x)` and `clamp(x, lo, hi)` take numbers. Any other function is an error.

**Names.**
- `x` is a loop variable or handler parameter if one is in scope, else a property. `self.x` is always the property.
- `a::b` and a bare name that is not in scope are Rust paths. They are allowed only where a widget property takes a function (§6).

### 4.2 Where a value is read

Where a value is read decides what a property reference means:

| Context | Meaning |
|---|---|
| A widget value (`text: "\{n}"`), an `if` condition | Follows every property it reads. A bare property is shared as is. Otherwise the code is `a.zip(&b)…map(…)`, so any number of properties can be read. |
| A fixed property (`padding`, `color`, `width`, …), a property default, a `for` list | Computed once while the tree is built. Reading a property here is an error. |
| A handler | Reads each property's current value when the handler runs. |

A binding may hold a `rust { }` block or read properties, but not both. Inside a `rust { }` block, a property name is its `Signal`. For example, `rust { count.map(|n| …) }` passes a derived value.

## 5. Control flow

- **`if`.** `if c { A } else { B }` shows `A` while `c` holds and `B` otherwise. It is `ui::when(c, A).otherwise(B)`, and the condition follows its properties. A false `if` without `else` takes no slot in its container: no size, and no gap. `else if` chains.
- **`for`.** `for x in list { … }` builds its body once per item, when the component is built. The list is a list literal or `rust { }`, and the body may read properties reactively. Inside `Column`, `Row`, `FlexRow` and `FlexColumn`, the items become children in place; elsewhere they are stacked in a column.

## 6. Widgets

One table in the compiler defines every widget: its builder, its properties and its handlers. Unknown names give an error, with the current name when a familiar one is used (for example, `VBox` suggests `Column`).

### 6.1 Property kinds

| Kind | Accepts |
|---|---|
| value | any expression of the type (§4.2) |
| bound | a value; `@= p` shares property `p`, so the widget's edits write into `p` |
| fixed | an expression computed once |
| length | a length in px, `fill` or `shrink` |
| flag | `true` or `false` |
| keyword | one of the listed keywords |
| function | a Rust function name or path, or `rust { }` |
| Rust value | a Rust function called with no arguments, or `rust { }` |

### 6.2 The widgets

| Widget | Properties | Handlers |
|---|---|---|
| `Column`, `Row` | `padding`, `gap` (fixed), `width`, `height` (length) | — |
| `FlexRow`, `FlexColumn` | `padding`, `gap`, `width`, `height`; `justify` (start, end, center, space_between, space_around, space_evenly), `align_items` (start, end, center, stretch), `align_content` (start, end, center, stretch, space_between, space_around), `wrap` (no_wrap, wrap, wrap_reverse) | — |
| `Text` | `text` (value string), `color` (fixed) | — |
| `Button` | `text` (fixed string) | `clicked` |
| `ProgressBar` | `value` (value float), `color`, `track` (fixed), `vertical`, `show_label` (flag) | — |
| `Slider` | `value` (bound float), `width` | `changed(value)` |
| `Checkbox` | `checked` (bound bool), `label` (value string) | `toggled(checked)` |
| `TextEdit` | `text` (bound string), `placeholder` (value string), `width` | `submitted(text)` |
| `ListView` | `items` (value list of strings, or a Rust value), `item_height` (fixed), `item_heights`, `selection` (Rust value), `width`, `height` | `selected(index)` |
| `Dropdown` | `selected` (`@=` a string property, or a starting value), `items` (fixed list of strings, or a Rust value), `width` | — |
| `ScrollArea`, `Card`, `TouchArea` | one child; `Card`: `padding`, `background`, `border` | `TouchArea`: `tapped`, `dragged(dx, dy)` |
| `Divider` | `color` | — |
| `Space` | `width`, `height` (fixed) | — |
| `Image` | `pixels` (Rust value: `Signal<Option<Arc<[u8]>>>`), `width`, `height` (fixed int) | — |
| `Drawing` | `paint` (function, required), `width`, `height`, `redraw` (a property or a list of properties), `event` (function) | — |
| `RichText` | `spans` (Rust value, required), `line_spacing`, `color` | `link(url)` |
| `Markdown` | `text` (value string), `font_scale` | `link(url)` |

**Flex children.** A child of `FlexRow` or `FlexColumn` also takes `grow`, `shrink`, `min_size`, `max_size` (fixed floats) and `align_self` (start, end, center, stretch).

**Rust-only widgets.** `Dialog`, `Toast`, `LineChart` and `BarChart` are built in Rust; naming them in `.lps` is an error.

### 6.3 Handlers

A handler's parameters, when given, must match the table in number. They are local names in its statements:

| Parameter | Type |
|---|---|
| `value`, `dx`, `dy` | float |
| `checked` | bool |
| `text`, `url` | string |
| `index` | int |

Statements run in order:

- `p = e` sets a property.
- `p += e` and `p -= e` change a number property.
- `rust { }` runs Rust code.

Only properties can be assigned. A value that reads a signal is computed before the write.

## 7. Generated code (ABI v1)

- **Module.** Each component is a module `__lps_<Name>`, with the struct re-exported into the including scope. The struct's tree is held in a private field `__lps_root`.
- **Lipos paths.** Generated code names `lipos` only through `::lipos::__lps::…`, and starts with `const _: () = ::lipos::__lps::ABI_V1;`. A `lipos` that no longer provides `ABI_V1` rejects the output at compile time instead of misbehaving.
- **The including scope.** Generated code imports `super::*`, so Rust functions named in `.lps` resolve in the including module. The names it imports from `__lps` win over the including module's.
- **Lints.** The modules allow `non_snake_case`, `unused_*`, `dead_code` and `clippy::all`.
- **Requirements on the including crate.** It needs only a `lipos` dependency, under that name; `alloc` is not named.
- **Stability.** Output stability is promised for ejected code, not byte-exact output across compiler versions.

## 8. Diagnostics

- **Form.** Every error has a byte span in the source, a 1-based line and column, and a message. It is printed as `file:line:col: message` followed by the source line with the span underlined.
- **How errors are collected.**
  - A syntax error stops at the first one.
  - Semantic errors are all collected.
  - No output is produced while any error exists.
- **Where errors are reported.**
  - `lps!` reports each error at its string literal, with the line and column inside it.
  - `lipos-build` prints them with the file path and fails the build script. `try_compile` returns them.
- **Errors in Rust.** Errors inside `rust { }` blocks are rustc's, reported in the generated file.

## See also

- [Spec 28](28-viui.md): the Lipos runtime this language targets.
- [Lipos guide](../guides/lipos-guide.md): authoring guide.
