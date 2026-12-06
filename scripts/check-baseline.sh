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
#   doom                  links C objects from the doomgeneric clone a checkout
#                         cannot fetch (bare gitlink, no .gitmodules)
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

TARGET_ARGS=(--target riscv64gc-unknown-none-elf -Z build-std=core,alloc)

cargo fmt --all --check
cargo fmt --all --check --manifest-path gui/Cargo.toml
python3 scripts/check-gui-boundary.py
cargo check --workspace "${EXCLUDES[@]}" "${TARGET_ARGS[@]}"
cargo check "${GUI[@]}" --workspace "${GUI_EXCLUDES[@]}" "${TARGET_ARGS[@]}"
cargo clippy --workspace "${EXCLUDES[@]}" "${TARGET_ARGS[@]}" -- -D warnings
cargo clippy "${GUI[@]}" --workspace "${GUI_EXCLUDES[@]}" "${TARGET_ARGS[@]}" -- -D warnings
