#!/usr/bin/env bash
# Install and pin host formal verification toolchains for CellProof (user-space, zero sudo).
#
# Installed tools (placed/symlinked into ~/.local/bin and ~/.elan/bin):
#   1. Lean 4 (leanprover/lean4:v4.37.1 via elan) — foundational kernel + Std.Tactic.BVDecide
#   2. Verus  (release/0.2026.12.13.c2ee748)      — auto-active SMT Rust verifier + bundled Z3
#   3. ESBMC  (v8.9 Linux x86-64)                 — bit-precise BMC for C, C++, LLVM .bc (Zig), Rust
#   4. Python venv (~/.local/cellproof-venv)      — z3-solver, crosshair-tool, icontract
set -euo pipefail

LEAN_TOOLCHAIN="${CELLPROOF_LEAN_TOOLCHAIN:-leanprover/lean4:v4.37.1}"
VERUS_TAG="release/0.2026.12.13.c2ee748"
VERUS_ASSET="verus-0.2026.12.13.c2ee748-x86-linux.zip"
VERUS_URL="https://github.com/verus-lang/verus/releases/download/${VERUS_TAG}/${VERUS_ASSET}"
ESBMC_TAG="v8.9"
ESBMC_URL="https://github.com/esbmc/esbmc/releases/download/${ESBMC_TAG}/esbmc-linux.zip"

TOOLS_ROOT="${HOME}/.local/cellproof-tools"
LOCAL_BIN="${HOME}/.local/bin"
VENV_DIR="${HOME}/.local/cellproof-venv"
mkdir -p "${TOOLS_ROOT}" "${LOCAL_BIN}"

export PATH="${HOME}/.elan/bin:${HOME}/.cargo/bin:${LOCAL_BIN}:${PATH}"

echo "[cellproof] 1/4 Checking Lean 4 (${LEAN_TOOLCHAIN})..."
if ! command -v elan >/dev/null 2>&1; then
    curl -sSf https://raw.githubusercontent.com/leanprover/elan/master/elan-init.sh \
        | sh -s -- -y --no-modify-path --default-toolchain "${LEAN_TOOLCHAIN}"
else
    elan toolchain install "${LEAN_TOOLCHAIN}"
    elan default "${LEAN_TOOLCHAIN}"
fi
lean --version

echo "[cellproof] 2/4 Checking Python Z3 + CrossHair venv (${VENV_DIR})..."
if [ ! -x "${VENV_DIR}/bin/python" ]; then
    python3 -m venv "${VENV_DIR}"
fi
"${VENV_DIR}/bin/pip" install --quiet --upgrade pip
"${VENV_DIR}/bin/pip" install --quiet "z3-solver>=4.13.0" "crosshair-tool>=0.0.75" "icontract>=2.7.0" "cryptography>=41.0.0"
ln -sf "${VENV_DIR}/bin/crosshair" "${LOCAL_BIN}/crosshair"

echo "[cellproof] 3/4 Checking Verus (${VERUS_TAG})..."
VERUS_DIR="${TOOLS_ROOT}/verus-0.2026.12.13"
if [ ! -x "${VERUS_DIR}/verus-x86-linux/verus" ]; then
    TMP_ZIP="$(mktemp --suffix=.zip)"
    curl -fL --retry 3 -o "${TMP_ZIP}" "${VERUS_URL}"
    rm -rf "${VERUS_DIR}"
    mkdir -p "${VERUS_DIR}"
    unzip -q "${TMP_ZIP}" -d "${VERUS_DIR}"
    rm -f "${TMP_ZIP}"
    chmod +x "${VERUS_DIR}/verus-x86-linux/verus" "${VERUS_DIR}/verus-x86-linux/z3" || true
fi
ln -sf "${VERUS_DIR}/verus-x86-linux/verus" "${LOCAL_BIN}/verus"
if [ -x "${VERUS_DIR}/verus-x86-linux/z3" ] && ! command -v z3 >/dev/null 2>&1; then
    ln -sf "${VERUS_DIR}/verus-x86-linux/z3" "${LOCAL_BIN}/z3"
fi
# Ensure the exact Rust toolchain Verus expects is installed via rustup if requested
VERUS_RUST_TC="$("${LOCAL_BIN}/verus" --version 2>&1 | sed -n 's/.*toolchain \([0-9a-zA-Z._-]*\).*/\1/p' | head -n 1 || true)"
if [ -z "${VERUS_RUST_TC}" ] && [ -f "${VERUS_DIR}/verus-x86-linux/rust-toolchain_version" ]; then
    VERUS_RUST_TC="$(cat "${VERUS_DIR}/verus-x86-linux/rust-toolchain_version" | tr -d '[:space:]')"
fi
if [ -n "${VERUS_RUST_TC}" ] && command -v rustup >/dev/null 2>&1; then
    rustup toolchain install "${VERUS_RUST_TC}" --profile minimal || true
fi
"${LOCAL_BIN}/verus" --version || true

echo "[cellproof] 4/4 Checking ESBMC (${ESBMC_TAG})..."
ESBMC_DIR="${TOOLS_ROOT}/esbmc-${ESBMC_TAG}"
if [ ! -f "${ESBMC_DIR}/.installed" ]; then
    TMP_ZIP="$(mktemp --suffix=.zip)"
    curl -fL --retry 3 -o "${TMP_ZIP}" "${ESBMC_URL}"
    rm -rf "${ESBMC_DIR}"
    mkdir -p "${ESBMC_DIR}"
    unzip -q "${TMP_ZIP}" -d "${ESBMC_DIR}"
    rm -f "${TMP_ZIP}"
    touch "${ESBMC_DIR}/.installed"
fi
ESBMC_BIN="$(find "${ESBMC_DIR}" -type f -name esbmc | head -n 1)"
if [ -n "${ESBMC_BIN}" ]; then
    chmod +x "${ESBMC_BIN}"
    ln -sf "${ESBMC_BIN}" "${LOCAL_BIN}/esbmc"
    "${LOCAL_BIN}/esbmc" --version | head -n 2
fi

echo "[cellproof] All host verification toolchains ready."
