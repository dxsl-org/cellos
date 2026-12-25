# Spec delta 02: struct and enum types, imports, child slots

Status: **approved 2026-12-11 (all six open points as proposed), merged into `docs/lps-language.md` (lipos phase 02)** (plan D4). Target: `docs/lps-language.md` in dxsl-org/lipos.
On approval the sections below are merged into the spec and phase 02 starts.

## Design rules
- Plan D1: Lipos's own syntax, one spelling per construct. Slint spellings get a diagnostic that names the
  Lipos form (§8).
- Phase 00 R2/R5: every construct lowers to public Rust API a person could write. `.lps` names are Rust names: a
  `.lps` `struct Contact` is the Rust `struct Contact`, an enum variant `Status.Online` is `Status::Online`.
- Statically checked: field names, variants and argument types are checked by the compiler; types declared
  `extern` are checked by rustc.
- Lists of records and changing lists are phase 03 (`Model`); this delta gives the record types they hold.

## Changes in short

| Construct | Syntax | Where |
|---|---|---|
| Struct type | `struct Contact { name: string, online: bool }` | file level |
| Enum type | `enum Status { Online, Away, Offline }` | file level |
| Rust type | `extern struct Point { x: float, y: float }`, `extern enum Align { Start, End }`, `extern type Avatar;` | file level |
| Type use | `property <Contact> me;`, `callback picked(c: Contact);`, `fn label(s: Status) -> string` | any type position |
| Struct value | `Contact { name: "Ann", online: true }`; omitted fields take their default | expressions |
| Field read | `me.name`, `me.pos.x` | expressions |
| Field write | `me.name = "Bob";` | handlers, action functions |
| Enum value | `Status.Online` | expressions |
| Enum test | `status == Status.Online`, `!=` | expressions |
| Import | `import { ContactRow, Contact } from "rows.lps";` | top of file |
| Child slot | `slot;` in a component's tree | component body, once |
| Using a slot | `Page { title: "Inbox"; Text { … } Button { … } }` | elements naming a slotted component |

## 1. Lexical structure (changes)
- Keywords add `struct`, `enum`, `extern`, `type`, `import`, `from`, `slot`.
- Reserved words drop `struct`, `enum`, `import`; `export` stays reserved (§4: everything at file level is
  importable).

## 2. Grammar (changes)

```ebnf
file      = { import } { item } ;
item      = component | struct | enum | extern ;
import    = "import" "{" NAME { "," NAME } [ "," ] "}" "from" STRING ";" ;
struct    = "struct" NAME "{" [ field { "," field } [ "," ] ] "}" ;
enum      = "enum" NAME "{" NAME { "," NAME } [ "," ] "}" ;
extern    = "extern" ( struct | enum | "type" NAME ";" ) ;
field     = NAME ":" type ;
type      = "int" | "float" | "length" | "string" | "bool" | "color" | NAME ;   (* NAME: a struct, enum or extern type *)

node      = element | if | for | "slot" ";" ;
target    = [ "self" "." ] NAME { "." NAME } ;          (* replaces the delta-01 form *)
primary   = … | NAME "{" [ init { "," init } [ "," ] ] "}"   (* struct value *)
          | primary "." NAME ;                          (* field, member or enum variant *)
init      = NAME ":" expr ;
```

A struct value appears only in expressions, so `Contact { … }` there never reads as an element.

## 3. Types

### 3.1 Struct and enum
- `struct Name { field: type, … }` declares a record. Field types are the scalar types, other structs, enums
  and extern types; a struct cannot contain itself (directly or through others).
- `enum Name { A, B, … }` declares a choice. Variant names are written as Rust variants (`Online`, not
  `online`); the first variant is the default.
- Type, component, widget and element names share the file's namespace; a clash is an error.

| `.lps` | Rust | Default |
|---|---|---|
| `struct Contact { name: string, online: bool }` | `#[derive(Clone, Debug, Default, PartialEq)] pub struct Contact { pub name: String, pub online: bool }` | every field's default |
| `enum Status { Online, Away }` | `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)] pub enum Status { #[default] Online, Away }` | the first variant |

### 3.2 Rust types (`extern`)
- `extern struct Point { x: float, y: float }` and `extern enum Align { Start, End }` name Rust types defined in
  the including scope. The declaration lists what `.lps` uses (fields, variants); rustc checks that the Rust
  type has them with these types. The Rust type must be `Clone + PartialEq + Default` (`Copy` for enums).
- `extern type Avatar;` names an opaque Rust type: properties, parameters and callbacks may carry it; `.lps`
  cannot read into it, build it or compare it. It must be `Clone + Default`.
- The compiler emits nothing for an extern declaration.

### 3.3 Values and expressions
- `Contact { name: "Ann" }` builds a struct; fields not given take their default. Each field is checked against
  its type (an int is accepted for a float).
- `x.field` reads a field, chaining through nested structs (`me.pos.x`). A field read follows the property it
  belongs to like any property read (§4.2 of the spec).
- `Status.Online` is a variant. `==` and `!=` compare two values of one struct or enum type; `<`, `>` do not
  apply.
- Text: an enum or struct value cannot be interpolated (`\{status}` is an error); write the text with a
  conditional or a function.
- Handlers and action functions may assign a field: `me.name = "Bob";` sets that field and notifies the
  property once. `+=`/`-=` work on number fields.
- Struct and enum types are valid for properties, callback parameters and results, function parameters and
  results, and `for` items (`for c in [Contact { … }, …]`).

## 4. Imports
- `import { A, B } from "path.lps";` makes components, structs, enums and extern types of another file usable.
  Everything declared at file level is importable; there is no `export`.
- The path is relative to the importing file, uses `/`, ends in `.lps`, and stays inside the crate's manifest
  directory (no absolute paths, no `..` above it).
- Import cycles are errors (the message shows the cycle). Importing a name the file does not declare, or one
  the importing file also declares, is an error.
- `lps!` compiles one inline source and has no file to resolve paths against: `import` in `lps!` is an error
  that points to `lipos-build`.

### 4.1 Building with imports (`lipos-build`)
- `lipos_build::compile("ui/*.lps")` compiles the matching files and every file they import (transitively).
- It writes one Rust file per `.lps` file, named after its path relative to the manifest directory
  (`ui/rows.lps` → `$OUT_DIR/ui_rows.rs`; the current `<stem>.rs` names stay for files matched directly), and
  `$OUT_DIR/lps.rs`, which `include!`s them all.
- Generated code finds imported items through the including scope (it already starts with `use super::*;`), so
  all of a project's generated files go in one Rust module: `include!(concat!(env!("OUT_DIR"), "/lps.rs"));`.
- Cargo re-runs the build script when any compiled file changes, imported ones included.

## 5. Child slots
- A component marks where its user's children go with one `slot;` in its tree. A component has at most one slot.
- An element naming a slotted component may have children; they are built in the user's scope (they read the
  user's properties and names) and placed at the slot:
  - inside `Column`, `Row`, `FlexRow` or `FlexColumn`, in place, as if written there;
  - elsewhere, stacked in a `Column`.
- With no children given, the slot is empty (takes no space).
- Children on an element naming a component without `slot;` are an error.

## 6. Widgets
No change.

## 7. Generated code (additions)

| `.lps` | Rust |
|---|---|
| `struct`, `enum` | the types of §3.1, at file level in the output (re-exported like components) |
| `extern …` | nothing |
| property of struct type | `Signal<Contact>`; `me.name` in a value is `me.map(|me| me.name.clone())` (fields copied or cloned out) |
| `me.name = e;` | `me.update(|v| v.name = e);` (value computed first, as for properties) |
| `Status.Online` | `Status::Online` |
| `Contact { name: "Ann" }` | `Contact { name: String::from("Ann"), ..Default::default() }` |
| component with `slot;` | `C::new()` (empty slot) and `C::with_children(children)`, `children: impl IntoIterator<Item = Box<dyn Node>>` |
| `Page { title: "x"; A { } B { } }` | `Page::with_children(vec![A.into_node(), B.into_node()])`, then the bindings of delta 01 |

Structs are `Clone`, so reading a struct property in a value clones what the closure returns; field reads clone
only that field. Parameters of pure functions take structs by reference (`&Contact`), as text is `&str`.

## 8. Diagnostics (new)
- unknown type; field: unknown, given twice, wrong type; struct containing itself; unknown variant (lists
  them); comparing or ordering values of different or unordered types; interpolating a struct or enum;
- extern type used for something it does not support (reading, building or comparing an `extern type`);
- import: unknown file, path outside the crate or not `.lps`, cycle (shows it), unknown name in the file, name
  clash with the importing file, `import` in `lps!`;
- slot: a second `slot;`, `slot;` outside a component tree, children on a component without a slot.

Slint spellings (phase 08 list): `export component` / `export struct` → no `export` needed; anonymous
`{ x: 1 }` → `Point { x: 1 }`; lower-case variant `Status.online` → names the declared `Status.Online`;
`@children` → `slot;`.

## 9. Lowering to Rust (rule R2) and equivalence (rule R3)
New public `lipos` items: none; struct, enum and slot code uses `Signal::update`, `FlexBox::with_children` and
the types themselves.

Fixture (two files, built through `lipos-build` in a test crate and through the compiler's project API in
snapshots), with a hand-written Rust twin:

```text
// rows.lps
enum Status { Online, Away, Offline }
struct Contact { name: string, status: Status }

component ContactRow {
    pub property <Contact> contact;
    callback picked(c: Contact);
    Row {
        Text { text: contact.name; }
        Text { text: contact.status == Status.Online ? "online" : "away"; }
        Button { text: "Pick"; clicked => { picked(contact); } }
    }
}

component Page {
    pub property <string> title;
    Column {
        Text { text: title; }
        slot;
    }
}
```

```text
// app.lps
import { ContactRow, Contact, Page, Status } from "rows.lps";

component App {
    pub property <Contact> chosen;

    Page {
        title: "Contacts";
        ContactRow {
            contact: Contact { name: "Ann", status: Status.Online };
            picked(c) => { chosen = c; }
        }
        Text { text: "chosen: \{chosen.name}"; }
        Button { text: "Away"; clicked => { chosen.status = Status.Away; } }
    }
}
```

Both must render the same frames; after *Pick* and *Away*, `chosen` is
`Contact { name: "Ann", status: Status::Away }` in both.

## Open points for the owner
1. Enum value `Status.Online` (proposed) — or a bare `Online` where the type is known (shorter, but a name may
   then mean a variant or a property depending on context).
2. Slot marker `slot;` (proposed) — or a named element `Slot { }`, or Slint's `@children`.
3. Everything at file level importable (proposed, no `export`) — or an explicit `export` like Slint.
4. Struct value with its type name `Contact { … }` (proposed) — or anonymous `{ … }` inferred from the target.
5. `lps!` without imports (proposed) — the alternative, a path relative to `CARGO_MANIFEST_DIR`, works only for
   crates that keep their `.lps` files at a fixed place.
6. One slot per component in this phase; named slots (several places for children) later if an app needs them.
