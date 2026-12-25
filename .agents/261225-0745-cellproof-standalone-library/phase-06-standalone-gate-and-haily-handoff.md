---
phase: 6
title: "Out-of-Tree Standalone CI Gate, Repository Split & Haily Integration Blueprint"
status: planned
priority: P1
effort: "6h"
dependencies: [1, 2, 3, 4, 5]
tier: thinking
---

# Phase 06: Out-of-Tree Standalone CI Gate, Repository Split & Haily Integration Blueprint

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Khóa chặt tính độc lập của `cellproof/` bằng một **cổng CI out-of-tree** (học theo đúng chuẩn `scripts/check-viui-standalone.sh` trong [viui-standalone Phase 05](../261209-2003-viui-standalone/phase-05-standalone-gate.md)), hoàn tất tài liệu & quy trình tách repo độc lập, và chốt **Bản thiết kế tích hợp Haily (`D:\haily`)** sẵn sàng triển khai ngay sau khi CellProof tách thành công.

## Requirements

- **Functional:**
  - **`scripts/check-cellproof-standalone.sh` & CI Job `cellproof-standalone`:**
    1. Chấp nhận `[work-dir]`, chuẩn hóa đường dẫn tuyệt đối, từ chối `.`, đường dẫn nằm bên trong repo Cellos, hoặc thư mục lạ không rỗng (chỉ ghi đè nếu có file đánh dấu `.cellproof-standalone-work`).
    2. Sao chép duy nhất `cellproof/` (`Cargo.toml`, `Cargo.lock`, `crates/{cellproof-core,cellproof-engine,cellproof-cli}`, `lean/cellproof-x86`, `skills/`, `LICENSE-APACHE`, `LICENSE-MIT`, `README.md`) sang thư mục tạm ngoài repo.
    3. Xóa sạch `RUSTFLAGS`, `CARGO_BUILD_TARGET`, và các biến `CARGO_TARGET_*` bare-metal của Cellos.
    4. Chạy `cargo metadata --no-deps --format-version 1` khẳng định 100% `manifest_path` của các package nằm gọn trong thư mục copy (bắt chết mọi đường dẫn lọt về `libs/wire`, `libs/abi`, `libs/types`).
    5. Chạy lần lượt:
       - `cargo test --workspace --locked` và `cargo test --workspace --all-features --locked` (bao gồm `--features mcp` của `cellproof-cli` và `receipt-json`/`signing` của `cellproof-core`)
       - `cargo clippy --workspace --all-targets --all-features -- -D warnings`
       - `cargo check -p cellproof-core --no-default-features --target x86_64-unknown-none` và `cargo check -p cellproof-core --all-features --target x86_64-unknown-none`
       - `cargo check --workspace --all-features --target x86_64-pc-windows-gnu` và `--target aarch64-apple-darwin` (sạch 100% vì không kéo OS `keyring` C/DBus bindings)
       - `cargo deny check licenses`
  - **Tài liệu & Licensing:**
    - `cellproof/README.md`: Trình bày kiến trúc 3 tầng, bảng tương thích 6 ngôn ngữ & 3 nhóm consumer (Cellos / Haily nhúng trực tiếp không qua MCP; External AI Agents theo mô hình CLI-First + Independent Harness/Git Gates + optional host-pinned `--features mcp`), hướng dẫn cài đặt 3 tầng tăng dần (Tầng 0: 0 MB built-in → Tầng 1: Z3/CrossHair → Tầng 2: WSL/Docker `cellproof-toolchains`), và nghĩa vụ giấy phép `Apache-2.0 OR MIT`.
    - `LICENSE-APACHE` và `LICENSE-MIT` đầy đủ trong `cellproof/` và mỗi crate con.
  - **Quy trình tách repo độc lập (`git subtree split`):**
    - Ghi rõ các lệnh tách `git subtree split --prefix=cellproof -b cellproof-standalone` sang repo riêng (ví dụ `dxsl-org/cellproof`) và cách Cellos chuyển dependency từ `path = "../../cellproof/..."` sang git tag / crates.io version.
  - **Bản thiết kế tích hợp Haily (`D:\haily` — triển khai ở kế hoạch riêng trên repo Haily sau khi tách):**
    - Mô tả chính xác từng điểm đấu nối vào `D:\haily` để không phải thiết kế lại.

## Haily (`D:\haily`) Integration Blueprint (Ready-to-Execute Contract)

Sau khi `cellproof` được tách thành repo độc lập, kế hoạch tích hợp phía Haily gồm 4 điểm đấu nối gọn sạch:

1. **Dependencies (`D:\haily\Cargo.toml`):**
   - Thêm `cellproof-core` và `cellproof-engine` vào `haily-tools` và `haily-core`.
   - Không có C/C++ FFI link tĩnh nên toàn bộ `scripts/cargo-ecore.ps1`, `scripts/check-macos.sh` (`zig cc`), và `scripts/build.ps1 -Bundle` (NSIS/DMG) tiếp tục xanh mà không thêm DLL/dylib nào.
2. **Spec-Guard ở tầng Dispatch (`crates/haily-core/src/tool_call/gates.rs` & `experiment/lock.rs`):**
   - Khóa tự động `<project>/.agents/specs/**` và `<project>/.agents/specs/spec.lock` trong **mọi chế độ approval** (kể cả `auto`).
   - Chặn trực tiếp các tool ghi (`fs_write`, `fs_edit`, `fs_edit_lines`, `fs_patch`, `fs_delete`, `code_run_apply`) chạm vào `.agents/specs/**`.
   - Với `shell_exec` (`CheckpointScope::Tree`), tái sử dụng cơ chế hậu kiểm `LockSet::violations` trên shadow-git checkpoint: nếu lệnh shell lén sửa `.agents/specs/**`, Haily tự động **revert** và báo vi phạm `SpecGuardViolation`.
   - Bổ sung tool `spec_pin` (`ApprovalHint { is_commit: true }`) hiển thị nội dung đặc tả kèm **ví dụ biên sinh từ `cellproof-engine` (`explain-spec`)** trên `ApprovalQueue` để chủ nhân duyệt và khóa `spec.lock`.
3. **Monty `code_run` Pre-Apply Semantic Gate (`crates/haily-tools/src/exec/code_run.rs`):**
   - Bổ sung tùy chọn `verify_spec: "<spec>"` trên `code_run`: trước khi `code_run_apply` ghi tập file `Overlay` (`≤ 200 files / 8 MiB`) xuống đĩa, chạy `cellproof-core` (`< 1 ms`: Anti-Cheat + Monty subset + AST Vacuity) và `CrossHairMontyAdapter` (khi có Z3/CrossHair) để chứng minh script không chia 0 / không ngoại lệ / bảo toàn bất biến dữ liệu.
4. **Tool `proof_verify`, `ShellEnvironment` Routing & `/goal` Gate:**
   - Đăng ký tool `proof_verify` (`RiskTier::Read`, `untrusted_output: false` cho structured JSON, chạy bất đồng bộ qua `JobManager` khi solver nặng).
   - Cài đặt `HailyEnvRunner` thực thi `cellproof_engine::runner::CommandRunner`, tự động định tuyến theo `ShellEnvironment` của thư mục dự án (`host` → `wsl:<distro>` → `container:<image>`).
   - Khi hội thoại có `/goal` yêu cầu kiểm chứng toán học, `goal_check` (`crates/haily-core/src/agent/goal.rs`) bắt buộc gọi `cellproof_engine::freshness::verify_receipt_freshness` xác nhận mọi `ProofReceipt` đều khớp SHA-256 trên đĩa (`Proved` hoặc `PartialVerified` đã được chủ nhân duyệt) trước khi cho phép đóng mục tiêu; nếu solver trả về `Counterexample`, bơm thẳng phản ví dụ vào vòng lặp Step Engine (CEGIS).

## Related Files

- Create: `scripts/check-cellproof-standalone.sh`
- Create: `cellproof/README.md`
- Create: `cellproof/crates/{cellproof-core,cellproof-engine,cellproof-cli}/{LICENSE-APACHE,LICENSE-MIT}`
- Modify: `.github/workflows/ci.yml` (thêm job `cellproof-standalone`)
- Modify: `docs/guides/cellproof-verifiable-subsets.md` (cập nhật đường dẫn sang workspace 3 tầng + TypeScript pure subset)

## Implementation Steps

1. Viết `scripts/check-cellproof-standalone.sh` theo đúng mẫu an toàn work-dir của `scripts/check-viui-standalone.sh`.
2. Bổ sung đầy đủ `LICENSE-APACHE`, `LICENSE-MIT`, `cellproof/README.md`, và kiểm tra `cargo deny`.
3. Thêm CI job `cellproof-standalone` vào `.github/workflows/ci.yml`.
4. Chạy `scripts/check-cellproof-standalone.sh /tmp/cellproof-standalone-check` và thực hiện negative test: cố tình chèn 1 path dep trỏ về `../../libs/wire` để xác nhận script bắt lỗi và fail đúng kỳ vọng.
5. Kiểm tra cuối cùng toàn bộ bộ test Cellos (`wire`, `app-cellbox`, `hypha-tool-spec`, `pytest scripts/tests/test_cellproof_*.py`) trước khi đánh dấu sẵn sàng `git subtree split` và mở plan tích hợp phía Haily.

## Verification & Success Criteria

- [ ] `scripts/check-cellproof-standalone.sh /tmp/cellproof-standalone-check` PASS 100% cục bộ và trên CI.
- [ ] Negative test (chèn path dep ngoài thư mục copy, hoặc truyền `.` / thư mục bên trong repo) đều bị script từ chối với exit code khác 0.
- [ ] Tất cả các target `x86_64-unknown-linux-gnu`, `x86_64-unknown-none` (`cellproof-core`), `x86_64-pc-windows-gnu`, và `aarch64-apple-darwin` build/check sạch 0 cảnh báo.
- [ ] Toàn bộ bộ test hồi quy Cellos vẫn xanh 100%.

## Security Considerations

- Đảm bảo không mang theo bất kỳ test key hay dữ liệu riêng tư nào của Cellos vào nhánh `git subtree split` khi xuất bản repo độc lập.

## Risk Notes

- Vì đã loại bỏ phụ thuộc OS `keyring` (thay bằng khóa Ed25519 mã hóa passphrase thuần Safe Rust + tùy chọn `ssh-keygen -Y sign`), toàn bộ `cargo check --workspace --all-features --target x86_64-pc-windows-gnu` và `--target aarch64-apple-darwin` trên Linux CI không còn vướng binding DBus/Security.framework/Win32 C nào. Nếu vẫn cần kiểm chứng link thực tế, chạy thêm runner `windows-latest`/`macos-latest` trên CI.

## Deviation Log

None.
