#!/usr/bin/env bash
# CellProof standalone and release gate: copy the `cellproof/` workspace out of
# the Cellos tree into a fresh directory (the exact layout of the split repo),
# then verify it there with Cellos's cargo config and bare-metal env flags
# stripped. Anything that reaches back into Cellos fails this script.
#
# Usage: scripts/check-cellproof-standalone.sh [work-dir]   (default: mktemp)
# Set CELLPROOF_OFFLINE=1 to pass --offline to cargo / cargo-deny.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$ROOT/cellproof"
MARK=.cellproof-standalone-work

[ -f "$SRC/Cargo.toml" ] || { echo "cellproof/ workspace not found at $SRC" >&2; exit 1; }

if [ "${1:-}" = "." ]; then
  echo "work dir must not be '.': specify a directory outside the repository" >&2
  exit 1
fi

WORK="${1:-$(mktemp -d /tmp/cellproof-standalone-XXXXXX)}"
mkdir -p "$WORK"
WORK="$(cd "$WORK" && pwd -P)"
ROOT_REAL="$(cd "$ROOT" && pwd -P)"

case "$WORK/" in
  "$ROOT_REAL/"*)
    echo "work dir must be outside the repository: $WORK" >&2
    exit 1
    ;;
esac

if [ -n "$(ls -A "$WORK")" ] && [ ! -f "$WORK/$MARK" ]; then
  echo "work dir is not empty and not an earlier CellProof standalone copy: $WORK" >&2
  exit 1
fi

rm -rf "$WORK/crates" "$WORK/lean" "$WORK/skills" \
  "$WORK/Cargo.toml" "$WORK/Cargo.lock" "$WORK/deny.toml" \
  "$WORK/README.md" "$WORK/LICENSE-APACHE" "$WORK/LICENSE-MIT"
touch "$WORK/$MARK"

cp "$SRC/Cargo.toml" "$SRC/Cargo.lock" "$SRC/deny.toml" \
   "$SRC/README.md" "$SRC/LICENSE-APACHE" "$SRC/LICENSE-MIT" "$WORK/"

for d in crates lean skills; do
  if command -v rsync >/dev/null 2>&1; then
    rsync -a --exclude target --exclude .lake "$SRC/$d" "$WORK/"
  else
    cp -a "$SRC/$d" "$WORK/"
    find "$WORK/$d" \( -name target -o -name .lake \) -prune -exec rm -rf {} +
  fi
done

HOST_TOOLCHAIN="${CELLPROOF_TOOLCHAIN:-}"
if [ -z "$HOST_TOOLCHAIN" ] && command -v rustup >/dev/null 2>&1; then
  # If the ambient default toolchain lacks x86_64-unknown-none (e.g. local host
  # whose default is stable while Cellos installs targets on rust-toolchain.toml),
  # inherit the repo's toolchain channel so the bare-metal check still runs.
  if ! (cd "$WORK" && rustup target list --installed 2>/dev/null | grep -qx 'x86_64-unknown-none'); then
    repo_tc="$(cd "$ROOT" && rustup show active-toolchain 2>/dev/null | awk '{print $1}' || true)"
    if [ -n "$repo_tc" ] && rustup target list --installed --toolchain "$repo_tc" 2>/dev/null | grep -qx 'x86_64-unknown-none'; then
      HOST_TOOLCHAIN="$repo_tc"
    fi
  fi
fi

TC_FLAG=()
if [ -n "$HOST_TOOLCHAIN" ]; then
  TC_FLAG=("+$HOST_TOOLCHAIN")
fi

cd "$WORK"

# Strip Cellos's bare-metal flags from the environment.
unset RUSTFLAGS RUSTDOCFLAGS CARGO_BUILD_TARGET || true
while IFS= read -r var; do
  unset "$var" || true
done < <(env | awk -F= '/^CARGO_TARGET_/ {print $1}')

OFFLINE_FLAG=()
if [ "${CELLPROOF_OFFLINE:-0}" = "1" ]; then
  OFFLINE_FLAG=(--offline)
fi

step() { echo "==> $*"; "$@"; }

# Every local package (including transitive path dependencies) must live inside the standalone copy.
cargo "${TC_FLAG[@]}" metadata "${OFFLINE_FLAG[@]}" --format-version 1 | python3 -c '
import json, os, sys
work = os.path.realpath(sys.argv[1])
meta = json.load(sys.stdin)
bad = [
    p["manifest_path"]
    for p in meta["packages"]
    if p.get("source") is None
    and not os.path.realpath(p["manifest_path"]).startswith(work + os.sep)
]
if bad:
    sys.exit("CellProof standalone: local packages outside the copy:\n  " + "\n  ".join(bad))
' "$WORK"

HOST="$(rustc "${TC_FLAG[@]}" -vV | sed -n 's/^host: //p')"
INSTALLED_TARGETS="$(rustup target list --installed ${HOST_TOOLCHAIN:+--toolchain "$HOST_TOOLCHAIN"} 2>/dev/null || true)"

step cargo "${TC_FLAG[@]}" fmt --all --check
step cargo "${TC_FLAG[@]}" test "${OFFLINE_FLAG[@]}" --workspace --locked --target "$HOST"
step cargo "${TC_FLAG[@]}" test "${OFFLINE_FLAG[@]}" --workspace --all-features --locked --target "$HOST"
step cargo "${TC_FLAG[@]}" clippy "${OFFLINE_FLAG[@]}" --workspace --all-targets --all-features --target "$HOST" -- -D warnings

if printf '%s\n' "$INSTALLED_TARGETS" | grep -qx 'x86_64-unknown-none'; then
  step cargo "${TC_FLAG[@]}" check "${OFFLINE_FLAG[@]}" -p cellproof-core --no-default-features --target x86_64-unknown-none
  step cargo "${TC_FLAG[@]}" check "${OFFLINE_FLAG[@]}" -p cellproof-core --all-features --target x86_64-unknown-none
else
  echo "FAIL: x86_64-unknown-none target is required for cellproof-core no_std verification" >&2
  exit 1
fi

if printf '%s\n' "$INSTALLED_TARGETS" | grep -qx 'x86_64-pc-windows-gnu'; then
  step cargo "${TC_FLAG[@]}" check "${OFFLINE_FLAG[@]}" --workspace --all-features --target x86_64-pc-windows-gnu
else
  echo "FAIL: x86_64-pc-windows-gnu target is required for Windows cross-check" >&2
  exit 1
fi

if printf '%s\n' "$INSTALLED_TARGETS" | grep -qx 'aarch64-apple-darwin'; then
  step cargo "${TC_FLAG[@]}" check "${OFFLINE_FLAG[@]}" --workspace --all-features --target aarch64-apple-darwin
else
  echo "FAIL: aarch64-apple-darwin target is required for macOS cross-check" >&2
  exit 1
fi

if command -v cargo-deny >/dev/null 2>&1; then
  step cargo "${TC_FLAG[@]}" deny "${OFFLINE_FLAG[@]}" --all-features check licenses
elif [ "${CELLPROOF_SKIP_DENY:-0}" != "1" ]; then
  echo "FAIL: cargo-deny is not installed (run scripts/ensure-cargo-deny.sh or set CELLPROOF_SKIP_DENY=1)" >&2
  exit 1
fi

echo "CellProof standalone: OK ($WORK; host=$HOST; toolchain=${HOST_TOOLCHAIN:-default})"
