---
phase: 4
title: "C2C Verification Wire Protocol and Remote/Host Worker Daemon"
status: completed
priority: P1
effort: "7h"
dependencies: [1, 3]
tier: medium
---

# Phase 04: C2C Verification Wire Protocol and Remote/Host Worker Daemon

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Định nghĩa hợp đồng thông điệp kiểm chứng định kiểu trong `libs/wire/src/verify.rs` (không chạm `libs/abi/` đóng băng) và xây dựng **CellProof Worker Daemon** chạy trên Host / Remote Intel x86-64 Node (hoặc Tier-3 Linux VM). Nhờ đó, một Cellos CLI node siêu nhẹ vẫn có thể gửi tác vụ kiểm chứng 5 ngôn ngữ qua C2C/transport bridge và nhận về kết quả cấu trúc hóa tức thì mà không phải nhồi hàng chục GB RAM của Z3/LLVM/Lean 4 vào trong kernel hay image cơ sở.

## Requirements

- **Functional:**
  - Thiết kế module `no_std` `libs/wire/src/verify.rs` tuân thủ triết lý hợp đồng thao tác của `Spec 25` (correlation ID, deadline `timeout_ms`, cancellation, giới hạn kích thước khung, trạng thái lỗi minh bạch không tự động replay ngầm):
    - `VerifyLanguage`: `Rust | C | Cpp | Zig | Python | Lean4Manual`
    - `VerifyTargetTier`: `L2Bmc | L3Contract | L4Foundational | V4BinaryX86`
    - `VerifyJobRequest`: mang `job_id`, `language`, `target_tier`, `spec_sha256`, `source_bundle_digest`, cờ `allow_partial_manual`, và payload tar/deflate giới hạn kích thước (≤ 2 MiB qua chunk/grant).
    - `VerifyJobReply` & `ObligationStatusRecord`: trả về trạng thái tường minh `Proved | PartialVerified | Counterexample | SubsetRefused | AntiCheatBlocked | VacuousSpec | Timeout | ToolUnavailable`, kèm danh sách biến phản ví dụ định kiểu và `ProofReceiptSummary`.
  - Xây dựng daemon `tools/cellproof-daemon/` trên host/worker Intel x86-64: lắng nghe yêu cầu `VerifyJobRequest` (qua TCP/relay dev bridge hoặc thư mục mount/SFTP queue cho QEMU không mạng), giải nén trong sandbox tạm thời không có quyền mạng (`unshare`/`bwrap` trên Linux host khi khả dụng), điều phối `scripts/cellproof` từ Pha 1–3, và trả về `VerifyJobReply` đã ký bằng khóa worker.
  - Tích hợp `TaskKind::FormalVerify` vào bộ điều phối cluster của `cells/apps/haily-agent/src/cluster.rs` để định tuyến job kiểm chứng tới Worker Node có năng lực (`NodeRole::Worker`).
- **Non-functional:** `libs/wire` phải tiếp tục build sạch ở chế độ `#![no_std]` cho cả host test (`x86_64-unknown-linux-gnu`) lẫn bare-metal target (`x86_64-unknown-none`).

## Architecture

```mermaid
flowchart LR
    CELL["Cellos Node (cellbox / hypha / haily-agent)"]
    WIRE["libs/wire::verify<br/>Typed C2C Request/Reply + Deadline"]
    DAEMON["cellproof-daemon<br/>(Host / Remote Intel Worker / Tier-3 VM)"]
    SOLVERS["Sandboxed Solvers<br/>Kani · Verus · ESBMC · CN · Zean · CrossHair · Lean 4"]

    CELL -->|"VerifyJobRequest (<=2 MiB)"| WIRE
    WIRE -->|"TCP / C2C Dev Bridge"| DAEMON
    DAEMON -->|"Isolated tmpdir + timeout"| SOLVERS
    SOLVERS -->|"Typed Obligation Records + Receipt"| DAEMON
    DAEMON -->|"Signed VerifyJobReply"| CELL
```

## Assumptions

- **Claim:** `libs/wire` hiện dùng `serde`/`postcard` hoặc bộ mã hóa byte cố định tự viết mà không phụ thuộc `std` (`libs/wire/src/lib.rs`).
  **Confidence:** high
  **How to verify:** Kiểm tra `libs/wire/Cargo.toml` và chạy `cargo test -p wire` + `cargo check -p wire --target x86_64-unknown-none`.

## Related Files

- Create: `libs/wire/src/verify.rs`
- Modify: `libs/wire/src/lib.rs`
- Create: `tools/cellproof-daemon/server.py`
- Create: `tools/cellproof-daemon/protocol.py`
- Create: `tools/cellproof-daemon/test_daemon.py`
- Modify: `cells/apps/haily-agent/src/cluster.rs`
- Modify: `cells/apps/haily-agent/src/dto.rs`

## Implementation Steps

1. Cài đặt `libs/wire/src/verify.rs` với bộ encode/decode nhị phân little-endian có kiểm tra giới hạn kích thước nghiêm ngặt (không cấp phát không chặn từ chiều dài chưa xác thực trên wire) cùng bộ unit test round-trip và fuzz biên dữ liệu hỏng.
2. Viết `tools/cellproof-daemon/protocol.py` khớp từng byte với `libs/wire/src/verify.rs` (kèm test kiểm tra chéo vector nhị phân giữa Rust `libs/wire` và Python `protocol.py`).
3. Viết `tools/cellproof-daemon/server.py`: quản lý hàng đợi job hữu hạn (`max_concurrent_jobs`), thực thi `cellproof` trong workspace tạm cô lập với deadline cứng, hỗ trợ lệnh hủy job (`CancelVerifyJob`), và ký biên nhận kết quả.
4. Cập nhật `cells/apps/haily-agent/src/{cluster.rs,dto.rs}` để nhận diện tác vụ kiểm chứng toán học và chọn Worker Node phù hợp theo trọng số tải.

## Success Criteria

- [x] `cargo test -p wire` và `cargo check -p wire --target x86_64-unknown-none` PASS 100%, khớp byte-for-byte với `pytest tools/cellproof-daemon/test_daemon.py`.
- [x] Gửi job quá hạn `timeout_ms` hoặc payload vượt trần 2 MiB bị daemon từ chối/cắt đúng hạn, không treo worker và trả về đúng mã `Timeout` / `PayloadTooLarge`.
- [x] Không sửa bất kỳ file nào trong `libs/abi/` hoặc `libs/types/`.

## Security Considerations

Worker daemon nhận mã nguồn do AI sinh ra để đưa vào trình biên dịch/bộ giải (vốn có thể chạy `build.rs` hoặc proc-macro!). Vì vậy daemon **bắt buộc từ chối mọi `Cargo.toml` có `build.rs` tùy ý chưa duyệt**, chạy trình biên dịch/solver với quyền user thấp nhất, tắt mạng (`--offline`) và xóa sạch thư mục tạm sau mỗi job.

## Risk Notes

- Khi chạy QEMU ở chế độ không bật mạng user-net, đường TCP tới host không khả dụng; daemon hỗ trợ thêm chế độ `--transport virtio-dir` / stage file để test offline vẫn hoạt động đồng nhất.

## Deviation Log

- **Completion (2026-12-25):** Implemented offline `--transport {tcp,virtio-dir,both}` + `--watch-dir DIR` (`process_watch_dir_once` / `serve_watch_dir`) and signed HMAC `worker_sig_tag` on oversized `PayloadTooLarge` TCP replies in `tools/cellproof-daemon/server.py`; wired `VerifyReportDto` into `cells/apps/haily-agent/src/dto.rs` and added offline queue/security tests in `tools/cellproof-daemon/test_daemon.py`.
