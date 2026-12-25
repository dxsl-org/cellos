# Red Team & Validation Report — CellProof Plan

**Plan:** `.agents/261221-0730-cellproof-ai-formal-verification/plan.md`  
**Date:** 2026-12-21  
**Review Scale:** 4 Hostile Personas (6 phases) + Full Codebase Fact & Contract Verification

---

## 1. Adversarial Red-Team Review (4 Hostile Lenses)

| # | Lens | Severity | Finding | Resolution / Plan Mitigation |
|---|------|----------|---------|------------------------------|
| RT-01 | **Security Adversary** | Critical | **Macro / Preprocessor / Elaborator Proof Smuggling:** Một bộ quét từ vựng đơn thuần giống `lexer.py` có thể bị AI qua mặt bằng cách giấu `sorry`/`admit`/`assume` sau macro C (`#define`), macro/elaborator của Lean 4, hoặc tắt kiểm tra tháo vòng lặp của BMC. | **Accepted → Mitigated in Phase 01 & 03:** Áp dụng kiến trúc Anti-Cheat 2 lớp: Lớp 1 quét từ vựng nhanh; Lớp 2 hậu kiểm tiên đề trực tiếp từ kernel (`lean --trust=0` `#print axioms` chỉ nhận 3 tiên đề chuẩn, cấm `sorryAx`), quét đầu ra sau tiền xử lý `clang -E` cho C/C++, và ép bật `--unwinding-assertions` cho CBMC/ESBMC. |
| RT-02 | **Security Adversary** | Critical | **Vacuous Precondition Trap (`requires false`):** AI hoặc dev có thể vô tình viết tiền điều kiện mâu thuẫn (`index < 0 && index > 5`), khiến mọi hậu điều kiện `ensures` đều đúng một cách tầm thường về mặt logic (`false -> P`). | **Accepted → Mitigated in Phase 01:** Bắt buộc nghĩa vụ **Non-Vacuity Witness (`witness_sat`)** chứng minh tồn tại ít nhất một đầu vào thỏa mãn `requires` trước khi cấp `V1+`. |
| RT-03 | **Security Adversary** | Major | **Malicious `build.rs` / Proc-Macro Execution trên Worker Daemon:** Nếu `cellproof-daemon` nhận gói mã nguồn do AI sinh ra và gọi thẳng `cargo kani`, một `build.rs` độc hại có thể thực thi lệnh tùy ý trên máy worker. | **Accepted → Mitigated in Phase 04:** Worker daemon từ chối cứng gói job chứa `build.rs` hoặc proc-macro ngoài danh sách trắng đã ghim hash, chạy trong thư mục tạm cô lập tắt mạng (`--offline`) với quyền tối thiểu. |
| RT-04 | **Assumption Destroyer** | Major | **Ảo tưởng chứng minh tự động 100% cho C++ và Python bất kỳ:** Code thực tế có thể nhảy ra khỏi tập con quyết định được (aliasing, C++ exceptions, dynamic Python, inline asm). | **Accepted → Mitigated in Phase 03 & 05 (theo thống nhất với chủ dự án):** Cài đặt `subset_gate` phân tách rạch ròi `InSubset` và `OutOfSubset`. Với `OutOfSubset`, từ chối `AutoVerified`, bắt buộc dev nộp hàm chứng minh toán học viết tay (`.manual.lean` / Verus) kèm bảng `residual_assumptions`, và chỉ cấp nhãn `PartialVerified` với tỷ lệ nghĩa vụ `<100%`. |
| RT-05 | **Failure Mode Analyst** | Major | **Phình kích thước ELF vượt trần `PKG_MAX = 2 MiB` và gãy chữ ký `ADR-0004`:** Nhúng toàn bộ cây chứng minh Lean/SMT vào ELF sẽ vượt trần 2 MiB của `pkg install` (`scripts/cellos-pkg-build.py:39`). | **Accepted → Mitigated in Phase 01 & 02:** Tách file chứng chỉ đầy đủ ra `*.proof.json` bên ngoài; trong ELF chỉ nhúng tùy chọn section `.note.cellproof` đúng **64 byte** trước bước ký `cellos-sign`. |
| RT-06 | **Failure Mode Analyst** | Minor | **Hiệu ứng cánh bướm của SMT Solver (Z3/Bitwuzla flake & OOM):** Đổi tên biến có thể làm Z3 treo hoặc ngốn hết RAM CI. | **Accepted → Mitigated in Phase 01 & 04:** Ghim cứng `smt.random_seed=42`, đặt deadline `timeout_ms` và giới hạn bộ nhớ cho từng nghĩa vụ; timeout trả về mã `Timeout` tường minh, không âm thầm bỏ qua. |
| RT-07 | **Dependency Trap Hunter** | Critical | **Va chạm với ABI đóng băng (Law 1) và khóa `CELL-CONTRACT-0024` / `X86_CANDIDATE_RECIPE_SHA256`:** Sửa `libs/abi`, `kernel/src/cell/cspace.rs` hay `scripts/assemble-x86-image.py` sẽ làm gãy cổng ký và khóa kiến trúc hiện hành. | **Accepted → Mitigated across Phases 01–06:** Toàn bộ giao thức mới đặt trong `libs/wire/src/verify.rs` (miễn Law 1); mô hình `cspace` ở Pha 2 trích xuất sang harness đọc-chỉ `tools/proofs/rust-core/` (0 byte diff trên `kernel/` và `assemble-x86-image.py`). |
| RT-08 | **Dependency Trap Hunter** | Minor | **Gãy bài test kiểm phủ trang `man` của `cellbox`:** Thêm lệnh builtin `verify` vào `cellbox` mà quên thêm trang hướng dẫn sẽ làm fail unit test ép phủ toàn bộ `BUILTINS` trong `man.rs`. | **Accepted → Mitigated in Phase 05:** Đưa cập nhật `cells/tools/cellbox/src/man.rs` vào bước bắt buộc và tiêu chí nghiệm thu của Pha 5. |

---

## 2. Codebase Fact & Contract Verification Pass

### Verification Results
`Claims checked: 18 | Verified: 18 | Failed: 0 | Unverified: 0`  
`Tier: Full (6 phases)`  
`Consistency: OK`

Các bằng chứng mã nguồn chủ chốt đã đối chiếu trực tiếp:
1. `docs/code-standards.md:40-41` — Xác nhận `libs/abi/` & `libs/types/` thuộc phạm vi Law 1, còn `libs/wire/` được phép mở rộng không cần CP1/CP2 (`VERIFIED`).
2. `.agents/cell-contract-0024-locks.md:1-92` — Xác nhận khóa `CELL-CONTRACT-0024` bảo vệ `kernel/src/cell/cspace.rs` và các plan cũ; kế hoạch CellProof không sửa file bị khóa (`VERIFIED`).
3. `scripts/cellos_sign/lexer.py:86-120` — Xác nhận hàm `strip_noncode(text)` đã có sẵn và bảo toàn số dòng (`VERIFIED`).
4. `scripts/cellos_sign/allowlist.py:37-118` — Xác nhận `Entry` và 6 lớp `CLASSES` (`driver-mmio`, `c-ffi`, `legacy-raw-ptr`, `hypervisor`, `test-harness`, `test-violation`) trong `scripts/unsafe-allowlist.toml` (`VERIFIED`).
5. `scripts/cellos_sign/signing.py:66-99` — Xác nhận `X86_CANDIDATE_RECIPE_SHA256` ghim cứng hash của `scripts/assemble-x86-image.py` (`VERIFIED`).
6. `scripts/cellos-pkg-build.py:39-63` — Xác nhận `PKG_MAX = 2 * 1024 * 1024` và cấu hình target `x86_64-unknown-none` (`e_machine = 62`, `-C relocation-model=pic`) (`VERIFIED`).
7. `cells/apps/hypha/tools/fs/src/workspace.rs:15-70` — Xác nhận `WORKSPACE_ROOT = "/data/hypha"` và hàm `confine(path)` thuần từ vựng (`VERIFIED`).
8. `cells/runtimes/python/Cargo.toml:33-53` — Xác nhận runtime Python của Cellos nhúng `monty = "=1.7.0-beta.1"` và target x86_64 tắt SSE (`VERIFIED`).
9. `libs/zig-syscall/build.zig` & `src/{manifest,syscall}.zig` — Xác nhận binding Zig cho Cellos đã tồn tại (`VERIFIED`).
10. `docs/decisions/0034-hosted-cxx-runtime-profile.md:48-52` — Xác nhận quy tắc biên FFI `noexcept` và cấm float/vector qua ABI Rust↔C++ của `cpp-hosted` (`VERIFIED`).
11. `cells/tools/cellbox/src/commands.rs:6-40` & `.agents/TODO.md:97` — Xác nhận danh mục builtin của `cellbox` và ràng buộc test phủ `man.rs` (`VERIFIED`).
12. `cells/apps/haily-agent/src/main.rs:48-115` & `libs/agent-proto/src/lib.rs:19-62` — Xác nhận kiến trúc spawn tool cells (`/bin/hypha-tool-*`) và `HailyClusterCoordinator` (`VERIFIED`).

---

## 3. Confirmed Owner Decisions

1. **Thứ tự ưu tiên các pha:** Chọn làm trước phần mang lại lợi ích cao nhất (Pha 1 Anti-Cheat + Receipt Core → Pha 2 Chứng minh Rust Core của chính Cellos & gắn cổng `cellos-sign` → Pha 3 Tập con 5 ngôn ngữ + Manual Proof Fallback → Pha 4 C2C Worker → Pha 5 `cellbox verify` + `Spec-Guard` cho AI → Pha 6 Kiểm chứng mã máy ELF x86-64 `V4` & Smoke E2E).
2. **Xử lý code ngoài tập con kiểm chứng tự động:** Cưỡng chế tập con nghiêm ngặt cho kiểm chứng tự động; khi dev viết code vượt ngoài tập con tự động, bắt buộc dev tự viết hàm toán học chứng minh (Lean 4 / Verus) kèm danh sách giả định biên để Cellos duyệt dưới trạng thái `PartialVerified` (`<100%`), không tuyên bố khống verify 100%.
