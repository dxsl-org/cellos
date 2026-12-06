# Cellos GUI

The graphical stack of Cellos: the compositor, the ViUI toolkit, and every
graphical app and demo. It is its own Cargo workspace (`gui/Cargo.toml`), kept
apart from the Cellos core (kernel, HAL, terminal SDK and CLI cells in the root
workspace) so that it can move to a repository of its own.

## Layout

```text
gui/
  libs/            viui, viui-macros, dom-arena, ocel-pdf-proto, ocel-service-proto
  cells/services/  compositor, activator, ocel-js, ocel-quickjs, ocel-pdf
  cells/apps/      desktop, terminal, files, ocel, chrome, fb-console, robot-dashboard
  cells/demos/     doom, tetris, tetris-c, tetris-lua, viui-demo
  cells/tests/     window-policy-probe
  tools/           vi-compiler, viui-build, vi-build, vi-build-test (standalone host
                   workspaces, excluded from gui/Cargo.toml)
```

## Dependency rule

Edges point one way only: GUI → core.

- GUI crates use core crates through path dependencies on `../libs/*`: `ostd`
  with its `display`/`fonts` features, `abi`, `wire`, `display-proto`,
  `text-engine`, `terminal` (the terminal SDK), `vitui` and the others.
- No core package may depend on anything under `gui/`, and the root workspace
  excludes `gui`. `scripts/check-gui-boundary.py` enforces both rules in CI.
- The kernel learns GUI cell names only through the `gui-apps` feature
  (ADR-0038). `--no-default-features` builds a CLI-only kernel.

## Building

Run cargo from the repository root and pass the shared target directory, so
artifacts land where the image scripts expect them
(`target/<triple>/release/<bin>`):

```sh
cargo build --release --manifest-path gui/Cargo.toml --target-dir target \
    -p desktop --target riscv64gc-unknown-none-elf -Z build-std=core,alloc
```

The image builders (`scripts/gen-disk-ci.sh`, `gen_disk.ps1`,
`scripts/assemble-x86-image.py`, `scripts/build-aarch64-cells.ps1`) already
build the GUI cells this way, as a second cargo run after the core cells.

Lint and test the workspace as CI does:

```sh
cargo clippy --manifest-path gui/Cargo.toml --target-dir target --workspace \
    --exclude doom --exclude tetris-c --exclude tetris-lua \
    --target riscv64gc-unknown-none-elf -Z build-std=core,alloc -- -D warnings
cargo test --manifest-path gui/Cargo.toml --target-dir target \
    -p viui -p service-compositor -p service-activator --target x86_64-unknown-linux-gnu
```

`gui/Cargo.lock` is tracked. Cells under `gui/cells/` are still subject to the
F1 admission gate (`scripts/cellos-sign --check`) and the Tier-1 closure
(`scripts/gen-tier1-closure.py` reads both workspaces).

## Licences

The default licence is `Apache-2.0 OR MIT`. ViUI is MIT. Two copyleft leaves
live here: `cells/demos/doom` (GPL-2.0) and `cells/services/ocel-pdf` (AGPL,
vendored MuPDF). Under ADR-0030 nothing may depend on them, and
`scripts/check-copyleft-leaves.sh` checks this. See the repository `LICENSE`
and `NOTICE`.
