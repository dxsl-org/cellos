---
phase: 2
title: "Credit-Bounded Streaming (more/continues), oneway, and upgrade Bulk Handoff"
status: completed
priority: P1
effort: "8h"
dependencies: [1]
tier: thinking
---

# Phase 02: Credit-Bounded Streaming (`more`/`continues`), `oneway`, and `upgrade` Bulk Handoff

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Đưa 3 cơ chế điều khiển luồng của Varlink (`oneway`, `more`/`continues`, `upgrade`) vào C2C theo kỷ luật **Bounded, Multiplexed & Memory-Safe** của Cellos: dùng `PendingCall::submit` với pre-handler ack cho `oneway`, đóng gói 1-operation-1-reply kèm `StreamTail<E>` cho `more`/`continues`, và dùng **`LocalPipe` do caller cấp phát kèm trailer toàn vẹn CRC32** cho `upgrade`.

## Requirements

- **Functional:**
  - **Bounded `oneway` (`CallMode::Oneway` — cấm `sys_try_send` và raw `post`):**
    - Không dùng `sys_try_send` (vì rớt gói khi service không đỗ ở `Recv`, `Spec 20 §2.6`) và không dùng raw `post` (vì mất `CallerIdentity` vào `on_unattributed` khi tiến trình ngắn hạn như `oneshot` thoát sớm, đồng thời xâm phạm 8 slot dự phòng).
    - Client gửi qua `LocalEndpoint::submit` (`PendingCall::submit`, giữ `PEER_QUEUE_HEADROOM = 8`) vào vòng thu hồi 8-slot `OnewayReaper` (dọn non-blocking bằng `try_take` mỗi lần gửi; nếu đầy 8 slot trả `Refused(Refusal::Busy)`). Phía `ContractServerDispatcher`, ngay khi kiểm tra hợp lệ `C2cMethodHeader` của method `Oneway`, lập tức trả lời ack rỗng `request.reply(&[])` **trước khi chạy thân hàm handler** để caller không bao giờ bị chặn bởi tác vụ nghiệp vụ.
  - **Credit-Bounded Server-Streaming (`more` / `continues`, 1-Operation-1-Reply):**
    - Khung trong `libs/wire/src/c2c_stream.rs`: `StreamOpen { initial_credit: u16 (1..=8), request }`, `StreamPull { stream_id: u64, credit: u16 (1..=8) }`, `StreamCancel { stream_id: u64 }`, và `StreamChunk<T, E> { stream_id: u64, seq: u32, items: Vec<T>, tail: StreamTail<E> }` với `StreamTail<E> = Continues | Done | AppErr(E) | StreamErr(StreamError)` (không làm mất các phần tử hợp lệ đứng trước lỗi giữa lô!).
    - Mỗi `StreamOpen` / `StreamPull` hoàn tất 1-1 qua **đúng một `IpcReply`** (gói tối đa `credit` phần tử vừa trần `3_712 B`, tuyệt đối không bắn `post()` ngoài luồng).
    - `BoundedStreamTable` (`libs/ostd/src/c2c_stream.rs`): cố định `MAX_STREAMS_PER_SERVICE = 16`, `MAX_STREAMS_PER_CALLER = 4`; chỉ dùng `WatchPolicy::OnRequest` như cơ chế thu hồi nhanh tùy chọn (tuyệt đối **không dùng `WatchPolicy::Every`** vì kernel chỉ cấp `OWNER_WATCH` cho 4 dịch vụ hệ thống `VFS/NET/COMPOSITOR/XE_GPU`), lấy **`lease_ticks` + kiểm tra `(caller.cell_id, caller.generation)` + nonce 32-bit** làm bảo chứng thu hồi chính.
    - `C2cStreamReader`: theo dõi `Active | Closed` (đóng ngay khi gặp `Done`, `AppErr`, `StreamErr`, `Refused`, `Uncertain`); khi `Drop` ở trạng thái `Active`, gửi `StreamCancel` qua `service_call_bounded(..., /*timeout_ticks=*/ 5)` (tối đa 50 ms, không bao giờ làm treo `Ctrl-C` hay `| take N`).
  - **`upgrade` Control-to-Bulk Handoff (`CallMode::BulkUpgrade` — Caller-Allocated `LocalPipe`):**
    - Loại bỏ `LocalGrantRing` khỏi API dịch vụ tổng quát (tránh lỗi UAF khi cấp lại frame vật lý trong Tier-1 SAS tại `ring_channel.rs:29-33` và do `CallerIdentity` không mang bit phân biệt Tier-2).
    - **Caller-Allocated `LocalPipe`:** Caller gọi `sys_pipe_create` (hạn ngạch `Account::Memory` tính vào **Caller**, không bao giờ làm cạn RAM của Provider!), gọi `sys_pipe_share(peer_end, endpoint.tid())` rồi **đóng ngay bản sao `peer_end` cục bộ** (`sys_pipe_close(peer_end)` để đảm bảo đếm ref `1` cho EOF/`BrokenPipe`), bọc đầu còn lại trong guard RAII và gửi `peer_end` trong `UpgradeHandshake`.
    - Provider quản lý `BoundedUpgradeTable` (`MAX_UPGRADES_PER_CALLER = 2`, `MAX_UPGRADES_PER_SERVICE = 8`, từ chối mọi `PipeHandle` đang trùng trong bảng hoạt động, kiểm tra bit chiều `peer_end.0 & 1`), bơm dữ liệu theo lát cắt ngắn non-blocking trong `on_idle`/`on_turn` kèm `keepalive`, và đóng ngay khi hết `lease_ticks`.
    - **Trailer toàn vẹn chống EOF giả:** Luồng byte trên `LocalPipe` đóng khung `[chunk_len: u32 > 0, bytes...]*` kết thúc bằng sentinel `[0u32, status: u8, total_bytes: u64, crc32: u32]`. Mọi EOF thô (`Ok(0)`) trước khi thấy sentinel `0u32` (do provider crash/hot-swap giữa chừng) bắt buộc phân loại thành `CallOutcome::Uncertain(ProviderReplaced | ProviderFailed)`!
    - **`FramedBulkStream`:** Nhánh tường minh cho biên từ xa / Tier-3 VM dùng luồng chunk có tín dụng ≤ `3_584 B`, không bao giờ tuần tự hóa `PipeHandle` qua mạng hay VM.
- **Non-functional:** Tuân thủ Law 2 (Owned buffers); `#![deny(unsafe_code)]` trên toàn bộ mô-đun mới.

## Architecture

```mermaid
sequenceDiagram
    participant C as Caller Cell
    participant P as Provider Cell
    Note over C,P: 1) Credit-Bounded 1-Op-1-Reply Stream + StreamTail
    C->>P: StreamOpen(credit=4, params)
    P-->>C: IpcReply(stream_id, seq=0, items=[0..3], tail=Continues)
    C->>P: StreamPull(stream_id, credit=4)
    P-->>C: IpcReply(stream_id, seq=4, items=[4,5], tail=Done)
    Note over C,P: 2) Caller-Allocated LocalPipe Upgrade + Sentinel Trailer
    C->>C: sys_pipe_create + sys_pipe_share(peer_end, P) + close(peer_end)
    C->>P: UpgradeHandshake(peer_end, max_bytes)
    P-->>C: IpcReply(BulkAccepted)
    P-->>C: [len, bytes]* + [0u32, status, total_bytes, crc32]
```

## Assumptions

- **Claim:** `ostd::ipc::service_call_bounded` đã có sẵn trong `libs/ostd/src/ipc.rs` nhận `timeout_ticks` giới hạn cứng thời gian chờ hủy.
  **Confidence:** high
  **How to verify:** Kiểm tra `libs/ostd/src/ipc.rs` với `cargo test -p ostd`.

## Related Files

- Create: `libs/wire/src/c2c_stream.rs`
- Create: `libs/wire/src/c2c_upgrade.rs`
- Modify: `libs/wire/src/lib.rs`
- Create: `libs/ostd/src/c2c_stream.rs`
- Create: `libs/ostd/src/c2c_upgrade.rs`
- Modify: `libs/ostd/src/c2c_contract.rs`
- Modify: `libs/ostd/src/lib.rs`

## Implementation Steps

1. Cài đặt `OnewayReaper` (8 slot) và nhánh pre-handler dispatch ack cho `CallMode::Oneway` trong `libs/ostd/src/c2c_contract.rs` (kèm hàm `flush_bounded` cho tiến trình ngắn hạn).
2. Cài đặt `StreamOpen`, `StreamPull`, `StreamCancel`, `StreamChunk<T, E>`, `StreamTail<E>` trong `libs/wire/src/c2c_stream.rs` (trần khung `3_712 B`).
3. Cài đặt `BoundedStreamTable` (`WatchPolicy::OnRequest` + `lease_ticks` + kiểm tra `(cell_id, generation)`) và `C2cStreamReader` (50 ms bounded cancel-on-drop) trong `libs/ostd/src/c2c_stream.rs`.
4. Cài đặt hợp đồng `UpgradeHandshake`, bộ đóng/mở khung `[chunk_len, bytes]* + sentinel CRC32` trong `libs/wire/src/c2c_upgrade.rs`, cùng `CallerPipeUpgrade` + `BoundedUpgradeTable` trong `libs/ostd/src/c2c_upgrade.rs`.
5. Viết unit tests: (a) `Oneway` đầy 8 slot trả `Refused::Busy` và không rớt unattributed, (b) `StreamTail::AppErr` giữa lô vẫn giữ nguyên các item đứng trước, (c) `BoundedStreamTable` hoạt động đúng trên dịch vụ không có `OWNER_WATCH` và thu hồi qua `lease_ticks`, (d) `LocalPipe` đứt ngang trước sentinel `0u32` báo `Uncertain` thay vì EOF giả, và từ chối trùng `PipeHandle`.

## Success Criteria

- [x] `cargo test --locked -p wire -p ostd` và `cargo check --locked -p wire -p ostd --target x86_64-unknown-none` PASS 100%.
- [x] Dịch vụ bình thường không có `OWNER_WATCH` phục vụ 100% stream/upgrade ổn định, thu hồi sạch slot khi hết `lease_ticks` hoặc `Drop` (≤ 50 ms).
- [x] Cắt đứt đầu ghi `LocalPipe` trước khi ghi sentinel `0u32` bị `BulkReader` phát hiện 100% là `CallOutcome::Uncertain`.

## Security Considerations

Caller tự chịu phí RAM khi gọi `sys_pipe_create`, `BoundedUpgradeTable` chặn tấn công mạo danh `PipeHandle` trùng lặp, và mọi lệnh `StreamPull`/`StreamCancel` đều đối chiếu cứng `(caller.cell_id, caller.generation)` do kernel chứng thực.

## Risk Notes

- Khi caller bị dừng bởi `Ctrl-Z` (`TaskState::Stopped`), `lease_ticks` của `BoundedStreamTable` và `BoundedUpgradeTable` giải phóng tài nguyên phía provider đúng hạn để không một phiên treo nào ghim cứng dịch vụ dùng chung.

## Deviation Log

None.
