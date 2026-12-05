#!/usr/bin/env bash
# Host tests of the core kernel: every default feature except `gui-apps`.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo test -p cellos-kernel --no-default-features \
    --features compile-only,dev-policy-key,dev-signing-key,dev-weak-rng,signing-required,native-domains \
    --target x86_64-unknown-linux-gnu "$@"
