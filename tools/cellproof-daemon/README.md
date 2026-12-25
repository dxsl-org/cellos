# CellProof `CPW1` Worker Daemon

The production `CPW1` worker daemon now lives in the standalone Rust workspace under `cellproof/`:

```bash
cargo run --manifest-path cellproof/Cargo.toml -p cellproof-cli -- \
  daemon --listen 127.0.0.1:9477 --jobs 2
```

Offline QEMU lanes (no guest networking) use the atomic watch-directory transport:

```bash
cargo run --manifest-path cellproof/Cargo.toml -p cellproof-cli -- \
  daemon --watch-dir /path/to/cpw1-queue --once
```

## Legacy Python Reference & Wire Parity Suite

`protocol.py`, `server.py`, and `test_daemon.py` are retained in this directory as the cross-language `CPW1` v1 wire-parity oracle exercised by `scripts/test_cellproof_ci.py` and `pytest tools/cellproof-daemon/test_daemon.py`. Both the Rust daemon (`cellproof/crates/cellproof-cli/src/daemon.rs`) and `server.py` share identical `CPW1` framing (raw `CPW1` + `<u32 LE>` length-prefixed), `RT-03` `bundle_guard` refusals, signed `PayloadTooLarge`, `CancelVerifyJob`, and HMAC-SHA256 `worker_sig_tag` envelopes.
