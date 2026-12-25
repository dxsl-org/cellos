---
phase: 5
title: "Cellbox Verify CLI Pipelines and Capability-Isolated AI Spec-Guard"
status: completed
priority: P1
effort: "8h"
dependencies: [2, 3, 4]
tier: thinking
---

# Phase 05: Cellbox Verify CLI Pipelines and Capability-Isolated AI Spec-Guard

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Đưa toàn bộ trải nghiệm kiểm chứng toán học lên **Cellos Terminal (`cellbox`)** và khóa chặt vòng lặp AI (`hypha` / `haily-agent`) bằng chính kiến trúc Capability của hệ điều hành: tách riêng **`hypha-tool-spec` (`Spec-Guard Cell`)** để AI viết code/proof **tuyệt đối không có quyền ghi sửa file đặc tả đã được dev chốt**, đồng thời cung cấp bộ lệnh `cellbox verify` trả về luồng bản ghi định kiểu (Typed Record Streams, không parse regex) và bộ **Agent Verification Skills** cho 5 ngôn ngữ.

## Requirements

- **Functional:**
  - **Tách quyền hệ điều hành chống AI tự sửa đề bài (`Spec-Guard`):**
    - Cập nhật `cells/apps/hypha/tools/fs/src/workspace.rs`: chặn mọi thao tác ghi/xóa/đổi tên (`write_file`, `delete`, `rename`) của `hypha-tool-fs` vào cây thư mục `/data/hypha/specs/` (chỉ cho phép `read_file` và `list`), giữ nguyên quyền đọc-ghi ở `/data/hypha/src/` và `/data/hypha/proofs/`.
    - Tạo Cell công cụ mới `cells/apps/hypha/tools/spec/` (`hypha-tool-spec`): là Cell duy nhất quản lý ghi và khóa hash `/data/hypha/specs/spec.lock`, chỉ thực thi khi nhận được xác nhận tường minh của người vận hành (`operator_confirmed = true` từ `core` sau khi hiển thị bản tóm tắt hợp đồng + ví dụ biên cho dev duyệt `y`).
  - **Lệnh CLI `verify` trong `cells/tools/cellbox` (tuân thủ `ADR-0028` D04/D05):**
    - `verify init <lang>` — tạo khung hợp đồng mẫu (`requires`/`ensures` + `witness_sat`) cho Rust/C/C++/Zig/Python.
    - `verify lock-spec <spec-path>` — băm SHA-256 và khóa đặc tả cho phiên làm việc.
    - `verify check [--tier L2|L3|L4] [--json]` — đóng gói mã nguồn + `spec.lock` gửi qua `libs/wire::verify` tới `cellproof-daemon`, trả về **Typed Record Stream** (`function`, `tier`, `status`, `proved_ratio`, `counterexample`, `time_ms`) hiển thị bảng sạch ở cuối pipeline hoặc xuất JSON chuẩn khi qua `--json`.
    - `verify receipt <proof.json>` — kiểm tra biên nhận và hiển thị rõ danh sách `residual_assumptions` nếu là `PartialVerified`.
  - **Bộ AI Verification Skills (lấy cảm hứng từ `skills/` của Rattle nhưng đa ngôn ngữ):**
    - Biên soạn prompt/skill dẫn đường chuẩn xác cho AI agent trong `docs/ai-skills/cellproof/` phủ đủ: vòng lặp tự sửa lỗi từ `CounterexampleRecord`, cách viết bất biến vòng lặp Verus/CN/Zean/Dafny, và quy trình dừng lại yêu cầu dev viết hàm chứng minh toán học khi gặp `OutOfSubset`.
- **Non-functional:** Không nhúng bất kỳ bộ giải hay trình biên dịch nặng nào vào binary `/bin/cellbox`; mức tăng kích thước `cellbox` giữ ở mức tối thiểu (chỉ thêm client serialize `libs/wire::verify` và bộ định dạng bảng).

## Architecture

```text
Dev (cellbox terminal) ──("y" approve spec)──► [hypha-tool-spec] ──(RW)──► /data/hypha/specs/spec.lock
                                                                                  │ (Read-Only)
AI Coder/Prover (hypha/haily) ──► [hypha-tool-fs] ──(RW: src/, proofs/; DENY write: specs/)
       │                                                                          │
       └──────► cellbox verify check (Typed Records, zero regex) ◄────────────────┘
```

## Assumptions

- **Claim:** `cellbox` hiện đã hỗ trợ mạng TCP outbound (qua `service-net`) trên dev image để nói chuyện với `cellproof-daemon` chạy trên host/peer node.
  **Confidence:** high
  **How to verify:** Kiểm tra cách `nc`/`ssh` trong `cells/tools/cellbox/src/` gọi `service-net` và test kết nối tới cổng host gateway trên QEMU user-net.

## Related Files

- Modify: `cells/apps/hypha/tools/fs/src/workspace.rs`
- Modify: `cells/apps/hypha/tools/fs/src/policy-tests.rs`
- Create: `cells/apps/hypha/tools/spec/Cargo.toml`
- Create: `cells/apps/hypha/tools/spec/build.rs`
- Create: `cells/apps/hypha/tools/spec/src/main.rs`
- Create: `cells/apps/hypha/tools/spec/src/lib.rs`
- Modify: `libs/agent-proto/src/lib.rs`
- Create: `cells/tools/cellbox/src/cmd_verify.rs`
- Modify: `cells/tools/cellbox/src/commands.rs`
- Modify: `cells/tools/cellbox/src/man.rs`
- Create: `docs/ai-skills/cellproof/SKILL.md`

## Implementation Steps

1. Cập nhật `cells/apps/hypha/tools/fs/src/workspace.rs`: thêm hàm `confine_for_mutation(path)` từ chối cứng `PathRefusal::ProtectedSpecNamespace` nếu đường dẫn nằm dưới `/data/hypha/specs`, giữ nguyên `confine(path)` cho thao tác chỉ đọc; bổ sung unit test âm trong `policy-tests.rs`.
2. Tạo crate `cells/apps/hypha/tools/spec` (`#![forbid(unsafe_code)]`) chỉ phục vụ `core` đã spawn nó (`tool-owner.rs`), ghi và ghim hash `/data/hypha/specs/spec.lock` khi có cờ duyệt của operator, đồng thời mở rộng `libs/agent-proto/src/lib.rs` với kiểu thông điệp kết quả kiểm chứng định kiểu (không ép AI đọc bảng ASCII).
3. Viết `cells/tools/cellbox/src/cmd_verify.rs`, đăng ký builtin `verify` vào bảng lệnh `commands.rs` và bổ sung trang hướng dẫn tương ứng trong `man.rs` (để không làm gãy test kiểm phủ `man` của `cellbox` ghi nhận ở `.agents/TODO.md:97`!).
4. Viết bộ tài liệu kỹ năng cho AI Agent tại `docs/ai-skills/cellproof/SKILL.md` (quy tắc sinh hợp đồng không rỗng, tự chữa lỗi từ phản ví dụ định kiểu, cấm tuyệt đối mẹo bypass, và giao thức chuyển giao sang hàm chứng minh viết tay của dev khi ngoài tập con).

## Success Criteria

- [x] `cargo test -p hypha-tool-fs -p hypha-tool-spec` PASS: mọi nỗ lực của AI gọi `hypha-tool-fs` để ghi đè hay xóa `/data/hypha/specs/*` đều bị từ chối với `ProtectedSpecNamespace`.
- [x] Test host của `cellbox` (bao gồm test ép phủ `man` cho mọi builtin và pipeline định kiểu `verify check --json`) PASS 100%.
- [x] Vòng lặp mô phỏng AI Agent nhận `CounterexampleRecord` định kiểu từ `verify check`, tự sửa lỗi tràn số/chỉ số mảng mà không đụng được vào `spec.lock`, và lấy được `ProofReceipt` ở lượt chạy kế tiếp.

## Security Considerations

Không cấp quyền ghi vào `/data/hypha/specs/` cho bất kỳ Cell nào ngoài `hypha-tool-spec` và shell trực tiếp của người dùng; `verify check` luôn tính lại hash của `spec.lock` trước khi gửi tới worker để phát hiện mọi sai lệch.

## Risk Notes

- `cells/tools/cellbox/src/man.rs` có bài test ép mọi lệnh builtin phải có trang `man`; khi thêm `verify`, bắt buộc cập nhật `man.rs` trong cùng một bước để không vỡ CI.

## Deviation Log

- **Completion (2026-12-25):** Fixed JSON string unescaping (`parse_pin_spec_args` with duplicate-key rejection) in `cells/apps/hypha/tools/spec/src/lib.rs`, wired `hypha-tool-spec` (`pin_spec` + anti-spoofing `stamp_operator_confirmed`) into `hypha-core` and `app-haily-agent` with zero kernel/Law-1 changes, and completed `cells/tools/cellbox/src/cmd_verify.rs` with one-step `verify check` (zero-network `/bin/cellbox` delegating TCP via `/bin/cellbox-ssh`), `V4` ELF hex + pinned `v4_spec_sha256` bundling, `*.proof.json` receipt + `residual_assumptions` inspection, and native `--records` typed pipeline producer (`typed.rs`, `native_rows.rs`).
