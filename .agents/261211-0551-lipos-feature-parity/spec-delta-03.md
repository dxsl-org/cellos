# Spec delta 03: dynamic models, `for` over models, `ListView` rows from components

Status: **approved 2026-12-11** (all six open points as proposed; plan D4). Merged into
`docs/lps-language.md` (§2 grammar, §3.8, §4.1, §5, §7) of dxsl-org/lipos in phase 03.

## Design rules
- One spelling per construct (plan D1); Rust first (phase 00 R2): every construct lowers to public `lipos` API.
- Partial repaint survives: changing one row repaints that row; adding a row lays out the container once.
- A list that never changes stays as cheap as today: list literals keep building once.

## Changes in short

| Construct | Syntax | Rust |
|---|---|---|
| List type | `property <[Contact]> contacts;` | `pub contacts: Signal<ModelRc<Contact>>` |
| Loop over a model | `for c in contacts { … }`, with index `for c[i] in contacts { … }` | `FlexBox::…().repeat(&contacts, \|c, i\| …)` |
| Row value in the body | `c` (the row, follows its changes), `i` (its position, follows inserts/removes) | `Signal<Contact>`, `Signal<i32>` |
| Row count | `contacts.length` | `ModelRc::count()` (a `Signal<usize>`) |
| Change a row | `c.done = true;` in a handler inside the loop; `contacts[i] = e;` | `ModelRc::set(i, row)` |
| Add, remove | `contacts.push(e);`, `contacts.insert(i, e);`, `contacts.remove(i);`, `contacts.clear();` | `ModelRc::{push, insert, remove, clear}` |
| Read one row | `contacts[i]` (in handlers) | `ModelRc::get(i)` |
| Virtualised rows | `ListView { for c in contacts { ContactRow { contact: c; } } }` | `ListView::rows(&contacts, \|c, i\| …)` |

## 1. Rust API (new in `lipos`)

```rust
/// A list of rows a UI shows; it tells its views what changed.
pub trait Model: 'static {
    type Data: Clone + 'static;
    fn row_count(&self) -> usize;
    fn row_data(&self, row: usize) -> Option<Self::Data>;
    /// Change notifications and the row-count signal.
    fn notify(&self) -> &ModelNotify;
    /// Editing; a read-only model keeps the defaults (`false`: nothing changed).
    fn set_row_data(&self, row: usize, data: Self::Data) -> bool { false }
    fn insert_row(&self, row: usize, data: Self::Data) -> bool { false }
    fn remove_row(&self, row: usize) -> bool { false }
    fn clear(&self) -> bool { false }
}

/// What a model implementation calls after it changed.
pub struct ModelNotify { /* row-count signal + subscribers */ }
impl ModelNotify {
    pub fn row_changed(&self, row: usize);
    pub fn rows_inserted(&self, row: usize, count: usize);
    pub fn rows_removed(&self, row: usize, count: usize);
    pub fn reset(&self);                 // everything may have changed
    pub fn count(&self) -> Signal<usize>;
    pub fn subscribe(&self, f: impl Fn(&ModelEvent) + 'static) -> SubscriptionHandle;
}
pub enum ModelEvent { Changed(usize), Inserted(usize, usize), Removed(usize, usize), Reset }

/// The editable model: a `Vec` that notifies.
pub struct VecModel<T> { … }   // new(), from(Vec<T>), push, insert, remove, set, clear, set_vec, len, get

/// A shared handle to any model (`Rc<dyn Model<Data = T>>`); what properties hold.
#[derive(Clone)] pub struct ModelRc<T> { … }
// From<VecModel<T>>, From<Vec<T>>, ModelRc::new(impl Model<Data = T>), Default (empty VecModel);
// count(), get(i), set(i, v), push(v), insert(i, v), remove(i), clear() — forwarding to the model.
```

- Indices are checked: `row_data` out of range is `None`; editing out of range does nothing and returns `false`.
- Editing a read-only model does nothing (debug builds panic: an edit that cannot happen is a bug).
- Views use the events: `Changed(i)` updates row `i` in place; `Inserted`/`Removed` add or drop rows without
  rebuilding the others; `Reset` rebuilds.

Containers and `ListView` take models:

```rust
FlexBox::column().hug()
    .child(Text::new("Contacts"))
    .repeat(&contacts, |c: Signal<Contact>, i: Signal<i32>| ContactRow::bound(c))   // rows in place
ListView::rows(&contacts, |c, i| ContactRow::bound(c)).height(300.0)                // virtualised
```

`repeat` keeps one child per row, in place among the container's other children (gap, alignment and flex as
if written there). `ListView::rows` builds only the rows in view plus a margin and reuses them while
scrolling (the builder runs again only for rows that come into view).

## 2. Language

### 2.1 List types and values
- `[T]` is a list type for any `.lps` type `T` (scalars, structs, enums, extern types; not lists of lists in
  this phase). A list property starts empty; a default may be a list literal (`: [Contact { … }, …]`).
- In Rust a list property is `Signal<ModelRc<T>>`: the app may set its rows (`app.contacts.value().push(…)`) or
  replace the whole model with its own `ModelRc::new(MyModel)`.
- `xs.length` is the row count; in values it follows inserts and removes.
- `xs[i]` reads one row, in handlers and action functions (it is a copy; `None` rows are an error at runtime
  only in debug builds and give the type's default otherwise).

### 2.2 `for` over a model
- `for x in xs { … }` where `xs` is a list property (or a member/field of list type) builds the body once per
  row and keeps it in step with the model: rows added, removed, changed. Over a list literal, `for` keeps
  building once (no change).
- `for x[i] in xs { … }` also names the row's position `i` (int). It follows inserts and removes above the row.
- In the body, `x` is the row: reads follow that row's changes (`x.name` updates when that row is set).
  `x.field = e;` and `x = e;` in a handler write the row back to the model (`xs[i] = …`).
- Names declared in the body (`Element as n`) belong to one row, as today.

### 2.3 Editing lists
Statements in handlers and action functions: `xs.push(e);`, `xs.insert(i, e);`, `xs.remove(i);`,
`xs.clear();`, `xs[i] = e;`, `xs[i].field = e;`. Each is one model edit and one notification.

### 2.4 `ListView` rows from components
- `ListView { for x[i] in xs { <one element> } }` builds each row from the body, virtualised.
- The body is one element (a component or widget); several are stacked in a column.
- Row height: `item_height` if given, else the height the first built row asks for. Rows of different heights
  are a later phase (the current `item_heights` stays for string lists).
- `selected` / `rows.selected` / `selected(index)` work as for string lists; the index is the model row.
- `items:` (strings) and a `for` body are exclusive.

## 3. Lowering (rule R2)

| `.lps` | Rust |
|---|---|
| `property <[Contact]> xs;` | `let xs: Signal<ModelRc<Contact>> = Signal::new(ModelRc::default());` |
| `: [a, b]` default | `Signal::new(ModelRc::from(vec![a, b]))` |
| `Column { Text { } for c[i] in xs { Row { … } } }` | `FlexBox::column().hug().child(Text::new(..)).repeat(&xs, move \|c, i\| { … })` |
| `c.name` in the body (value) | `c.map(\|c\| c.name.clone())` — `c` is the row's `Signal<Contact>` |
| `c.done = true;` | `{ let mut v = c.value(); v.done = true; xs.value().set(i.value() as usize, v); }` |
| `xs.push(e);` | `xs.value().push(e);` |
| `xs.length` | `xs.value().count()` read like a signal (re-subscribed when `xs` is replaced) |
| `ListView { for c in xs { R { … } } }` | `ListView::rows(&xs, move \|c, i\| R::…)` |

`repeat` and `rows` take `&Signal<ModelRc<T>>`, so replacing the model rebuilds the rows once.

## 4. Equivalence and tests (rule R3, phase success criteria)
- Fixture `todo.lps`: a `[Task]` property, a `Column` with `for t[i] in tasks` rows (checkbox bound to
  `t.done`, a remove button), an add form, a `ListView` over the same model, `tasks.length` in a footer.
  Hand-written Rust twin; both driven through add, toggle, remove; frames and the model's rows compared.
- Unit tests: `VecModel` events; `repeat` updates only the touched child (others keep their identity);
  a changed row repaints only its damage rect; a 10 000-row `ListView` builds only visible rows (counted).
- Focus: removing the focused row drops focus (no dangling focus); test.
- Diagnostics (compile-fail): `for` over a non-list; `xs.push` with a wrong type; editing a list in a value;
  `x.field = e` outside a handler; `items:` together with a `for` body; list of lists.

## 5. Diagnostics and other spellings
- `for x[i] in [1, 2]` over a literal: allowed, `i` is fixed.
- Slint spellings (phase 08 list): `model: xs` on `ListView` / `for x in xs : Row` — the Lipos form is the `for`
  body; `xs.length` is the same spelling.

## Open points for the owner
1. **Rust type of a list property:** `Signal<ModelRc<T>>` (proposed: the app can replace the whole model) —
   or `ModelRc<T>` (simpler, the model is fixed once built; replacing means clearing and refilling).
2. **Editing lists in `.lps`** (`push`, `insert`, `remove`, `clear`, `xs[i] = e`, row field writes) —
   proposed yes, on editable models (read-only models ignore them; debug builds panic). Alternative: models
   are edited from Rust only (as in Slint); `.lps` only reads.
3. **`ListView` rows:** a `for` body inside `ListView` (proposed: same syntax as everywhere) — or a dedicated
   property (`row: c => ContactRow { … }`).
4. **Index syntax:** `for c[i] in xs` (proposed) — or `for c, i in xs`.
5. **Row heights in virtualised lists:** one height for all rows in this phase (proposed) — variable heights
   from delegates need measuring rows out of view; later.
6. **List literals:** stay fixed, built once (proposed) — or become models too (uniform, but every literal
   list pays for model bookkeeping).
