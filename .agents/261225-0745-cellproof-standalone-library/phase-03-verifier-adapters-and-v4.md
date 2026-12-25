---
phase: 3
title: "Multi-Language Verifier Adapters, Monty-Python Shared Core & ELF64 V4"
status: planned
priority: P1
effort: "8h"
dependencies: [1, 2]
tier: thinking
---

# Phase 03: Multi-Language Verifier Adapters, Monty-Python Shared Core & ELF64 V4

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Xây dựng hệ thống **`VerifierAdapter` plug-in** trong `cellproof-engine::adapters`, port đầy đủ 5 ngôn ngữ hiện có của CellProof (Rust, C, C++, Zig, Monty-Python) + mức kiểm chứng mã máy **ELF64 x86-64 V4** sang Rust, đồng thời mở sẵn điểm mở rộng **TypeScript/JS Pure Core** cho các tác vụ coding web/desktop trên Haily và các agent phổ thông.

Mọi adapter đều tuân thủ đúng đường ống 5 bước chuẩn tắc:
`BundleGuard → AntiCheat Layer-1 → SubsetGate → Non-Vacuity & WeakSpec → Solver/Prover → AntiCheat Layer-2 / Kernel Replay → ProofReceipt`.

## Requirements

- **Functional:**
  - Định nghĩa trait `VerifierAdapter` và `AdapterVerifyResult` (chứa `status: VerifyVerdict`, `assurance: AssuranceLevelWire`, `obligations: Vec<ObligationRecord>`, `counterexamples: Vec<CounterexampleRecord>`, `subset_findings: Vec<OutOfSubsetFinding>`, `verifier_tool`, `verifier_version`, `artifact_path/sha256`, `raw_output`).
  - **1. Rust (`VerusAdapter` + `KaniAdapter`):**
    - `VerusAdapter`: Chạy `verus --crate-type=lib --output-json`, hậu kiểm bằng `audit_verus_json`, bóc tách phản ví dụ/lỗi postcondition thành `CounterexampleRecord` có cấu trúc để AI tự sửa.
    - `KaniAdapter`: Hỗ trợ bounded model checking cho các hàm Rust cần kiểm tra tràn số/slice/bit-twiddling (bắt buộc qua `bundle_guard` cấm `build.rs`/proc-macro).
  - **2. Monty-Python (`CrossHairMontyAdapter` — lõi dùng chung giữa Cellos & Haily `code_run`):**
    - Kiểm tra `subsets::python_monty` (100% type annotations, pure deterministic, `@icontract.require`/`@icontract.ensure`, cấm `eval`/`*args`/`async`/`global`).
    - Chạy `crosshair check --per_condition_timeout=<N>` và bóc tách chính xác định dạng `file:line: error: ... when calling fn(a = 1, b = -2)` thành `CounterexampleRecord.inputs`.
    - Hỗ trợ chế độ **Pre-Apply Script Check** (cho `code_run` Monty sandbox của Haily): xác minh tập hàm biến đổi dữ liệu thuần không chia 0 / không ngoại lệ / thỏa hợp đồng trước khi commit `Overlay`.
  - **3. C & C++ (`CnCerberusAdapter` + `EsbmcAdapter`):**
    - Chạy tiền xử lý `clang -E` và bắt buộc qua `audit_preprocessed_c_cpp` (chặn `#define` macro smuggling).
    - `EsbmcAdapter`: Bắt buộc kiểm tra `audit_bmc_invocation` (cấm `--no-unwinding-assertions` và `-DNDEBUG`), kiểm tra biên FFI `extern "C" noexcept` cho C++ (`ADR-0034`).
  - **4. Zig (`ZeanLeanAdapter`):**
    - Kiểm tra `subsets::zig`, biên dịch & kiểm chứng file `.zean.lean` với `Std.Tactic.BVDecide`, hậu kiểm `#print axioms` + `leanchecker` replay.
  - **5. Intel x86-64 ELF64 Binary Equivalence (`X86ElfLeanV4Adapter`):**
    - Di chuyển gói Lean 4 `tools/proofs/x86-elf-lean/` vào `cellproof/lean/cellproof-x86/` (giữ tương thích đường dẫn cho Cellos ở Phase 04).
    - **Giải mã ELF64 + x86-64 in-process thuần Safe Rust (không scrape stdout của `objdump`):** Đọc trực tiếp section `.symtab`/`.strtab`/`.text` của file ELF64 LE (`e_machine == 62`) để lấy chính xác dải byte `[st_value .. st_value + st_size]` của symbol (exact symbol match, từ chối symbol rỗng/thiếu/trùng tên), sau đó giải mã bằng crate thuần Safe Rust (`iced-x86` với cấu hình `#![forbid(unsafe_code)]`, 0 C FFI) sang AST `Instr` của `CellProofX86`. Fail-closed `Instr.unsupported` trên mọi opcode/memory op ngoài tập con mô hình hóa. Nhờ không gọi `objdump`, bộ nâng mã V4 chạy tất định y hệt nhau trên Linux, Windows và macOS mà không phụ thuộc GNU binutils hay `llvm-objdump`.
    - Cưỡng chế tách biệt tuyệt đối **`v4_spec_file` (đã ghim `v4_spec_sha256` khóa bởi con người)** và **`v4_proof_file` (không đáng tin do AI viết)** + `leanchecker` replay.
    - Ghi rõ ranh giới nền tảng: V4 áp dụng cho **ELF64 System V AMD64 (`e_machine == 62`)**; các target Windows PE/COFF (Microsoft x64 ABI) và macOS Mach-O ARM64 sử dụng mức V1–V3 (hoặc cross-build ELF qua WSL/Container khi cần V4).
  - **6. TypeScript/JS Pure Core (`TsPureSmtAdapter` — phạm vi bảo toàn soundness):**
    - **Quy tắc soundness bất di bất dịch:** Tuyệt đối **KHÔNG** ánh xạ kiểu `number` (IEEE-754 `f64` có `NaN`, `+/-0`, tràn chính xác `> 2^53 - 1`) sang kiểu số nguyên toán học `Int` của SMT/Z3 (nguy cơ báo `Proved` giả trên hàm có sai số dấu phẩy động).
    - Trong Phase 03, `subsets::ts_pure` và `TsPureSmtAdapter` chỉ chấp nhận **`bigint` và `boolean`** (cộng thêm số nguyên an toàn `SafeInt53` chỉ khi có tiền điều kiện biên tường minh `[-2^53+1, 2^53-1]` và chỉ dùng phép toán nguyên; từ chối cứng `/` chia thực, literal float, `NaN`, `Infinity`, ép kiểu ngầm, `any`, `eval`, DOM, `async`). Hỗ trợ đầy đủ số học dấu phẩy động IEEE-754 (`Float64` SMT theory) nằm ngoài phạm vi Phase 03; ưu tiên đạt **100% parity cho 5 ngôn ngữ gốc + ELF64 V4** làm cổng Slice B bắt buộc trước.
- **Non-functional:** Mọi adapter nhận `&dyn CommandRunner`, hoàn toàn có thể test độc lập bằng fixture/mock và chạy được qua Host / WSL2 / Docker.

## Architecture

```text
cellproof/
├── lean/cellproof-x86/            # Relocated CellProofX86 Lean 4 package (IsaSubset, SysVAbi, Proofs)
└── crates/cellproof-engine/src/adapters/
    ├── mod.rs                     # VerifierAdapter trait, AdapterRegistry, CounterexampleRecord
    ├── rust_verus.rs              # Verus + Kani adapters
    ├── python_monty.rs            # CrossHair + Monty-Python adapter
    ├── c_cn.rs                    # CN (Cerberus) adapter
    ├── c_cpp_esbmc.rs             # clang -E + ESBMC v8.9 adapter
    ├── zig_zean.rs                # Zig + Lean 4 bv_decide + leanchecker adapter
    ├── x86_elf_v4.rs              # ELF64 x86-64 symbol lifter + CellProofX86 V4 adapter
    └── ts_pure_smt.rs             # Pure TypeScript/JS -> SMT-LIB2 Z3 adapter
```

## Related Files

- Create: `cellproof/crates/cellproof-engine/src/adapters/{mod,rust_verus,python_monty,c_cn,c_cpp_esbmc,zig_zean,x86_elf_v4,ts_pure_smt}.rs`
- Copy/Move: `tools/proofs/x86-elf-lean/` → `cellproof/lean/cellproof-x86/` (giữ shim/symlink tại vị trí cũ đến khi hoàn tất Phase 04)

## Implementation Steps

1. Định nghĩa `VerifierAdapter`, `VerifyRequestContext`, `AdapterVerifyResult`, `CounterexampleRecord` và `AdapterRegistry` trong `adapters/mod.rs`.
2. Port `python_monty.rs` và `rust_verus.rs` trước (hai adapter có giá trị tức thì cao nhất cho cả Cellos và Haily `code_run` / Rust core), kiểm chứng trên các ví dụ thật ở `tools/proofs/examples/python/` và `tools/proofs/rust-core/`.
3. Port `c_cn.rs`, `c_cpp_esbmc.rs`, `zig_zean.rs` và đối chiếu kết quả trên toàn bộ `tools/proofs/examples/{c,cpp,zig,manual_fallback}/`.
4. Port `x86_elf_v4.rs`, đưa gói `CellProofX86` vào `cellproof/lean/cellproof-x86/`, và chạy lại test parity với `tools/proofs/specs/hello_pkg_v4.{spec,proof}.lean`.
5. Cài đặt `ts_pure_smt.rs` cho các hàm thuần TypeScript/JS số học/logic/guard cơ bản kèm test phản ví dụ Z3.

## Verification & Success Criteria

- [ ] `cargo test --manifest-path cellproof/Cargo.toml -p cellproof-engine` PASS 100% trên toàn bộ unit tests và golden counterexample parser tests.
- [ ] Chạy thử 5 ngôn ngữ thật trên tập `tools/proofs/examples/` cho kết quả khớp `AssuranceLevel` (`V2`/`V3`/`V4`/`PartialVerified`) với bộ `pytest scripts/tests/test_cellproof_multilang.py scripts/tests/test_cellproof_v4_x86.py`.
- [ ] V4 từ chối cứng (`SecurityRefused`) nếu thiếu tách biệt `v4_spec_file` / `v4_proof_file` hoặc `v4_spec_sha256` không khớp.
- [ ] `TsPureSmtAdapter` chứng minh thành công hàm pure TS dùng `bigint`/`boolean`/`SafeInt53` hợp lệ, trả đúng `CounterexampleRecord` khi có lỗi off-by-one hoặc chia 0, và **từ chối cứng** hàm dùng phép chia float `/` hay số thực `number` không bị chặn biên (không có soundness bug `f64 -> Int`).

## Security Considerations

- Không bao giờ để AI chọn tên symbol theo kiểu substring match trong `x86_elf_v4.rs` (nguy cơ chứng minh nhầm hàm phụ rồi gán nhãn cho hàm chính).
- `CrossHairMontyAdapter` phải chạy trong tempdir cô lập với `PYTHONDONTWRITEBYTECODE=1` và tắt truy cập mạng để ngăn import độc hại.

## Risk Notes

- Cần xác nhận cấu hình feature của `iced-x86` (`decoder`, `std`, không dùng feature cần `unsafe`) tuân thủ chính sách cấp phép `MIT` và tiêu chuẩn an toàn của `cellproof-engine` (`cargo deny check licenses`, không kéo thêm C FFI). Nếu cần tách biệt tối đa, đóng gói parser ELF64 tối giản (~120 LOC Safe Rust) ngay trong `x86_elf_v4.rs` để tránh kéo crate phụ không cần thiết.

## Deviation Log

None.
