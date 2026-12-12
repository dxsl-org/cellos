# Cellos UI Toolkit: Lipos v2

**Version**: 2.0 (Reactive Signal Tree + dual-layer DSL)
**Status**: Definitive — library architecture shipped; product qualification remains evidence-gated
**Last Updated**: 2026-12-11 (`.lipos` rename; builder API names)
**Renumbered 2026-11-16**: was `14-viui.md`; number 14 was used twice (architecture remediation Phase 19).

---

## 1. Decision

Lipos is the Cellos-native `no_std + alloc` UI toolkit. Its normative model is a retained
tree of `Node` objects whose state is carried by fine-grained `Signal<T>` values. A
signal update invalidates the affected node/region; the app runner performs layout,
event dispatch, and painting into the app-owned surface before sending damage to the
compositor.

The shipped architecture does **not** promise egui or iced API compatibility. Earlier
immediate/Elm compatibility facades and their percentage claims are withdrawn.

## 2. Runtime architecture

```text
App state (`Signal<T>` / computed subscriptions)
        │
        ▼
Reactive node tree (`Node` + signal-driven widgets)
        │ layout / input / paint invalidation
        ▼
App runner + dirty-region renderer
        │
        ▼
App-owned `PixelTarget` (Cellos: `lipos_cellos::Surface` → DamageNotify → compositor)
```

Normative properties:

- State belongs to signals and application objects, not a global widget-state store.
- Nodes receive constraints, events, and paint contexts through the `Node` contract.
- Lipos renders inside the App Cell; the compositor is toolkit-agnostic.
- Updates are event-driven. Animation ticks are explicit and feed signal changes.
- Dirty-region behavior is an optimization contract, not permission to skip correctness
  when layout changes affect ancestors or siblings.

Source anchors: `gui/libs/lipos/src/signal.rs`, `node.rs`, `app_runner.rs`, and
`dirty.rs`.

### 2.1 Crate layout and platform adapters

`lipos` depends on no OS crate. A platform supplies the following:
- a `lipos::PixelTarget`, which is a CPU pixel buffer plus damage reporting;
- `lipos::event::Event`s;
- the session appearance (palette, accent, contrast, motion, text size), through `lipos::theme::set_system_appearance`.

| Crate | Role |
|---|---|
| `lipos` | Core: layout, widgets, signals, themes, `TargetRenderer` |
| `lipos-raster` | Pixel primitives (MPL-2.0) |
| `lipos-text` | Glyph atlas and typography (MPL-2.0) |
| `lipos-fonts` | Bundled fonts (OFL-1.1) |
| `lipos-macros`, `lipos-compiler`, `lipos-build` | `.lipos` authoring |
| `lipos-cellos` | Cellos adapter (see below) |
| `lipos-winit` | Desktop adapter: a winit window presented with softbuffer, std |

The Cellos adapter, `lipos-cellos`, provides:
- `Surface`, the compositor `ViSurface` as a `PixelTarget`;
- `window_lifecycle` and `managed_surface`;
- `input`, the input-service frames as `Event`s;
- `appearance::sync`, which moves the compositor palette into the theme after each receive path.

`scripts/check-lipos-standalone.sh` (CI job `lipos-standalone`) copies every crate in the table except `lipos-cellos`,
plus the unpublished `lipos-eject-tests`, into a fresh workspace. A path outside the copy fails the check. On stable it
runs rustfmt, clippy `-D warnings` (host and `riscv64gc-unknown-none-elf`), the tests and doctests, rustdoc
`-D warnings` and `cargo publish --dry-run --workspace`; on the MSRV (1.88) it runs the tests and the `no_std` build.

Source anchors: `gui/libs/lipos/src/target.rs`, `gui/libs/lipos-cellos/src/lib.rs`, `gui/libs/lipos-winit/src/lib.rs`.

## 3. Dual authoring layer

"Dual layer" means two ways to create the same reactive node graph:

1. **Rust builder** — widget types (`Text::new`, `Button::new(..).on_clicked(..)`, `column![..]`, …)
   taking constants or `Signal<T>` values. This is the escape hatch and the generated-code target.
2. **`.lipos` declarative language** — compile an inline document with `lipos!`, or compile
   standalone `.lipos` files at build time with `lipos-build`. A component becomes a struct with
   `new()`, `pub` signals for its public properties and `impl IntoNode`;
   `lipos-compiler --emit rust` ejects the generated builder code.

Both paths must produce ordinary Rust/node structures. The DSL does not introduce a
second runtime, hidden interpreter, or compositor protocol. The language, its widget table
and the generated-code ABI are specified in [Spec 29](29-lipos-language.md).

Source anchors: `gui/libs/lipos-macros/src/lib.rs`, `gui/tools/lipos-build/src/lib.rs`, and the
shared compiler/code generator used by them.

## 4. Shipped component surface

The source tree currently provides:

- flex layout, wrapping, gap, grow, and shrink behavior;
- labels, buttons, checkbox, slider, progress, text editing, dropdown, and image nodes;
- rich text (styled, wrapped spans with links) and Markdown documents;
- list and virtual-list nodes with signal-backed data;
- stack and tab navigation;
- overlay/menu support;
- line and bar charts;
- signal-driven animation and dirty-region repaint.
- unified Linear theme tokens, `Paper`/`Dark`/`Light` system palettes, and WCAG 2.1 contrast compliance;
- client-side window chrome with 20 DIP close button hit areas;

This list describes implemented library surface. Exact widget/test counts belong in
generated project status, not this normative specification.

## 5. Rendering and text

Lipos paints directly into the app-owned pixel surface. It does not require a triangle
tessellation pipeline or compositor-side widget knowledge. Application UI defaults to
bundled Inter at 16px; layout and paint share the same `FontContext` and exact advances
and line metrics. The cached scalable-font path uses on-demand outline rasterization,
NFC normalization and grayscale coverage. The small bitmap path is explicit diagnostics
or pixel-art only, not an implicit GUI fallback. The displayed console uses JetBrains Mono.
Applications must damage every pixel region affected by a visual or layout change.

## 6. Non-goals

- Drop-in egui, iced, Slint, DOM, or web-framework compatibility.
- A second application event loop hidden inside the toolkit.
- Compositor-owned application state or widget layout.
- Unmeasured latency, allocation, or comparative performance guarantees.

Slint remains rejected as the project standard because its licensing/deployment model
does not fit the intended ecosystem. Third-party toolkit comparisons are rationale, not
an API compatibility contract.

## 7. Verification gates

A capability is "shipped" only when its source and focused tests build in the supported
workspace lane. End-to-end qualification additionally requires a signed App Cell,
input-to-render integration coverage, compositor damage validation, and measured target
hardware results. Performance claims require a checked-in benchmark command, fixture,
target profile, and generated result.

---

## See also

- [06-graphics.md](06-graphics.md) — surfaces, compositor, and damage protocol
- [10-testing.md](10-testing.md) — verification layers
- [21-documentation-architecture.md](21-documentation-architecture.md) — normative versus generated status
