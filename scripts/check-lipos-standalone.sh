#!/usr/bin/env bash
# Lipos standalone gate: copy the Lipos crates out of the Cellos tree into a
# fresh workspace, then build and test them there. Anything that still needs
# Cellos (a path outside the copy, a core crate, the repo's cargo config)
# fails this script.
#
# Copied: lipos, lipos-raster, lipos-text, lipos-fonts, lipos-macros, lipos-winit,
# lipos-compiler, lipos-build. Not lipos-cellos: it is the Cellos adapter.
#
# Usage: scripts/check-lipos-standalone.sh [work-dir]   (default: a mktemp dir)
# work-dir must be outside the repository and empty or an earlier copy.
# Needs network for crates.io; the copy reuses lipos-winit's Cargo.lock as a seed.
# The copy keeps Cellos' pinned nightly (rust-toolchain.toml); stable is not
# checked.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GUI="$ROOT/gui"
LIBS=(lipos lipos-raster lipos-text lipos-fonts lipos-macros lipos-winit)
TOOLS=(lipos-compiler lipos-build)
MARK=.lipos-standalone-work

[ -f "$GUI/libs/lipos/Cargo.toml" ] || { echo "gui/ submodule not checked out" >&2; exit 1; }
WORK="${1:-$(mktemp -d /tmp/lipos-standalone-XXXXXX)}"
mkdir -p "$WORK"
WORK="$(cd "$WORK" && pwd -P)"
# The copy is wiped and rebuilt: only an empty directory or an earlier copy
# (marked) qualifies, and never one inside the repository (its cargo config
# would also leak in).
case "$WORK/" in
  "$(cd "$ROOT" && pwd -P)/"*) echo "work dir must be outside the repository: $WORK" >&2; exit 1 ;;
esac
if [ -n "$(ls -A "$WORK")" ] && [ ! -f "$WORK/$MARK" ]; then
  echo "work dir is not empty and not an earlier Lipos standalone copy: $WORK" >&2
  exit 1
fi
rm -rf "$WORK/libs" "$WORK/tools" "$WORK/Cargo.toml" "$WORK/Cargo.lock"
touch "$WORK/$MARK"
mkdir -p "$WORK/libs" "$WORK/tools"
for c in "${LIBS[@]}"; do
  rsync -a --exclude target --exclude Cargo.lock "$GUI/libs/$c" "$WORK/libs/"
done
for c in "${TOOLS[@]}"; do
  rsync -a --exclude target --exclude Cargo.lock "$GUI/tools/$c" "$WORK/tools/"
done
# Crates that are their own workspace in the gui tree become members here.
for m in "$WORK"/libs/*/Cargo.toml "$WORK"/tools/*/Cargo.toml; do
  sed -i '/^\[workspace\]$/d' "$m"
done
members=""
for c in "${LIBS[@]}"; do members+="    \"libs/$c\",\n"; done
for c in "${TOOLS[@]}"; do members+="    \"tools/$c\",\n"; done
printf '[workspace]\nresolver = "2"\nmembers = [\n%b]\n' "$members" > "$WORK/Cargo.toml"
cp "$ROOT/rust-toolchain.toml" "$WORK/"
cp "$GUI/libs/lipos-winit/Cargo.lock" "$WORK/Cargo.lock"

cd "$WORK"
# Every local package must live inside the copy.
cargo metadata --format-version 1 | python3 -c '
import json, os, sys
work = os.path.realpath(sys.argv[1])
bad = [p["manifest_path"] for p in json.load(sys.stdin)["packages"]
       if p["source"] is None and not os.path.realpath(p["manifest_path"]).startswith(work + os.sep)]
if bad:
    sys.exit("Lipos standalone: local packages outside the copy:\n  " + "\n  ".join(bad))
' "$WORK"

# No flags from the surrounding environment (CI sets Cellos' rv64 RUSTFLAGS).
unset RUSTFLAGS CARGO_BUILD_TARGET CARGO_TARGET_RISCV64GC_UNKNOWN_NONE_ELF_RUSTFLAGS \
  CARGO_TARGET_RISCV64GC_UNKNOWN_NONE_ELF_LINKER
HOST="$(rustc -vV | sed -n 's/^host: //p')"
cargo test --workspace --target "$HOST"
# The no_std core as a library for a bare-metal target (no linking, no Cellos config).
cargo build -p lipos -p lipos-raster -p lipos-text -p lipos-fonts --target riscv64gc-unknown-none-elf
echo "Lipos standalone: OK ($WORK)"
