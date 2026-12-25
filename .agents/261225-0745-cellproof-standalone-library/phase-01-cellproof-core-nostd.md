---
phase: 1
title: "Tier 1: cellproof-core (no_std Anti-Cheat, Subsets, Receipt, Wire & Spec-Guard)"
status: planned
priority: P1
effort: "8h"
dependencies: []
tier: thinking
---

# Phase 01: Tier 1 — `cellproof-core` (`no_std` Core Library)

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Khởi tạo workspace độc lập `cellproof/` ngay trong cây Cellos (được loại trừ khỏi bare-metal root workspace bằng `exclude = ["cellproof"]` trong `Cargo.toml`, chỉ các consumer cụ thể mới depend vào `cellproof-core`) và xây dựng trọn vẹn **Tầng 1: `cellproof-core`** với ràng buộc `#![no_std]`, `extern crate alloc`, `#![forbid(unsafe_code)]`, **0 phụ thuộc OS/I/O/C FFI**.

Khi hoàn tất Phase 01, mọi tiến trình — từ bare-metal Cellos `/bin/cellbox`, Haily daemon trên Windows/macOS/Linux, cho tới CLI độc lập — đều có thể chạy quét Anti-Cheat đầy đủ 6 ngôn ngữ, kiểm tra Verifiable Subset (`< 1 ms`), tìm nghiệm Non-Vacuity AST, xác thực cấu trúc `ProofReceipt` / `.note.cellproof` 64 byte, và kiểm tra `Spec-Guard` mà không cần Python hay bất kỳ solver ngoài nào.

## Requirements

- **Functional:**
  - **Phân tầng Cargo features tối giản (bảo vệ bare-metal `/bin/cellbox` `PKG_MAX = 2 MiB` & Tier-1 closure):**
    - `default = []` (**0 crate mật mã/JSON ngoài**, thuần `no_std + alloc`): bao gồm `wire` (`CPW1` v1), `lexer` (6 ngôn ngữ), `anticheat` (Layer-1 & Layer-2), `subsets`, `vacuity_ast`, đóng/mở nhị phân 64 byte `.note.cellproof` (`CPRF` v1) + `extract_elf64_proof_note`, và `SpecRoot` path confinement + parser/formatter chuẩn tắc cho `spec.lock`.
    - `receipt-json` (`serde`, `serde_json` `no_std`+`alloc`, `sha2` `no_std`): đầy đủ `ProofReceipt`, `ObligationRecord`, `ResidualAssumption`, `to_canonical_json()` và băm SHA-256.
    - `signing` (`ed25519-dalek` `no_std`, `hmac`, `sha2`, `zeroize`): xác thực chữ ký tách rời `SignedSpecLock` (Ed25519 / HMAC-SHA256).
  - `cellproof_core::wire`: Chuyển toàn bộ giao thức nhị phân `CPW1` v1 từ `libs/wire/src/verify.rs` (tách bỏ `verify_schema` để không kéo `types` của Cellos). Bảo toàn 100% tương thích từng byte với khung `CPW1` hiện tại (`REQUEST_HEADER_LEN = 96`, `CANCEL_FRAME_LEN = 16`, `REPLY_HEADER_LEN = 128`, `PROOF_NOTE_LEN = 64`).
  - `cellproof_core::receipt`: Đóng/mở 64 byte `.note.cellproof` (`CPRF` v1) và `extract_elf64_proof_note` luôn bật trong `default = []`. Dưới feature `receipt-json`: định nghĩa `ProofReceipt`, `ObligationRecord`, `ResidualAssumption`, kiểm tra toàn vẹn bất biến (`Proved` bắt buộc `verified_ratio == 1.0`, `residual_assumptions.is_empty()`, có `vacuity_sat`; `PartialVerified` bắt buộc `1 <= proved < total` và số `Residual` khớp `residual_assumptions`), và cài đặt **bộ xuất JSON chuẩn tắc `to_canonical_json()` bắt buộc sắp xếp mọi key object theo thứ tự từ điển byte ASCII ở mọi cấp lồng nhau** + định dạng số thực `1.0` khớp từng byte với `json.dumps(..., sort_keys=True, separators=(",", ":"), ensure_ascii=False)` của `scripts/cellproof/receipt.py`.
  - `cellproof_core::lexer` & `cellproof_core::anticheat`: Port đầy đủ 100% logic từ `scripts/cellproof/anticheat.py` và `scripts/cellos_sign/lexer.py`:
    - Bộ bóc comment/string bảo toàn số dòng cho **6 ngôn ngữ**: Rust (nested `/* */`, raw strings `r#"..."#`, byte strings, phân biệt lifetime `'a` vs char `'x'`), Lean 4 (nested `/- -/`, `--`, phân biệt `'x'` vs prime `x'`), C/C++ (tùy chọn `keep_spec_comments` giữ nội dung `/*@ ... */` và `/*$ ... $*/`, raw string `R"d(...)d"`), Zig (`\\` multiline raw strings), Python (`#`, single/triple quotes, quét raw `# crosshair: off` trước khi strip), và TypeScript/JS (`//`, `/* */`, template literals).
    - Bộ luật Layer-1 đầy đủ (cấm `sorry`, `admit`, `sorryAx`, user `axiom`, Lean metaprogramming/`debug.skipKernelTC`/foreign import, Verus `admit()`/`external_body`, `kani::assume(false)`, `include!()`, C/C++ `__ESBMC_assume(0)`/`__builtin_unreachable`/`NDEBUG`/`/*@ admit */`, Zig `@setRuntimeSafety(false)`/`asm`, Python `eval`/`exec`/`setattr`/`# crosshair: off`, TS `eval`/`Function`/`@ts-ignore` trên contract).
    - Bộ hậu kiểm Layer-2 thuần phân tích chuỗi: `audit_lean_axioms` (gồm cả `_native.bv_decide.ax_<line>_<col>` của Lean 4.37+), `audit_verus_json`, `audit_preprocessed_c_cpp`, `audit_bmc_invocation`.
  - `cellproof_core::subsets`: Port đầy đủ `subsets/{c_cpp,python_monty,zig}.py` cộng thêm `rust_safe` và `ts_pure` (**ràng buộc soundness cứng cho `ts_pure`:** chỉ cho phép `bigint`, `boolean`, và phép toán nguyên `SafeInt53` có ràng buộc biên tường minh `[-2^53+1, 2^53-1]`; từ chối ngay tại cổng subset mọi phép chia số thực `/`, literal float, `NaN`, `Infinity`, và ép kiểu ngầm của JS `number`), trả về `OutOfSubsetFinding { file, line_start, line_end, rule_id, message }`.
  - `cellproof_core::vacuity_ast`: Trình phân tích biểu thức điều kiện an toàn (`no_std`, hỗ trợ `&&`, `||`, `!`, số học, bitwise, so sánh, `len`/`abs`/`min`/`max`), bộ tìm nghiệm biên tất định (≤ 50.000 tổ hợp) và kiểm tra cảnh báo hậu điều kiện tầm thường (`ensures true` → `WeakSpecWarning`).
  - `cellproof_core::spec_guard`: Tổng quát hóa `cells/apps/hypha/tools/spec/src/lib.rs` thành `SpecRoot` cấu hình được (không hardcode `/data/hypha/specs`) và parser/formatter chuẩn tắc cho `spec.lock` (luôn có trong `default = []`), cùng cấu trúc kiểm chứng chữ ký tách rời `SignedSpecLock` (Ed25519 / HMAC-SHA256) nằm sau feature `signing`.
- **Non-functional:**
  - `#![no_std]` + `extern crate alloc`, `#![forbid(unsafe_code)]`.
  - Build sạch trên cả host (`x86_64-unknown-linux-gnu`) lẫn bare-metal (`x86_64-unknown-none`).
  - Không dùng `regex` crate cồng kềnh nếu kéo `std`; viết bộ matcher từ vựng tất định nhẹ, tuyến tính $O(n)$, không có nguy cơ ReDoS.

## Architecture

```text
cellproof/
├── Cargo.toml                         # Standalone workspace root (exclude from Cellos root)
├── LICENSE-APACHE
├── LICENSE-MIT
└── crates/cellproof-core/
    ├── Cargo.toml                     # license = "Apache-2.0 OR MIT", no_std + alloc; features: default=[], receipt-json, signing
    └── src/
        ├── lib.rs
        ├── wire.rs                    # CPW1 v1 codec (SPDX: Apache-2.0)
        ├── receipt.rs                 # 64B CPRF ELF note (default) + ProofReceipt canonical ASCII JSON/SHA-256 (receipt-json)
        ├── lexer.rs                   # 6-language line-preserving noncode strippers
        ├── anticheat.rs               # Layer-1 lexical rules + Layer-2 output auditors
        ├── subsets/
        │   ├── mod.rs
        │   ├── rust_safe.rs
        │   ├── c_cpp.rs
        │   ├── zig.rs
        │   ├── python_monty.rs
        │   └── ts_pure.rs             # bigint/boolean/SafeInt53 integer-only subset (no raw IEEE-754 float)
        ├── vacuity_ast.rs             # Pure-Rust predicate AST + boundary witness + WeakSpec preflight
        └── spec_guard.rs              # Configurable SpecRoot + spec.lock (default) + SignedSpecLock verify (signing)
```

## Related Files

- Create: `cellproof/Cargo.toml`, `cellproof/LICENSE-APACHE`, `cellproof/LICENSE-MIT`
- Create: `cellproof/crates/cellproof-core/Cargo.toml`
- Create: `cellproof/crates/cellproof-core/src/{lib,wire,receipt,lexer,anticheat,vacuity_ast,spec_guard}.rs`
- Create: `cellproof/crates/cellproof-core/src/subsets/{mod,rust_safe,c_cpp,zig,python_monty,ts_pure}.rs`
- Modify: `Cargo.toml` (thêm `"cellproof"` vào `workspace.exclude` của Cellos)

## Implementation Steps

1. Tạo `cellproof/Cargo.toml` (workspace riêng, `edition = "2021"`, `license = "Apache-2.0 OR MIT"`) và thêm `"cellproof"` vào `exclude` trong `Cargo.toml` gốc của Cellos.
2. Tạo `cellproof-core/src/wire.rs` từ `libs/wire/src/verify.rs` (bỏ dòng `pub use crate::verify_schema`), mang theo toàn bộ unit test round-trip và thêm golden byte-vector test khớp 100% với `tools/cellproof-daemon/protocol.py`.
3. Cài đặt `lexer.rs` và `anticheat.rs` với bộ quét tuyến tính $O(n)$ không dùng `regex` (tương thích `no_std`, 0 ReDoS). Đưa toàn bộ test case đối kháng từ `scripts/tests/test_cellproof_anticheat.py` sang Rust unit tests để bảo đảm 0 false-negative.
4. Cài đặt `receipt.rs` (64B `CPRF` ELF note ở `default = []`; `ProofReceipt::validate_invariants`, `to_canonical_json()` sắp xếp key theo byte ASCII ở mọi cấp, và `sha2::Sha256` sau feature `receipt-json`) kèm **golden SHA-256 parity test** đối chiếu trực tiếp với 3 file `tools/proofs/receipts/{charge_journal,cspace_model,hypha_workspace}.proof.json`.
5. Cài đặt `subsets/` cho 5 ngôn ngữ hiện có + `ts_pure.rs` (chỉ nhận `bigint`/`boolean`/integer-only `SafeInt53`, từ chối float), `vacuity_ast.rs` (kèm `WeakSpecWarning`), và `spec_guard.rs` (`SpecRoot` + `spec.lock` ở `default = []`; `SignedSpecLock` verify với `ed25519-dalek` `no_std` / `hmac` + `sha2` + `zeroize` sau feature `signing`).
6. Chạy kiểm chứng host (`--all-features` và `--no-default-features`) và bare-metal `no_std`.

## Verification & Success Criteria

- [ ] `cargo test --manifest-path cellproof/Cargo.toml -p cellproof-core --all-features` và `--no-default-features` đều đạt 100% PASS (bao gồm parity tests với toàn bộ mẫu đối kháng từ `test_cellproof_anticheat.py` và `test_cellproof_receipt.py`, cùng golden SHA-256 test khớp 100% với `tools/proofs/receipts/{charge_journal,cspace_model,hypha_workspace}.proof.json`).
- [ ] `cargo check --manifest-path cellproof/Cargo.toml -p cellproof-core --no-default-features --target x86_64-unknown-none` và `--all-features --target x86_64-unknown-none` đều PASS 0 cảnh báo.
- [ ] `cargo clippy --manifest-path cellproof/Cargo.toml -p cellproof-core --all-targets --all-features -- -D warnings` sạch 100%.
- [ ] `cargo tree --manifest-path cellproof/Cargo.toml -p cellproof-core --no-default-features` xác nhận **0 phụ thuộc** vào bất kỳ crate nào của Cellos, **0 crate `-sys` C/C++**, và **0 crate mật mã/JSON nặng** (bảo vệ kích thước `/bin/cellbox` và Tier-1 closure).

## Security Considerations

- `lexer.rs` và `anticheat.rs` chạy trên mã nguồn không đáng tin do AI sinh ra: bắt buộc xử lý UTF-8 an toàn (không panic cắt giữa ký tự đa byte), không đệ quy vô hạn trên comment lồng nhau (dùng biến `depth` lặp), và fail-closed trên mọi cú pháp comment chưa đóng.
- `wire.rs` phải tiếp tục kiểm tra trần kích thước (`MAX_SOURCE_BUNDLE_BYTES = 2 MiB`, `MAX_OBLIGATIONS = 256`) trước khi cấp phát `Vec`.

## Risk Notes

- `#[derive(Serialize)]` mặc định của `serde_json` xuất trường theo thứ tự khai báo trong `struct` thay vì sắp xếp theo thứ tự từ điển như `json.dumps(..., sort_keys=True)` của Python, có thể làm lệch `receipt_sha256`. Mitigation bắt buộc: không dựa vào thứ tự derive mặc định mà dùng bộ xuất `to_canonical_json()` sắp xếp mọi object key theo thứ tự byte ASCII ở mọi cấp lồng nhau + golden SHA-256 test trực tiếp trên 3 receipt đang commit trong `tools/proofs/receipts/*.proof.json`.

## Deviation Log

None.
