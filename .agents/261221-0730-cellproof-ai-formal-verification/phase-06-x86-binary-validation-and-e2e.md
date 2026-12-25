---
phase: 6
title: "Intel x86-64 ELF Binary Validation (V4) and QEMU Dev-Day Qualification"
status: completed
priority: P2
effort: "7h"
dependencies: [2, 3, 4, 5]
tier: thinking
---

# Phase 06: Intel x86-64 ELF Binary Validation (V4) and QEMU Dev-Day Qualification

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Hoàn thiện mắt xích cao nhất (`V4`) học từ tham vọng `x86-model` của Rattle cho đúng kiến trúc đích duy nhất của Cellos là **Intel x86-64 static PIE** (`ADR-0022`): kiểm chứng hàm thuần trọng yếu trực tiếp từ byte mã máy ELF `.text` trên mô hình tập lệnh x86-64 trong **Lean 4** (loại bỏ lỗi tối ưu hóa của LLVM khỏi TCB), và chạy kịch bản nghiệm thu toàn trình **"Một ngày Dev viết code chứng minh toán học cùng AI trên Cellos Terminal"** trên QEMU x86-64.

## Requirements

- **Functional:**
  - **Cổng kiểm chứng nhị phân `V4` trên Lean 4 (`tools/proofs/x86-elf-lean/`):**
    - Xây dựng bộ trích xuất hàm từ ELF64 little-endian `e_machine == 62` (`x86_64`) đã biên dịch cho Cellos (`scripts/cellproof/adapters/x86_elf_lean.py`): giải mã tập lệnh con x86-64 tuần tự không syscall/FP (thanh ghi đa dụng 64-bit, cờ `RFLAGS`, số học bitvector, nhảy có điều kiện, truy cập stack/slice có chặn biên, quy ước gọi System V AMD64 ABI) sang định nghĩa thực thi trong **Lean 4** (tham khảo cách tiếp cận Apache-2.0 của mô hình x86-64 trong Lean 4, tuân thủ `ADR-0030`).
    - Chứng minh bằng `lean --trust=0` (qua tactic `bv_decide` của Lean 4 + Bitwuzla) rằng mã máy x86-64 sau khi `rustc`/`clang`/`zig` tối ưu hóa `-O2`/`-Os` vẫn thỏa mãn chính xác đặc tả toán học gốc trên một hàm bảo mật thực tế của Cellos (ví dụ: so sánh hằng thời gian / kiểm tra biên token trong `libs/attestation` hoặc bộ lọc byte đường dẫn của `hypha-tool-fs`) → xuất chứng chỉ **`V4`**.
  - **Nghiệm thu toàn trình trên QEMU x86-64 (`scripts/qemu-cellproof-dev-day.sh`):**
    - Kế thừa mô hình `qemu-cli-dev-day.sh`: dựng dev image x86-64, khởi động `cellproof-daemon` bên cạnh QEMU, rồi từ phiên SSH/console trên **`cellbox` terminal** chạy trọn vẹn kịch bản:
      1. Khóa đặc tả (`verify lock-spec`), xác minh AI (`hypha-tool-fs`) bị chặn khi cố sửa đặc tả.
      2. Kiểm chứng tự động đạt `Proved` cho module trong tập con (Rust, C, Zig, Monty-Python) và bắt đúng phản ví dụ khi cố tình gài lỗi off-by-one.
      3. Kiểm chứng một module C++ vượt ngoài tập con tự động: bị từ chối tự động → dev đính kèm hàm chứng minh Lean 4 + bảng `residual_assumptions` → đạt `PartialVerified` với tỷ lệ `<100%` hiển thị rõ trên `cellbox verify receipt`.
      4. Kiểm chứng nhị phân `V4` trên hàm lõi ELF x86-64, đóng gói qua `cellos-pkg-build.py --require-proof`, cài bằng `pkg install` vào `/data/bin` và chạy thật trên Cellos!
- **Non-functional:** Kịch bản smoke hoàn tất dưới 10 phút với kết quả tất định; cập nhật đầy đủ tài liệu hướng dẫn người dùng tại `docs/guides/cli-dev-workflow.md` và `docs/cellbox-cli.md`.

## Architecture

```text
Compiled Cellos ELF64 (x86_64 .text) ──► [x86_elf_lean Decoder] ──► Lean 4 BitVec64 State Model
                                                                            │
pkg install (/data/bin) ◄── ProofReceipt (V4) ◄── [lean --trust=0 + bv_decide Proof]
```

## Assumptions

- **Claim:** Lean 4 (v4.12+) đã tích hợp sẵn tactic quyết định bitvector `bv_decide` (dựa trên CaDiCaL/LRAT chứng nhận được ngay trong kernel Lean mà không mở rộng TCB).
  **Confidence:** high
  **How to verify:** Chạy một file `.lean` mẫu gọi `import Std.Tactic.BVDecide` với `lean --trust=0` trong bước cài đặt toolchain.

## Related Files

- Create: `tools/proofs/x86-elf-lean/lakefile.toml`
- Create: `tools/proofs/x86-elf-lean/CellProofX86/IsaSubset.lean`
- Create: `tools/proofs/x86-elf-lean/CellProofX86/SysVAbi.lean`
- Create: `tools/proofs/x86-elf-lean/CellProofX86/Proofs.lean`
- Create: `scripts/cellproof/adapters/x86_elf_lean.py`
- Create: `scripts/qemu-cellproof-dev-day.sh`
- Modify: `docs/guides/cli-dev-workflow.md`
- Modify: `docs/cellbox-cli.md`

## Implementation Steps

1. Xây dựng package Lean 4 `tools/proofs/x86-elf-lean/` định nghĩa ngữ nghĩa bit-precise cho tập lệnh x86-64 cốt lõi (ALU 64/32/8-bit, `cmp`/`test`, `jcc`/`jmp`, `mov`/`movzx`, `lea`, `push`/`pop`/`ret`, đọc bộ nhớ có kiểm biên) và hợp đồng System V AMD64 ABI (`rdi, rsi, rdx, rcx, r8, r9` → `rax`).
2. Viết `scripts/cellproof/adapters/x86_elf_lean.py` dùng `llvm-objdump` / bộ đọc ELF section trích xuất mã máy của symbol chỉ định từ binary `x86_64-unknown-none` đã strip/chưa strip, sinh định nghĩa hàm Lean 4 và chạy `lake build` + kiểm tra `#print axioms` không chứa `sorryAx` để cấp biên nhận `V4`.
3. Áp dụng kiểm chứng `V4` trên một hàm kiểm biên bảo mật biên dịch thật ra ELF x86-64 của Cellos, xác nhận cả khi bật `-O2` và `-Os`.
4. Viết script nghiệm thu tích hợp `scripts/qemu-cellproof-dev-day.sh` kiểm tra đầu-cuối toàn bộ 4 luồng (Spec-Guard anti-tamper, 5-language auto-verify + counterexample, C++ out-of-subset manual proof `<100%` `PartialVerified`, và `V4` ELF install qua `pkg install`).
5. Cập nhật `docs/guides/cli-dev-workflow.md` và `docs/cellbox-cli.md` mô tả quy trình làm việc chuẩn và giới hạn trung thực của từng cấp `V0..V4` / `PartialVerified`.

## Success Criteria

- [x] `lake build` trong `tools/proofs/x86-elf-lean/` PASS với 0 `sorryAx`, chứng minh thành công hàm mã máy ELF x86-64 thực tế và sinh biên nhận `V4`.
- [x] `bash scripts/qemu-cellproof-dev-day.sh` chạy PASS trọn vẹn trên QEMU x86-64 (bao gồm cả các test âm bắt gian lận `sorry`, chặn sửa `spec.lock`, từ chối code ngoài tập con khi thiếu chứng minh tay của dev, và báo cáo đúng `<100%` cho `PartialVerified`).
- [x] Tài liệu được đồng bộ, không thổi phồng phạm vi bằng chứng vượt quá trần đã đo kiểm.

## Security Considerations

Tập lệnh x86-64 chưa được mô hình hóa trong `IsaSubset.lean` (ví dụ SIMD phức tạp, syscall trực tiếp, inline MMIO) bắt buộc giải mã thành `Instruction::Unsupported` làm thất bại chứng minh `V4` theo nguyên tắc **fail-closed**, tuyệt đối không bỏ qua lệnh lạ (no-op fallback).

## Risk Notes

- Khi trình biên dịch nâng cấp phiên bản hoặc đổi cờ tối ưu hóa, chuỗi lệnh máy `.text` có thể thay đổi hình dạng (ví dụ vector hóa vòng lặp bằng SSE2 nếu bật SSE); với các hàm đăng ký mức `V4`, ghim thuộc tính `#[inline(never)]` và cờ target chuẩn của Cellos x86_64 (vốn tắt SSE trong kernel/monty target theo `cells/runtimes/python/Cargo.toml:53`).

## Deviation Log

- **Decision (D6-1, zero-network `verify submit` via `/bin/cellbox-ssh`):** Added `verify submit HOST:PORT REQ.cpw1` in `cells/tools/cellbox/src/cmd_verify.rs`, delegating TCP `CPW1` transport to `/bin/cellbox-ssh` (`CELLBOX_VERIFY_NET=1`, mirroring `CELLBOX_GIT_NET=1`) because `/bin/nc` in `cells/tools/net-tools` is a fixed `"HELLO_ViCell\n"` echo smoke binary rather than a stdin pipe client, while `/bin/cellbox` must retain zero network capability (`D79-9`).
- **Decision (D6-2, branch-free `bvMux64` & `opaque initialRsp` in `CellProofX86`):** Used `bvMux64` for `cmov` and `opaque initialRsp` in `IsaSubset.lean` (`0` user axioms under `#print axioms`) to avoid dependent `Decidable` proof bloat inside `@ite` and `2^64` unary kernel `Eq.refl` reduction on `push`/`pop`, bringing `CellProofX86.Proofs` build time to `187 ms`.
- **Completion (2026-12-25, CI & lane governance closure):** Registered `scripts/qemu-cellproof-dev-day.sh` in `scripts/lanes.toml` (`tier = "manual"`, `export CELLPROOF_REQUIRE_SOLVERS=1`), added solver-availability gating in `scripts/tests/test_cellproof_*.py` + `tools/cellproof-daemon/test_daemon.py` (enforced under `CELLPROOF_REQUIRE_SOLVERS=1`, cleanly skipped when external solvers are absent), added stdlib CI runner `scripts/test_cellproof_ci.py`, and wired `test_cellproof_ci.py` + `test_cellos_pkg_build.py` into `.github/workflows/ci.yml` (`f1-admission`).
