# Spec delta 01: element names, callbacks, functions

Status: **approved 2026-12-11, merged into `docs/lps-language.md` (lipos phase 01)** (plan D4). Target: `docs/lps-language.md` in dxsl-org/lipos.
On approval the sections below are merged into the spec and phase 01 starts.

## Design rules
- One spelling per construct; no second form for Slint habits (plan D1). Slint spellings get a diagnostic that
  names the Lipos form (phase 08).
- `self.` already names the component, so there is no `root`.
- Everything stays statically checked: names resolve at compile time, every call is type-checked.

## Changes in short

| Construct | Syntax | Where it may appear |
|---|---|---|
| Element name | `TextEdit as query { … }` | any element, component elements included |
| Member read | `query.text`, `counter.count` | values, handlers, functions |
| Member write | `query.text = "";` | handlers, action functions |
| Callback | `callback submitted(text: string) -> bool;` | component body |
| Callback handler | `submitted(t) => { …; return true; }` | on an element of a component that declares it |
| Pure function | `fn total(a: int, b: int) -> int { a + b }` | component body; called anywhere |
| Action function | `fn reset() { count = 0; query.text = ""; }` | component body; called from handlers |
| Calls as statements | `reset();`, `submitted(query.text);`, `counter.reset();` | handlers, action functions |
| `return` | `return e;` as the last statement | handlers of callbacks that return a value |

## 1. Lexical structure (changes)
- Keywords add `as`, `callback`, `fn`, `return`.
- Reserved words drop `callback`, `fn`, `return` (now keywords); the rest stay reserved.

## 2. Grammar (changes)

```ebnf
component = "component" NAME "{" { member | node } "}" ;
member    = property | callback | function ;
callback  = "callback" NAME "(" [ param { "," param } ] ")" [ "->" type ] ";" ;
function  = [ "pub" ] "fn" NAME "(" [ param { "," param } ] ")"
            ( "->" type "{" expr "}"          (* pure function *)
            | "{" { stmt } "}" ) ;             (* action function *)
param     = NAME ":" type ;

element   = NAME [ "as" NAME ] "{" { binding | handler | node } "}" ;

stmt      = target ( "=" | "+=" | "-=" ) expr ";"
          | call ";"
          | "return" expr ";"
          | RUST [ ";" ] ;
target    = [ "self" "." ] NAME | NAME "." NAME ;
call      = [ NAME "." ] NAME "(" [ expr { "," expr } [ "," ] ] ")" ;

primary   = … | NAME "." NAME | call ;            (* replaces the bare function-call form *)
```

## 3. Components and members

### 3.1 Element names
- `Element as name { … }` names an element. The name is visible in the whole component (also before the
  element), except:
  - a name declared inside a `for` body is visible only inside that body (one element per item);
  - a name declared inside an `if`/`else` branch is visible only inside that branch.
- Names share one namespace with properties, callbacks, functions and loop variables of the component:
  duplicates are errors. `self.x` still always means the property `x`.
- A name refers to the element itself. `name.member` reads or writes one of its **members**:
  - a widget's members are the ones its widget-table row marks *exposed* (§6.2 gains a column);
  - a component element's members are that component's `pub property`s, and its `pub fn`s for calls.

Exposed widget members in this phase:

| Widget | Member | Type | Read | Write |
|---|---|---|---|---|
| `TextEdit` | `text` | string | yes | yes |
| `Slider` | `value` | float | yes | yes |
| `Checkbox` | `checked` | bool | yes | yes |
| `Dropdown` | `selected` | string | yes | yes |
| `ListView` | `selected` | int (−1 = none) | yes | yes |

A member read follows the value the same way a property read does (§4.2): reactive in values and `if`
conditions, current value in handlers and action functions, an error in fixed properties and defaults.

### 3.2 Using another component (replaces the current rule)
An element may name another component of the same file. It then accepts:
- bindings to that component's `pub property`s: `count: 5;` (value), `count @= total;` (shared);
- handlers for its callbacks: `submitted(t) => { … }`;
- `as name`, for `name.count` and `name.reset()`.
It still takes no children (slots come in phase 02), and a component still cannot contain itself.

### 3.3 Callbacks
- `callback name(p: type, …) [-> type];` declares an event the component raises. A callback is always part of
  the component's interface (there is no `pub` on it).
- The component raises it with a call, `name(args)`, anywhere inside a handler or an action function, also
  inside an expression there: `found = submitted(input.text);`. Calling a callback in a value, an `if`
  condition, a fixed property or a pure function is an error: a callback runs code outside the component.
- A handler attaches code: in `.lps` on the element that uses the component; from Rust with
  `component.on_name(|args| …)`. Attaching again replaces the previous handler.
- With no handler attached, a call does nothing and returns the type's default (§3, types table).
- A handler of a callback that returns a value ends with `return e;`, `e` of the declared type. `return` is
  allowed only there, and only as the last statement.
- Handler parameters follow §6.3: when given, their number must match the declaration; the names are local.

### 3.4 Functions
- **Pure function:** `fn name(params) -> type { expr }`. The body is one expression. It may read properties,
  element members and parameters, and call pure functions. Used in a value or `if` condition, the binding
  follows every property and member the function reads, directly or through other pure functions.
- **Action function:** `fn name(params) { stmts }`. The body is statements, as in a handler (no `return`).
  It may be called only from handlers and other action functions.
- Recursion, direct or indirect, is an error.
- `pub fn` makes the function a method of the generated struct, callable by the app and, for action functions,
  by a parent through `name.fn(args)`. Non-`pub` functions are private to the component.
- Function names must not be `min`, `max`, `abs` or `clamp` (built-ins).

## 4. Expressions (changes)
- `name.member` (§3.1) and calls of pure functions join the primaries. The built-ins `min`, `max`, `abs`,
  `clamp` are unchanged.
- Argument types are checked against the parameters; an int is accepted for a float as before.

## 6.2 Widget table (change)
A new column **Exposed** lists the members of §3.1.

## 6.3 Handlers (changes)
Statements are assignments (now also to `name.member`), calls of callbacks and action functions, `return`
(callback handlers only) and `rust { }`.

## 7. Generated code (additions)
For a component `C`:

| `.lps` | Generated Rust on `C` |
|---|---|
| `callback submitted(text: string) -> bool;` | `pub fn on_submitted(&self, f: impl Fn(String) -> bool + 'static)` |
| `pub fn total(a: int, b: int) -> int { … }` | `pub fn total(&self, a: i32, b: i32) -> i32` |
| `pub fn reset() { … }` | `pub fn reset(&self)` |

Callbacks are held in the public type `lipos::Callback<Args, Ret>` (re-exported through `__lps`, rule R1); the
generated shape stays under `ABI_V1` (unpublished until 0.3.0, so no version bump). §9 gives the full lowering.

## 8. Diagnostics (new)
- unknown element name; unknown or non-exposed member (lists the exposed ones); writing a read-only member;
- duplicate name across properties, callbacks, functions and element names;
- call: unknown function or callback, wrong number or type of arguments, callback used in a value, action
  function used in a value, recursion (shows the cycle);
- callback handler: missing final `return`, `return` elsewhere, `return` in a handler that returns nothing,
  parameter count mismatch;
- name declared in a `for` body or `if` branch used outside it.

Slint spellings recognised in the same phase (phase 08 list): `name := Element` → `Element as name`;
`callback f(int)` → parameters need names, `callback f(value: int)`; `pure function` / `public function` →
`fn` / `pub fn`; `root.x` → `self.x`; `<=>` → `@=`.

## 9. Lowering to Rust (rule R2 of phase 00)
Every construct of this delta lowers to public Lipos API that a person could write by hand, using the one Rust
vocabulary of phase 00: widget types and their constructors (`TextEdit::new`, `Button::new`, `Text::new`),
`column!`/`row!`, `on_<handler>` methods. New public items this phase adds to `lipos` (Rust API first, in the
same change):

| Item | Purpose |
|---|---|
| `Callback<A, R>` (`new`, `set`, `call`; `Clone`, shares the handler) | component callbacks |
| `Signal` access to exposed widget state: `TextEdit::new(&sig)` writes edits into `sig` (exists), likewise `Slider`, `Checkbox`, `Dropdown`; `ListView::selected_signal` (exists) | element members |
| Component structs are `Clone` handles (see below) | `Element as name` on components |
| `TreeSlot` (shared slot holding a component's tree, taken once) | component structs as `Clone` handles |

| `.lps` | Lowered Rust |
|---|---|
| `TextEdit as input { … }` (widget) | `let input_text = Signal::new(String::new());` created first, then `TextEdit::new(&input_text)` in the tree. Each exposed member is one such `Signal`, named `<name>_<member>`. |
| `input.text` in a value | `input_text.map(..)` / `zip`, exactly like a property |
| `input.text = e;` in a handler | `input_text.set(e)` |
| `ListView as rows` / `rows.selected` | `Signal<Option<usize>>` in Rust; `.lps` sees `int`, `None` ↔ −1 (open point 3) |
| `Search as search { … }` (component) | `let search = Search::new();` then `search.clone()` placed in the tree; `search.status`, `search.reset()` used through the kept handle |
| `callback submitted(q: string) -> bool;` | private field `submitted: Callback<(String,), bool>` plus `pub fn on_submitted(&self, f)` — the same `on_<name>` shape as widget handlers (rule R5) |
| raising `submitted(x)` | `submitted.call((x,))` on a clone captured by the handler closure |
| `submitted(q) => { …; return e; }` on `Search as search` | `search.on_submitted(move |q| { …; e })` |
| pure `fn f(a: int) -> int { a + count }` | private `fn f(a: i32, count: i32) -> i32` — properties and members it reads become trailing parameters; a value `f(2)` becomes `count.map(|count| f(2, count))` |
| `pub fn f(..) -> T` | also `pub fn f(&self, ..) -> T` on the struct, passing `self.<prop>.get()` |
| action `fn reset() { … }` | `let reset = Rc::new({ let count = count.clone(); …; move || { count.set(0); … } });` — handlers capture a clone of the `Rc` |
| `pub fn reset()` | also `pub fn reset(&self)` on the struct; signals it touches that are not properties become private fields |

**Component handles.** A generated component struct holds only cheap shared handles (`Signal`s, `Callback`s and
the private `Rc` actions) plus its tree in a shared slot, and derives `Clone`. `IntoNode` takes the tree out of
the slot: a component's tree is placed once. Placing a second clone is a logic error, reported by a debug
assertion (an empty node in release builds). This is what a person writes by hand too: build, clone to keep a
handle, place the clone.

**Equivalence (rule R3).** The example below gets a hand-written Rust twin in `lipos-eject-tests`;
both must render the same frame, and after typing `lipos` and clicking *Go* both must show
`1 searches, last: found`.

Sketch of the lowered `Search` (illustrative; names and formatting may differ):

```rust
#[derive(Clone)]
pub struct Search {
    pub status: Signal<String>,
    submitted: Callback<(String,), bool>,
    __lps_root: TreeSlot,
}

impl Search {
    pub fn new() -> Self {
        let status = Signal::new(String::new());
        let submitted = Callback::<(String,), bool>::new();
        let input_text = Signal::new(String::new());
        fn can_submit(text: &str) -> bool { text != "" }
        let clear = Rc::new({
            let (input_text, status) = (input_text.clone(), status.clone());
            move || { input_text.set(String::new()); status.set(String::new()); }
        });
        let root = lipos::row![
            TextEdit::new(&input_text).placeholder("Search"),
            Button::new("Go").on_clicked({
                let (status, submitted, input_text) = (status.clone(), submitted.clone(), input_text.clone());
                move || {
                    let found = submitted.call((input_text.get().clone(),));
                    status.set(if found { "found" } else { "no match" }.into());
                }
            }),
            Button::new("Clear").on_clicked({ let clear = clear.clone(); move || clear() }),
            Text::new(input_text.zip(&status).map(|(t, s)| {
                if can_submit(t) { s.clone() } else { "type something".into() }
            })),
        ];
        Self { status, submitted, __lps_root: TreeSlot::new(root) }
    }

    pub fn on_submitted(&self, f: impl Fn(String) -> bool + 'static) { self.submitted.set(f) }
}
```

`TreeSlot` is a new public `lipos` type (one `Box<dyn Node>` behind a shared slot, taken once by `IntoNode`), so
hand-written components use the same helper.

## Example

```text
component Search {
    callback submitted(query: string) -> bool;
    pub property <string> status;

    fn can_submit(text: string) -> bool { text != "" }
    fn clear() { input.text = ""; status = ""; }

    Row {
        TextEdit as input { placeholder: "Search"; }
        Button {
            text: "Go";
            clicked => {
                status = submitted(input.text) ? "found" : "no match";
            }
        }
        Button { text: "Clear"; clicked => { clear(); } }
        Text { text: can_submit(input.text) ? status : "type something"; }
    }
}

component App {
    property <int> searches;

    Column {
        Search as search {
            submitted(q) => {
                searches += 1;
                return q == "lipos";
            }
        }
        Text { text: "\{searches} searches, last: \{search.status}"; }
    }
}
```

From Rust, `Search` used directly: `search.on_submitted(|q| q.len() > 3);`.

## Open points for the owner
1. `Element as name` vs `name: Element` (rejected: clashes with bindings) — proposed `as`.
2. Callbacks without `pub` (always public) — or require `pub callback` for symmetry with `pub property`.
3. `ListView.selected` as int with −1 for none (no `Option` type in `.lps` yet) — or wait for phase 02 enums.
4. Parent writing a child component's member (`child.count = 3`) is allowed; reading a child's private
   property is not.
