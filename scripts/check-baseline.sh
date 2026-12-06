#!/usr/bin/env bash
# Smoke-test baseline: format, type check, lint.
# Run from workspace root before every PR.
set -euo pipefail

# Crates whose build scripts compile vendored C needing toolchain pieces a
# CI-equivalent machine does not have. CI excludes exactly this set from both its
# check and clippy steps (.github/workflows/ci.yml); without the same exclusions
# here the script cannot pass on the environment scripts/dev-setup.sh produces,
# so keep the two lists identical.
#
#   lua / tetris-lua      need a full libc (signal.h, stdio.h) — the vendored
#                         freestanding headers supply only string.h
#   doom                  links C objects from the doomgeneric submodule of gui/,
#                         compiled with the local xpack toolchain
#   tetris-c              source is vendored in-tree, but riscv64 links
#                         picolibc from the local xpack toolchain (same as lua)
#   app-mlibc-smoke       links a pre-built mlibc libc.a
#
# doom, tetris-c and tetris-lua belong to the graphical stack's own workspace
# (gui/Cargo.toml), checked second into the same target dir.
EXCLUDES=(
  --exclude app-mlibc-smoke
  --exclude lua
)
GUI_EXCLUDES=(
  --exclude doom
  --exclude tetris-c
  --exclude tetris-lua
)
GUI=(--manifest-path gui/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-target}")
# gui/ is the dxsl-org/cellos-gui submodule; a CLI-only clone checks the core only.
HAVE_GUI=false
if [[ -f gui/Cargo.toml ]]; then
  HAVE_GUI=true
else
  echo "check-baseline: gui/ not checked out (git submodule update --init --recursive); core only"
fi

TARGET_ARGS=(--target riscv64gc-unknown-none-elf -Z build-std=core,alloc)

cargo fmt --all --check
if $HAVE_GUI; then cargo fmt --all --check --manifest-path gui/Cargo.toml; fi
python3 scripts/check-gui-boundary.py
cargo check --workspace "${EXCLUDES[@]}" "${TARGET_ARGS[@]}"
if $HAVE_GUI; then cargo check "${GUI[@]}" --workspace "${GUI_EXCLUDES[@]}" "${TARGET_ARGS[@]}"; fi
cargo clippy --workspace "${EXCLUDES[@]}" "${TARGET_ARGS[@]}" -- -D warnings
if $HAVE_GUI; then
  cargo clippy "${GUI[@]}" --workspace "${GUI_EXCLUDES[@]}" "${TARGET_ARGS[@]}" -- -D warnings
fi
