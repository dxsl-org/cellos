# Scout Report — CellProof Standalone 3-Tier Rust Library

**Date:** 2026-12-25  
**Branch:** `lipos-sync`  
**Scope:** Kiểm kê toàn bộ mã nguồn CellProof hiện hành trên Cellos (cả nửa Rust lẫn nửa Python), tiền lệ tách thư viện độc lập `viui-standalone`, và các điểm khớp nối hạ tầng trên Haily (`D:\haily`).

---

## 1. Current CellProof Footprint in Cellos (Verified `file:line`)

Hiện tại CellProof chưa phải là một crate thống nhất mà đang chia thành **2 nửa Rust và Python**:

### 1.1 Nửa Rust (`no_std`, `#![forbid(unsafe_code)]`)

| File (`file:line`) | Nội dung hiện tại | Vấn đề / Điểm tách |
|---|---|---|
| `libs/wire/src/verify.rs:1-784` | Giao thức nhị phân `CPW1` v1 (`VerifyJobRequest`, `CancelVerifyJob`, `VerifyJobReply`, `ObligationStatusRecord`, `AssuranceLevelWire`, `VerifyVerdict`, invariant chống báo khống `Proved` vs `PartialVerified`). License `Apache-2.0`. | **Chỉ có đúng 1 điểm dính Cellos tại dòng 13–15:** `pub use crate::verify_schema::{C2C_DESCRIPTOR, ...};`. Phần còn lại chỉ dùng `alloc::{string::String, vec::Vec}` → tách thẳng vào `cellproof_core::wire`. |
| `libs/wire/src/verify_schema.rs:1-212` | `InterfaceDescriptor` tĩnh cho `org.cellos.verify` (Varlink-inspired C2C reflection). Import `types::c2c::RetryClass` và `crate::c2c_schema::*`. | **Phải ở lại `libs/wire/`** để `cellproof-core` không bao giờ phụ thuộc vào `types` của Cellos. |
| `cells/tools/cellbox/src/cmd_verify.rs:1-1291` | CLI `cellbox verify`: `decode_proof_note` (dòng 38–100), `extract_elf_proof_note` (dòng 103–147), và `preflight_scan_text` (dòng 224+). | `decode_proof_note` và `extract_elf_proof_note` bị trùng lặp với `receipt.py`; `preflight_scan_text` mới chỉ quét từng dòng thô, chưa có bộ strip comment/string chuẩn như `anticheat.py`. |
| `cells/apps/hypha/tools/spec/src/lib.rs:1-111` | `Spec-Guard` (`confine_spec_file`, `authorize_and_format_lock`, `SpecGateError`), `#![no_std]` + `alloc`. | Gắn cứng `SPECS_ROOT = "/data/hypha/specs"` và `SPEC_LOCK_PATH = "/data/hypha/specs/spec.lock"` (dòng 19–20). Tổng quát hóa thành `SpecRoot` trong `cellproof_core::spec_guard`. |

### 1.2 Nửa Python (~3.500 LOC chứa lõi kiểm chứng chính)

| File (`file:line`) | Chức năng lõi cần port sang Rust | Ghi chú phụ thuộc |
|---|---|---|
| `scripts/cellproof/anticheat.py:1-582` | Strip comment/string bảo toàn số dòng cho C/C++/Zig (`strip_c_zig_noncode`), Lean 4 (`strip_lean_noncode`), Python (`strip_python_noncode`); bộ quy tắc Layer-1 (`_RUST_RULES`, `_LEAN_RULES` chặn metaprogramming/meta-API/`skipKernelTC`/foreign import, `_C_CPP_RULES`, `_ZIG_RULES`, `_PYTHON_*`); hậu kiểm Layer-2 (`audit_lean_axioms` gồm cả `_native.bv_decide.ax_*`, `audit_preprocessed_c_cpp`, `audit_verus_json`, `audit_bmc_invocation`). | Import chéo `from cellos_sign.lexer import strip_noncode` (`scripts/cellos_sign/lexer.py:86-136`). Cần port cả `strip_rust_noncode` vào `cellproof_core::lexer`. |
| `scripts/cellproof/vacuity.py:1-339` | `ContractSpec`, `normalize_predicate_syntax`, `_try_z3_check` (Z3 SMT), và tìm nghiệm biên AST tất định (`check_contract_non_vacuous`, tối đa 50.000 tổ hợp). | Dùng `import z3` Python; khi port sang Rust, chuyển sang **SMT-LIB2 text over `z3 -in`** để tránh link tĩnh C++ `libz3`. |
| `scripts/cellproof/receipt.py:1-531` | `ProofReceipt`, `ObligationRecord`, `ResidualAssumption`, `compute_closure_digest`, `verify_receipt_freshness`, `pack_elf_note` / `unpack_elf_note` (64 byte `CPRF`). | Chia đôi hợp lý: schema + invariant + canonical JSON + 64B ELF note vào `cellproof-core`; đọc đĩa kiểm tra `freshness` vào `cellproof-engine`. |
| `scripts/cellproof/lean_replay.py:1-77` | Biên dịch `lean --trust=0 -o <mod>.olean` rồi replay qua `leanchecker` trong môi trường kernel sạch. | Bắt buộc giữ nguyên trong `cellproof-engine::lean_replay`. |
| `scripts/cellproof/manual_proof.py:1-261` | `verify_with_manual_fallback`: kiểm tra phủ 1-1 `OutOfSubsetFinding` với `residuals.toml`, kiểm Lean 4 `--trust=0`, xuất `PartialVerified (< 100%)`. | Port vào `cellproof-engine::manual_fallback`, bổ sung `leanchecker` replay. |
| `scripts/cellproof/subsets/{__init__,c_cpp,python_monty,zig}.py` | Cổng kiểm tra tập con quyết định được cho C/C++, Monty-Python, Zig. | Port vào `cellproof_core::subsets` (`no_std`, `< 1ms`). |
| `scripts/cellproof/adapters/{cn_cerberus,crosshair_dafny,esbmc,zean_lean,x86_elf_lean}.py` | 5 bộ chuyển đổi gọi công cụ kiểm chứng và phân tích phản ví dụ định kiểu (`CounterexampleRecord`). | Port vào `cellproof_engine::adapters` qua trait `VerifierAdapter`. |
| `tools/cellproof-daemon/{protocol.py,server.py,test_daemon.py}` | Worker daemon nhận khung `CPW1` (raw và length-prefixed), chạy `RT-03` `_security_audit_bundle_files` (cấm `build.rs` và `proc-macro = true`), ký `worker_sig_tag` HMAC-SHA256. | Thay thế bằng binary Rust `cellproof daemon` trong `cellproof-cli`. |
| `tools/proofs/x86-elf-lean/` | Gói Lean 4 `CellProofX86` (`IsaSubset.lean`, `SysVAbi.lean`, `Proofs.lean`) phục vụ V4 ELF64 binary equivalence. | Di chuyển vào `cellproof/lean/cellproof-x86/` (giữ symlink/path tương thích cho Cellos trong quá trình chuyển tiếp). |

### 1.3 Bộ kiểm thử hồi quy hiện có trên Cellos
- `scripts/tests/test_cellproof_anticheat.py`
- `scripts/tests/test_cellproof_receipt.py`
- `scripts/tests/test_cellproof_rust_core.py`
- `scripts/tests/test_cellproof_sign_gate.py`
- `scripts/tests/test_cellproof_multilang.py`
- `scripts/tests/test_cellproof_v4_x86.py`
- `scripts/tests/test_cellproof_ai_loop.py`
- `tools/cellproof-daemon/test_daemon.py`
- `scripts/cellproof_dev_day.py` & `scripts/qemu-cellproof-dev-day.sh`

---

## 2. Governance, Licensing & Standalone Precedent in Cellos

- **Law 1 (`docs/code-standards.md:40-46`):** `libs/abi/` và `libs/types/` đóng băng; `libs/wire/` được phép mở rộng/tái cấu trúc không cần quy trình CP1/CP2 miễn giữ nguyên hành vi wire.
- **Lock `CELL-CONTRACT-0024` (`.agents/cell-contract-0024-locks.md:1-60`):** Không chạm `kernel/`, không mở khóa các plan cũ bị chặn.
- **Licensing (`LICENSING.md`, `Cargo.toml:255-260`, `deny.toml`):** Workspace package của Cellos dùng `Apache-2.0 OR MIT`; `libs/wire/Cargo.toml` khai báo `Apache-2.0`; chỉ kernel/HAL/core libs gốc mới dùng MPL-2.0. Các crate CellProof tách ra chọn `Apache-2.0 OR MIT` là hoàn toàn hợp lệ và thân thiện nhất để mọi agent/project (kể cả Haily và các dự án thương mại/nguồn mở khác) nhúng vào.
- **Standalone Gate Precedent (`.agents/261209-2003-viui-standalone/phase-05-standalone-gate.md`):** `scripts/check-viui-standalone.sh` đã đặt chuẩn vàng: sao chép thư mục crate ra ngoài repo vào thư mục tạm có file đánh dấu, xóa biến môi trường bare-metal của Cellos, kiểm tra `cargo metadata` không có path dep nào trỏ ngược về Cellos, rồi chạy `cargo test` + cross-target `cargo check`.

---

## 3. Verified Downstream Integration Seams in Haily (`D:\haily`)

| Thành phần Haily (`D:\haily`) | Vai trò khi tích hợp `cellproof` ở Phase 06 |
|---|---|
| `crates/haily-tools/src/exec/code_run.rs` + `monty/overlay.rs` | Nhúng cùng runtime `pydantic/monty` như Cellos (`cells/runtimes/python`). Có thể chạy `cellproof-core` (`<1ms`) + `CrossHairMontyAdapter` trước khi `code_run_apply` ghi tập file `Overlay` xuống đĩa. |
| `crates/haily-core/src/experiment/lock.rs` + `tool_call/gates.rs` | Đã có sẵn khóa glob pre-dispatch (`LockSet::check_scope`) và hậu kiểm `CheckpointScope::Tree` qua shadow-git (tự động revert nếu `shell_exec` vi phạm đường dẫn bị khóa) → tái sử dụng trực tiếp để khóa `<project>/.agents/specs/**`. |
| `crates/haily-tools/src/coding/shell/env/` | Đã có `ShellEnvironment` (`host` / `wsl:<distro>` / `container:<image>`, Quyết định 75) → là lớp triển khai tự nhiên cho `cellproof_engine::runner::CommandRunner` trên Windows/macOS/Linux. |
| `crates/haily-core/src/agent/{goal.rs,step/}` + `jobs/` | Đã có `GoalGate`, `Nudges`, `JobManager` (`Detached` jobs) → chạy solver bất đồng bộ không treo chat, bơm `CounterexampleRecord` vào vòng lặp CEGIS, và kiểm tra `verify_receipt_freshness` trước khi chốt mục tiêu `/goal`. |
| `scripts/{cargo-ecore.ps1,build.ps1,check-macos.sh}` | Ràng buộc bắt buộc: `haily-daemon` không được kéo thêm C/C++ FFI nặng (như `libz3`), đảm bảo `check-macos.sh` (`zig cc`) và NSIS/DMG installer build sạch. |
