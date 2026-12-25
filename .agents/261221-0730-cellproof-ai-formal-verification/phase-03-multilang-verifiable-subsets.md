---
phase: 3
title: "Multi-Language Verifiable Subsets and Manual-Proof Fallback"
status: completed
priority: P1
effort: "8h"
dependencies: [1]
tier: thinking
---

# Phase 03: Multi-Language Verifiable Subsets and Manual-Proof Fallback

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Mở rộng `CellProof` ra đủ 4 ngôn ngữ còn lại (**C, C++, Zig, Python**) với hai cơ chế gắn liền nhau: (1) **Bộ gác cổng Tập con Kiểm chứng được (Verifiable Subset Gate)** cho phép chứng minh tự động khép kín, và (2) **Chế độ Chứng minh Thủ công bởi Dev (Human-Authored Proof Fallback)** khi code vượt ngoài tập con tự động — yêu cầu dev cung cấp hàm chứng minh toán học trong Lean 4 / Verus và xuất chứng nhận `PartialVerified` ghi nhận trung thực biên độ `<100%`.

## Requirements

- **Functional:**
  - Xây dựng 4 bộ kiểm tra Tập con Kiểm chứng (`subset_gate.py`) và Adapter công cụ (`adapters/`):
    1. **C (`posix-shim` / `mlibc`):** Cấm VLA, `alloca`, ép kiểu con trỏ hàm tùy tiện và đệ quy không chặn; nối adapter **ESBMC / CBMC** (L2 UB/overflow/bounds với `--unwinding-assertions`) và **CN (Cerberus)** (L3 ownership contracts).
    2. **C++ (`cpp-hosted`, `ADR-0034`):** Cưỡng chế *Verifiable C++ Subset* (biên FFI bắt buộc `extern "C" noexcept` theo `ADR-0034:50`, không truyền float/vector qua FFI, cấm `reinterpret_cast`/pointer aliasing tự do và RTTI động trong vùng cần chứng minh); nối adapter **ESBMC C++17**.
    3. **Zig (`libs/zig-syscall`):** Cấm `@ptrCast` không kèm hợp đồng căn chỉnh/kích thước và `@setRuntimeSafety(false)` khi chưa có proof L3; nối adapter **Zean (Zig AIR → Lean 4 `Std.WP`/`vcgen`)** cho L3/L4 và LLVM `.bc` → **ESBMC** (kèm stub mô hình hóa `libs/zig-syscall/src/syscall.zig`) cho L2.
    4. **Python (`cells/runtimes/python` trên `monty`):** Cưỡng chế *Strict Typed Monty-Python Subset* (bắt buộc 100% type annotations qua AST/Pyright, cấm `eval`, `exec`, `getattr`/`setattr` động, monkey-patching và biến toàn cục khả biến); nối adapter **CrossHair** (Z3 symbolic execution trên hợp đồng `icontract`/`deal`, L2) và đường **Dafny / Lean 4 Verified Codegen** (`dafny build --target:py`, L3).
  - Cài đặt quy trình **Human-Authored Proof Fallback (`PartialVerified`)**:
    - Khi `subset_gate` phát hiện cấu trúc vượt ngoài khả năng tự động (ví dụ: C++ dùng exception/STL phức tạp, Zig inline asm, Python động), hệ thống **từ chối cấp nhãn `AutoVerified` (`V1..V4`)**.
    - Để được Cellos duyệt, dev phải đính kèm file chứng minh toán học viết tay (`*.manual.lean` hoặc `*.manual.verus.rs`) chứng minh mô hình toán học của thuật toán + khai báo rõ bảng `residual_assumptions` (liệt kê chính xác dòng code/hàm biên chưa thể kiểm chứng máy 100%).
    - `cellproof` kiểm tra máy phần hàm chứng minh của dev bằng Lean 4 (`--trust=0`) / Verus, rồi cấp biên nhận **`PartialVerified`** với chỉ số minh bạch `verified_ratio` (ví dụ `8/10 obligations proved, 2 bridge assumptions human-attested`).
- **Non-functional:** Mỗi ngôn ngữ có ít nhất 1 mẫu chuẩn pass tự động (`AutoVerified`) và 1 mẫu vượt tập con đi qua đường `Human-Authored Proof` (`PartialVerified`) cùng 1 mẫu lỗi bị bắt phản ví dụ.

## Architecture

```text
Code (C / C++ / Zig / Python) ──► [Language Subset Gate]
   ├── In-Subset ───────────────► [ESBMC / CN / Zean / CrossHair / Dafny] ──► ProofReceipt (V1..V3)
   └── Out-of-Subset ───────────► Require Dev Math Proof (*.manual.lean)
                                    + Explicit Residual Ledger ─────────────► ProofReceipt (PartialVerified <100%)
```

## Assumptions

- **Claim:** Trình biên dịch Zig hiện dùng cho `libs/zig-syscall` hỗ trợ xuất LLVM bitcode (`-femit-llvm-bc`) hoặc đối chiếu qua mô hình AIR của Zean.
  **Confidence:** medium
  **How to verify:** Kiểm tra phiên bản `zig version` trên host và chạy thử `zig build-lib -femit-llvm-bc` trên một hàm mẫu của `libs/zig-syscall`.

## Related Files

- Create: `scripts/cellproof/subsets/__init__.py`
- Create: `scripts/cellproof/subsets/c_cpp.py`
- Create: `scripts/cellproof/subsets/zig.py`
- Create: `scripts/cellproof/subsets/python_monty.py`
- Create: `scripts/cellproof/adapters/esbmc.py`
- Create: `scripts/cellproof/adapters/cn_cerberus.py`
- Create: `scripts/cellproof/adapters/zean_lean.py`
- Create: `scripts/cellproof/adapters/crosshair_dafny.py`
- Create: `scripts/cellproof/manual_proof.py`
- Create: `tools/proofs/examples/` (bộ mẫu kiểm chứng cho C, C++, Zig, Monty-Python và Manual Lean 4 fallback)
- Create: `docs/guides/cellproof-verifiable-subsets.md`

## Implementation Steps

1. Viết `subsets/{c_cpp,zig,python_monty}.py`: phân tích AST/token để phân loại từng hàm vào `InSubset` hoặc `OutOfSubset(reasons, line_spans)` kèm thông báo hướng dẫn sửa cụ thể cho dev và AI.
2. Viết 4 adapter `esbmc.py`, `cn_cerberus.py`, `zean_lean.py` (kèm stub hợp đồng cho `libs/zig-syscall`), và `crosshair_dafny.py`, chuẩn hóa mọi đầu ra phản ví dụ về cùng một kiểu dữ liệu `CounterexampleRecord` (tên hàm, dòng lỗi, bảng giá trị biến đầu vào làm vỡ hợp đồng).
3. Viết `manual_proof.py`: xác thực file chứng minh toán học do dev viết trong Lean 4 / Verus, đối chiếu danh sách `residual_assumptions` khớp 1-1 với các vị trí `OutOfSubset` mà `subset_gate` đã phát hiện (thiếu bất kỳ mục nào đều bị từ chối), và tính toán `verified_ratio` trung thực dưới 100%.
4. Tạo bộ ví dụ đối chứng trong `tools/proofs/examples/{c,cpp,zig,python,manual_fallback}/` và viết tài liệu quy chuẩn tập con tại `docs/guides/cellproof-verifiable-subsets.md`.

## Success Criteria

- [x] Bộ test tự động kiểm tra đủ 4 ngôn ngữ (C, C++, Zig, Python): mỗi ngôn ngữ pass 1 ca `InSubset`, bắt đúng phản ví dụ trên 1 ca có bug biên (off-by-one / overflow), và từ chối đúng 1 ca vi phạm tập con.
- [x] Ca `OutOfSubset` không có hàm chứng minh của dev bị từ chối cứng; khi bổ sung hàm chứng minh Lean 4 hợp lệ + `residual_assumptions` đầy đủ, biên nhận xuất ra đúng `assurance_level = "PartialVerified"` với `verified_ratio < 1.0` (không bao giờ ghi `V2`/`100%`).

## Security Considerations

Mọi đường gọi `clang -E`, `esbmc`, `zig`, `crosshair`, `lean` từ Python phải truyền mảng tham số (`shell=False`), giới hạn thư mục tạm cô lập và lọc sạch biến môi trường nhạy cảm.

## Risk Notes

- Một số phiên bản Zig mới thay đổi định dạng nội bộ của AIR cho `Zean`; nếu `Zean` chưa khớp phiên bản Zig trên host, adapter `zean_lean.py` dùng đường dịch Zig subset sang mô hình Lean 4 tường minh + kiểm tra chéo LLVM `.bc` qua ESBMC để không làm nghẽn tiến độ.

## Deviation Log

None.
