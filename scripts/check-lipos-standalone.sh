#!/usr/bin/env bash
# Lipos standalone and release gate: copy the Lipos crates out of the Cellos
# tree into a fresh workspace (the layout the split repository will have), then
# check them there the way the published crates are checked. Anything that
# still needs Cellos (a path outside the copy, a core crate, the repo's cargo
# config or toolchain) fails this script.
#
# Copied: lipos, lipos-raster, lipos-text, lipos-fonts, lipos-macros, lipos-designs,
# lipos-wgpu, lipos-winit,
# lipos-compiler, lipos-build and the unpublished lipos-eject-tests. Not
# lipos-cellos: it is the Cellos adapter.
#
# Checks, on the stable toolchain: rustfmt; clippy -D warnings on the host
# (all targets) and on a bare-metal target (the no_std core); tests and
# doctests; rustdoc -D warnings; `cargo publish --dry-run --workspace`. On the
# MSRV (the `rust-version` of lipos): tests and the bare-metal build.
#
# Usage: scripts/check-lipos-standalone.sh [work-dir]   (default: a mktemp dir)
# work-dir must be outside the repository and empty or an earlier copy.
# Needs rustup with both toolchains and the riscv64gc-unknown-none-elf target,
# and network for crates.io; the copy seeds its lockfile from lipos-winit's.
# LIPOS_STABLE / LIPOS_MSRV override the toolchain names (default: stable and
# the declared rust-version).
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
GUI="$ROOT/gui"
LIBS=(lipos lipos-raster lipos-text lipos-fonts lipos-macros lipos-designs lipos-wgpu lipos-winit)
TOOLS=(lipos-compiler lipos-build lipos-eject-tests)
CORE=(-p lipos -p lipos-raster -p lipos-text -p lipos-fonts -p lipos-designs)
BARE=riscv64gc-unknown-none-elf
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
printf '[workspace]\nresolver = "3"\nmembers = [\n%b]\n' "$members" > "$WORK/Cargo.toml"
cp "$GUI/libs/lipos-winit/Cargo.lock" "$WORK/Cargo.lock"
STABLE="${LIPOS_STABLE:-stable}"
MSRV="${LIPOS_MSRV:-$(sed -n 's/^rust-version = "\(.*\)"/\1/p' "$WORK/libs/lipos/Cargo.toml")}"

cd "$WORK"
# No flags from the surrounding environment (CI sets Cellos' rv64 RUSTFLAGS).
unset RUSTFLAGS RUSTDOCFLAGS CARGO_BUILD_TARGET CARGO_TARGET_RISCV64GC_UNKNOWN_NONE_ELF_RUSTFLAGS \
  CARGO_TARGET_RISCV64GC_UNKNOWN_NONE_ELF_LINKER
# Every local package must live inside the copy.
cargo "+$STABLE" metadata --format-version 1 | python3 -c '
import json, os, sys
work = os.path.realpath(sys.argv[1])
bad = [p["manifest_path"] for p in json.load(sys.stdin)["packages"]
       if p["source"] is None and not os.path.realpath(p["manifest_path"]).startswith(work + os.sep)]
if bad:
    sys.exit("Lipos standalone: local packages outside the copy:\n  " + "\n  ".join(bad))
' "$WORK"

HOST="$(rustc "+$STABLE" -vV | sed -n 's/^host: //p')"
step() { echo "==> $*"; "$@"; }
step cargo "+$STABLE" fmt --all --check
step cargo "+$STABLE" clippy --workspace --all-targets --all-features --target "$HOST" -- -D warnings
step cargo "+$STABLE" clippy "${CORE[@]}" --target "$BARE" -- -D warnings
step cargo "+$STABLE" test --workspace --all-features --target "$HOST"
# All features, as docs.rs builds them (`[package.metadata.docs.rs]`): the
# docs link feature-gated items such as `testing::png`.
RUSTDOCFLAGS="-D warnings" step cargo "+$STABLE" doc --workspace --no-deps --all-features --target "$HOST"
# Packages every publishable crate and builds each from the tarballs alone, as
# crates.io would (lipos-eject-tests is publish = false and skipped).
# Cargo unpacks those tarballs under $CARGO_HOME/registry/src/-<hash of the
# work dir>/ and reuses an unpacked crate of the same name and version, so with
# a fixed work dir (CI) a later run would build against an earlier run's
# sources: drop the earlier unpacked copies of these crates first.
for c in "${LIBS[@]}" "${TOOLS[@]}"; do
  rm -rf "${CARGO_HOME:-$HOME/.cargo}"/registry/src/-*/"$c"-[0-9]*
done
step cargo "+$STABLE" publish --dry-run --workspace --allow-dirty
# The declared MSRV: tests (host) and the no_std core for a bare-metal target.
step cargo "+$MSRV" test --workspace --all-features --target "$HOST"
step cargo "+$MSRV" build "${CORE[@]}" --target "$BARE"
echo "Lipos standalone: OK ($WORK; $STABLE and $MSRV)"
