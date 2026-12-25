---
phase: 1
title: "Anti-Cheat Engine, Proof Receipt Schema, and Non-Vacuity Core"
status: completed
priority: P1
effort: "6h"
dependencies: []
tier: thinking
---

# Phase 01: Anti-Cheat Engine, Proof Receipt Schema, and Non-Vacuity Core

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Xây dựng lõi kiểm tra trung thực `scripts/cellproof/` trên host/CI: định nghĩa cấu trúc chứng chỉ toán học `ProofReceipt` (`V0..V4` + `PartialVerified`), bộ quét chống AI gian lận 2 lớp (từ vựng + hậu kiểm tiên đề kernel), và cổng kiểm tra tính không rỗng của tiền điều kiện (*Non-Vacuity Witness*). Đây là nền móng bắt buộc trước khi tin bất kỳ kết quả nào do AI hoặc bộ giải sinh ra.

## Requirements

- **Functional:**
  - Định nghĩa schema `ProofReceipt` (JSON chuẩn tắc + digest nhị phân 64 byte cho `.note.cellproof`) gắn chặt SHA-256 của cây mã nguồn, file đặc tả (`spec_sha256`), phiên bản công cụ kiểm chứng, cấp độ đảm bảo (`V0`, `V1`, `V2`, `V3`, `V4`, hoặc `PartialVerified`), tỷ lệ nghĩa vụ (`proved_count / total_count`) và danh sách `residual_assumptions`.
  - Xây dựng bộ quét **Anti-Cheat 2 lớp** cho Rust, C/C++, Zig, Python và Lean 4:
    - *Lớp 1 (Lexical code-only, kế thừa kỹ thuật `scripts/cellos_sign/lexer.py:86`):* Từ chối `sorry`, `admit`, `axiom` chưa duyệt (Lean 4); `assume`, `admit`, `#[verifier::external_body]`, `#[verifier::external]` chưa allowlist (Verus); `kani::assume` không có witness biên (Kani); `__CPROVER_assume`/`__ESBMC_assume` ngoài biên đầu vào (C/C++/Zig).
    - *Lớp 2 (Semantic / Post-Kernel):* Kiểm tra đầu ra `#print axioms` của `lean --trust=0` (chỉ chấp nhận `propext`, `Quot.sound`, `Classical.choice`, cấm tuyệt đối `sorryAx`), quét bản đã bung macro `clang -E` cho C/C++, và bắt buộc bật `--unwinding-assertions` cho BMC.
  - Bắt buộc cổng **Non-Vacuity (`witness_sat`)**: Mọi hợp đồng `requires` phải chứng minh tồn tại ít nhất một bộ giá trị đầu vào thỏa mãn (`SAT`) để ngăn bẫy logic `requires false => ensures anything`.
- **Non-functional:** Tất định 100% (cố định `smt.random_seed=42`, giới hạn `timeout_ms` và RAM cho mỗi nghĩa vụ); không phát sinh false-negative ở bộ quét Anti-Cheat.

## Architecture

```text
Source + Locked Spec ──► [Layer-1 Lexical Anti-Cheat] ──► [Solver / Proof Kernel Runner]
                                                                │
ProofReceipt (.proof.json) ◄── [Non-Vacuity SAT Gate] ◄── [Layer-2 Axiom / Unwind Audit]
```

## Assumptions

- **Claim:** Python 3.12+ với `tomllib` và `hashlib` đã có sẵn trên môi trường host/CI hiện hành (giống `scripts/cellos_sign/allowlist.py:29`).
  **Confidence:** high
  **How to verify:** Chạy `python3 --version` và `pytest scripts/` trên môi trường WSL2/CI.

## Related Files

- Create: `scripts/cellproof/__init__.py`
- Create: `scripts/cellproof/receipt.py`
- Create: `scripts/cellproof/anticheat.py`
- Create: `scripts/cellproof/vacuity.py`
- Create: `scripts/cellproof/runner.py`
- Create: `scripts/cellproof/cli.py`
- Create: `scripts/tests/test_cellproof_anticheat.py`
- Create: `scripts/tests/test_cellproof_receipt.py`

## Implementation Steps

1. Tạo `scripts/cellproof/receipt.py`: cài đặt dataclass `ProofReceipt`, `ObligationRecord`, `ResidualAssumption`, hàm băm chuẩn tắc `compute_closure_digest()`, bộ kiểm tra tính khớp biên nhận (`verify_receipt_freshness()`) và bộ đóng gói 64 byte `.note.cellproof` (`magic = b"CPRF"`, `version = 1`, `level`, `flags`, `proved_u16`, `total_u16`, `receipt_sha256[32]`, `spec_sha256_prefix[16]`).
2. Tạo `scripts/cellproof/anticheat.py`: tái sử dụng `strip_noncode` từ `scripts/cellos_sign/lexer.py` cho cú pháp Rust/C/C++/Zig và bổ sung bộ bóc comment lồng nhau `/- ... -/` + `--` cho Lean 4 và `#` / triple-quote cho Python; cài đặt bảng cấm token gian lận và hàm kiểm tra hậu nghiệm tiên đề Lean 4 / báo cáo JSON của Verus & BMC.
3. Tạo `scripts/cellproof/vacuity.py` và `runner.py`: thực thi tiến trình solver con với `timeout_ms`, trần bộ nhớ, seed cố định, thu thập nghĩa vụ `witness_sat` cho từng hợp đồng; nếu thiếu `witness_sat` hoặc timeout thì hạ trạng thái xuống `Refused`/`Timeout`.
4. Tạo CLI `scripts/cellproof/cli.py` (`scan`, `verify-receipt`, `pack-note`, `summarize --json`) trả về kết quả JSON định kiểu.
5. Viết bộ unit test đối kháng trong `scripts/tests/test_cellproof_anticheat.py` và `test_cellproof_receipt.py` (bao gồm các ca giấu `sorry`/`admit` trong chuỗi, comment lồng nhau, macro C, đặc tả rỗng `requires false`, và sửa 1 byte mã nguồn làm mất hiệu lực receipt).

## Success Criteria

- [x] `pytest scripts/tests/test_cellproof_anticheat.py scripts/tests/test_cellproof_receipt.py` đạt 100% PASS.
- [x] Bộ quét phát hiện 100% mẫu gian lận (`sorry`, `sorryAx`, `admit`, `external_body` lậu, `#define` smuggling, `requires false`) với 0 false-negative trên tập fixture đối kháng.
- [x] Mọi thay đổi 1 byte ở file mã nguồn hoặc file đặc tả đều khiến `verify-receipt` từ chối với mã lỗi `StaleReceipt`.

## Security Considerations

`anticheat.py` là hàng rào bảo mật chống lại đầu ra không đáng tin của LLM; giống `cellos_sign`, ưu tiên tuyệt đối **không có false-negative** (chấp nhận từ chối nhầm cấu trúc lạ thay vì để lọt tiên đề giả).

## Risk Notes

- Các công cụ bên ngoài (Lean 4 / Verus / Kani) có thể chưa được cài đặt sẵn trên mọi máy dev; `runner.py` phải tách bạch rõ trạng thái `ToolUnavailable` với `ProofFailed` và cho phép chạy `verify-receipt` độc lập ở những nơi chỉ kiểm tra biên nhận đã ký trong CI.

## Deviation Log

- **Completion (2026-12-25):** Added `cellproof [--json] summarize <receipt> [--root DIR] [--check-fresh] [--allow-partial]` to `scripts/cellproof/cli.py`, added `~/.local/cellproof-venv/bin` to `build_deterministic_env()` and `solver_available()` to `scripts/cellproof/runner.py`, and added regression tests in `scripts/tests/test_cellproof_receipt.py` and `scripts/test_cellproof_ci.py`.
