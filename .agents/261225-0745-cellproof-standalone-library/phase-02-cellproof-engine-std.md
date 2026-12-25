---
phase: 2
title: "Tier 2: cellproof-engine (Cross-Platform Runner, SMT-LIB2 Vacuity/Mutation, Freshness & Kernel Replay)"
status: planned
priority: P1
effort: "8h"
dependencies: [1]
tier: thinking
---

# Phase 02: Tier 2 — `cellproof-engine` (Cross-Platform Verification Engine)

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Xây dựng **Tầng 2: `cellproof-engine`** (`std`, Pure Safe Rust, hỗ trợ đồng thời **Linux, macOS và Windows**, **0 link tĩnh C/C++ FFI**). Crate này cung cấp bộ máy điều phối kiểm chứng dùng chung cho cả `cellproof daemon` trên Cellos worker lẫn nhúng trực tiếp vào `haily-daemon` (Haily) mà không kéo theo `libz3` hay LLVM.

Điểm nâng cấp quan trọng so với bản Python v1:
1. Trừu tượng hóa tầng thực thi tiến trình qua trait **`CommandRunner`** (Host Sandbox, WSL2, Container, Remote `CPW1`), cho phép Haily trên Windows tự động đẩy solver Linux (`verus`, `lean`, `esbmc`) vào WSL2/Docker.
2. Giao tiếp Z3 qua chuẩn văn bản **SMT-LIB2 (`z3 -in`)** và bổ sung **Mutation Sanity Gate** phát hiện sớm đặc tả yếu (`WeakSpec`).
3. Hợp nhất **`leanchecker` `.olean` kernel replay** vào mọi đường kiểm chứng Lean 4 (bao gồm cả `manual_fallback`).

## Requirements

- **Functional:**
  - `runner.rs`: Trait `CommandRunner` với `RunnerLimits { timeout_ms, max_memory_mb, max_output_bytes, smt_seed: 42 }` và `RunOutcome { status: Success | NonZero | Timeout | ToolUnavailable | Cancelled, stdout, stderr, elapsed_ms }`:
    - `LocalSandboxedRunner`: Scrub toàn bộ biến môi trường nhạy cảm (chỉ giữ allowlist `PATH`/`HOME`/`RUSTUP_TOOLCHAIN`/`LEAN_PATH`), dọn toàn bộ cây tiến trình khi timeout/cancel (Unix process group `killpg` + optional `bwrap --unshare-net`; Windows Job Object kill-on-close), luôn tắt mạng khi solver hỗ trợ (`--offline`).
    - `WslRunner`: Gọi `wsl.exe -d <distro> --cd <mapped_path> -- ...` ánh xạ đường dẫn `D:\...` ↔ `/mnt/d/...` cho môi trường Windows host (Haily).
    - `ContainerRunner`: Chạy solver bên trong image `cellproof-toolchains` qua `docker`/`podman` với `--network=none`, `--read-only`, giới hạn `--memory` và `--cpus`, mount workspace tạm.
  - `bundle_guard.rs`: Port & gia cố phòng thủ `RT-03` từ `tools/cellproof-daemon/server.py:85-100`: từ chối cứng mọi bundle chứa `build.rs`, `proc-macro = true`, `[build-dependencies]`, `.cargo/config*` chứa `linker`/`runner`, symlink, hoặc path traversal trước khi giải nén ra tempdir.
  - `vacuity_smt.rs`: Biên dịch `ContractSpec` AST từ `cellproof-core` sang **SMT-LIB2** chuẩn (`(set-option :smt.random_seed 42)`, `(set-option :timeout 5000)`, ràng buộc miền kiểu `u8..u64`/`i8..i64`/`bool`, `(check-sat)`, `(get-model)`), gửi qua stdin của `z3 -in` thông qua `CommandRunner`. Nếu `z3` trả `ToolUnavailable`, tự động fallback sạch về `cellproof_core::vacuity_ast`.
  - `mutation_sanity.rs` (**WeakSpec Gate**): Kiểm tra ngược xem các đầu ra tầm thường (`result = 0`, `1`, `-1`, `true`, `false`) có thỏa mãn $\forall x,\ \text{requires}(x) \implies \text{ensures}(x, \text{const})$ hay không (bằng cách hỏi Z3 `UNSAT` cho phủ định `requires(x) && !ensures(x, const)`). Nếu có hằng số tầm thường nào thỏa mãn cho mọi đầu vào hợp lệ, phát `WeakSpecWarning` (và trả về `WeakSpecRefused` khi bật `--strict-spec`).
  - `freshness.rs`: Cài đặt `compute_closure_digest(root, paths)` và `verify_receipt_freshness(receipt, root, min_assurance, allow_partial)` trên filesystem thật, phát hiện chính xác `StaleSource`, `StaleSpec`, `StaleArtifact`, `PartialNotAdmitted`, `InsufficientAssurance`.
  - `lean_replay.rs` & `manual_fallback.rs`: Port đầy đủ `lean_replay.py` (`lean --trust=0 -o <mod>.olean` + `leanchecker <mod>`) và `manual_proof.py` (kiểm tra phủ 1-1 `OutOfSubsetFinding` trong `residuals.toml`, bắt buộc `leanchecker` replay thành công trước khi đóng dấu `PartialVerified`).
- **Non-functional:**
  - Biên dịch sạch trên `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` / `msvc`, và `aarch64-apple-darwin` mà không cần cài C/C++ compiler hay `libz3-dev`.

## Architecture

```text
cellproof/crates/cellproof-engine/
├── Cargo.toml                     # depends on cellproof-core, toml, serde_json
└── src/
    ├── lib.rs
    ├── runner/
    │   ├── mod.rs                 # CommandRunner trait, RunnerLimits, RunOutcome
    │   ├── local.rs               # Unix/Windows process-tree sandboxed runner
    │   ├── wsl.rs                 # Windows -> WSL2 solver bridge
    │   └── container.rs           # Docker/Podman --network=none runner
    ├── bundle_guard.rs            # RT-03 untrusted AI bundle gate
    ├── vacuity_smt.rs             # SMT-LIB2 generator + z3 -in model parser
    ├── mutation_sanity.rs         # WeakSpec trivial-output detector
    ├── freshness.rs               # Filesystem Merkle closure & receipt freshness
    ├── lean_replay.rs             # lean --trust=0 + leanchecker .olean replay
    └── manual_fallback.rs         # Out-of-subset residuals.toml + PartialVerified engine
```

## Related Files

- Create: `cellproof/crates/cellproof-engine/Cargo.toml`
- Create: `cellproof/crates/cellproof-engine/src/{lib,bundle_guard,vacuity_smt,mutation_sanity,freshness,lean_replay,manual_fallback}.rs`
- Create: `cellproof/crates/cellproof-engine/src/runner/{mod,local,wsl,container}.rs`
- Modify: `cellproof/Cargo.toml` (thêm `crates/cellproof-engine` vào `members`)

## Implementation Steps

1. Thiết kế trait `CommandRunner` và cài đặt `LocalSandboxedRunner` (tự động xử lý timeout, cancellation, giới hạn kích thước stdout/stderr để tránh OOM khi solver spam log), `WslRunner`, `ContainerRunner` kèm `MockRunner` cho unit test tất định không phụ thuộc tool cài trên máy.
2. Cài đặt `bundle_guard.rs` với bộ test đối kháng (bundle chứa `build.rs`, `proc-macro = true`, `../escape`, `.cargo/config.toml` có `linker = "sh"`).
3. Cài đặt `vacuity_smt.rs` (bộ sinh SMT-LIB2 + bộ đọc S-expression `(model (define-fun ...))`) và `mutation_sanity.rs` (`WeakSpec` detector) kèm test chạy thật với `z3` (khi có trên PATH) và fallback `vacuity_ast` (khi không có `z3`).
4. Cài đặt `freshness.rs` đối chiếu từng byte mã lỗi với `scripts/cellproof/receipt.py`.
5. Cài đặt `lean_replay.rs` và `manual_fallback.rs`, bổ sung gọi `replay_module` vào quy trình `manual_fallback` (nâng cấp bảo mật so với `manual_proof.py` vốn mới chỉ gọi `lean --trust=0` + `#print axioms`).

## Verification & Success Criteria

- [ ] `cargo test --manifest-path cellproof/Cargo.toml -p cellproof-engine` PASS 100% (cả unit tests với `MockRunner` lẫn integration tests với `z3` / `lean` khi có sẵn).
- [ ] `mutation_sanity` bắt 100% đặc tả rỗng hậu điều kiện (`ensures: "true"`, `ensures: "result >= 0"` cho kiểu `u64`) và cho qua đặc tả chặt (`ensures: "result == a + b"`).
- [ ] `bundle_guard` từ chối 100% payload chứa `build.rs`, `proc-macro = true`, `[build-dependencies]`, hoặc path traversal trước khi ghi bất kỳ file nào ra đĩa.
- [ ] `cargo check --manifest-path cellproof/Cargo.toml -p cellproof-engine --target x86_64-pc-windows-gnu` và `--target aarch64-apple-darwin` PASS (chứng minh 0 phụ thuộc Linux-only hay C++ FFI).

## Security Considerations

- **Chống thoát sandbox trên worker:** Mọi đường dẫn giải nén trong tempdir phải kiểm tra `canonicalize` và từ chối symlink; tiến trình con không được kế thừa secret môi trường (`OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `HAILY_*`, `SSH_AUTH_SOCK`).
- **Chống OOM/DoS:** Cắt stdout/stderr tiến trình con ở trần `max_output_bytes` (mặc định 4 MiB) và giết toàn bộ process tree ngay khi hết `timeout_ms`.

## Risk Notes

- `leanchecker` có thể nằm trong `$(lean --print-libdir)/../../bin` hoặc cần chạy qua `lake env`. `lean_replay.rs` phải hỗ trợ cả 2 chế độ (`lake_pkg_dir: Option<&Path>`) đúng như `scripts/cellproof/lean_replay.py:29-60`.

## Deviation Log

None.
