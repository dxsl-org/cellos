# OpenTick Native for Cellos (Rust `#![no_std]` Rewrite)

Native `#![no_std]`, `#![forbid(unsafe_code)]` Rust rewrite of [RitOnchain/opentick](https://github.com/RitOnchain/opentick) (MIT License) running natively on **Cellos** in dual mode:

1. **[`libs/opentick-core`](../../../libs/opentick-core)** — Zero-dependency `#![no_std]` shared trading, charting, technical indicator, order-book, bar-replay, and HTTP/SSE API engine + [`proofs/opentick_verus.rs`](../../../libs/opentick-core/proofs/opentick_verus.rs) (`CellProof V2` Verus + Z3 formal verification).
2. **[`cells/apps/opentick`](.)** — Single-Cell cooperative IPC HTTP/1.1 + Server-Sent Events server (`service-net`), zero OS threads, zero raw hardware capabilities, embedding the 134 KB `terminal.html` UI with 100% upstream API compatibility.
3. **[`gui/cells/apps/opentick-gui`](../../../gui/cells/apps/opentick-gui)** — Pure Native **Lipos** Desktop GUI Cell rendering candlesticks, volume, 8 indicators, 11 drawing tools + OHLC magnet, 14-level L2 DOM, Bar Replay, and Paper Trading directly to a Cellos `ViSurface` (`Bgra8888`) with zero browser/HTML/JS.

## Build, Test & Verify

```bash
# 1. Host conformance, math, security & headless Lipos GUI tests
cargo test --target x86_64-unknown-linux-gnu -p opentick-core
cargo test --manifest-path gui/Cargo.toml --target-dir target --target x86_64-unknown-linux-gnu -p opentick-gui

# 2. Cross-build bare-metal Cellos release ELFs (RISC-V 64, AArch64 BTI/PAC, x86-64 CET)
cargo build --release -p app-opentick
cargo build --release --target aarch64-unknown-none-softfloat -p app-opentick
CARGO_TARGET_X86_64_UNKNOWN_NONE_RUSTFLAGS="-C no-redzone=yes -Z cf-protection=full -C relocation-model=pic" \
  cargo build --release -Z build-std=core,alloc --target x86_64-unknown-none -p app-opentick

# 3. Build Native Lipos Desktop GUI Cell
cargo build --release --manifest-path gui/Cargo.toml --target-dir target -p opentick-gui

# 4. Run CellProof V2 (Verus + Z3) formal verification
RUSTUP_TOOLCHAIN=1.100.1-x86_64-unknown-linux-gnu verus --crate-type=lib --output-json libs/opentick-core/proofs/opentick_verus.rs
```

## License & Attribution

MIT License. Adapted from [RitOnchain/opentick](https://github.com/RitOnchain/opentick) (`Copyright (c) 2026 RitOnchain`); see [`libs/opentick-core/LICENSE-UPSTREAM`](../../../libs/opentick-core/LICENSE-UPSTREAM).
