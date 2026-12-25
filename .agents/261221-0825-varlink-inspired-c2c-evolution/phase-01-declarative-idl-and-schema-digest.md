---
phase: 1
title: "Declarative C2C Contract IDL, Schema Digest, and Typed Application Errors"
status: completed
priority: P1
effort: "7h"
dependencies: []
tier: thinking
---

# Phase 01: Declarative C2C Contract IDL, Schema Digest, and Typed Application Errors

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Xây dựng nguồn định nghĩa hợp đồng C2C duy nhất (`c2c_interface!` macro + bộ mô tả tĩnh `InterfaceDescriptor` trong `libs/wire`) để xóa bỏ rủi ro gán Byte-0 thủ công, tính `SCHEMA_DIGEST` tất định lúc biên dịch (phục vụ `Spec 25` `export/schema`), tách lỗi ứng dụng khỏi `CallOutcome`, chống confused-deputy qua cờ `FLAG_GUEST_PROXIED`, và tự sinh đặc tả `.varlink` không lệch code.

## Requirements

- **Functional:**
  - Bật `serde = { version = "1", default-features = false, features = ["derive", "alloc"] }` trong `libs/wire/Cargo.toml` (giữ nguyên `serde 1.0.229` đã khóa, không đổi `Cargo.lock`) để hỗ trợ `Vec<T>`/`String` trên target bare-metal `x86_64-unknown-none`.
  - Cung cấp macro `c2c_interface!` trong `libs/wire/src/c2c_schema.rs` gom `interface`, `service_id: u16`, `types`, `errors`, và `methods` (`export_id: u16`, `retry_class`, `mode: Unary | Oneway | ServerStream | BulkUpgrade`, `guest_exportable: bool`, tham số vào/ra).
  - Sinh header chuẩn tắc 16 byte `C2cMethodHeader`: `magic_ver: u8 = 0xC2`, `mode_flags: u8` (`FLAG_GUEST_PROXIED = 1 << 0`; từ chối mọi bit chưa định nghĩa), `export_id: u16`, `payload_len: u16` (`<= 4064 - 16`, cắt chính xác payload khỏi bộ đệm `Request::payload()` 4064 byte đệm 0 trước khi gọi `postcard::from_bytes`), `reserved: u16 = 0`, `schema_digest8: u64`; kèm `const` assertion chặn trùng `EXPORT_ID`.
  - Tính `const SCHEMA_DIGEST: [u8; 32]` (`const fn` SHA-256 trên chuỗi AST chuẩn tắc gồm tên interface, `service_id`, method/field/type/error/mode/retry_class) và `SCHEMA_DIGEST8: u64`.
  - Định nghĩa `DescribedCellMethod: CellMethod`, `CallerOrigin` (`NativeCell(CallerIdentity) | GuestBridge { proxy_tid: u32 }`), và `ContractServerDispatcher` trong `libs/ostd/src/c2c_contract.rs`:
    - Nếu `FLAG_GUEST_PROXIED` bật: chỉ chấp nhận khi người gửi là live `HYPERVISOR_SERVICE_ID (14)` **và** `method.guest_exportable == true`, đồng thời chuyển thành `CallerOrigin::GuestBridge` (xóa sạch `caller.flags` đặc quyền của hypervisor).
    - Bổ sung `Incoming::has_operation(&self) -> bool` trong `libs/ostd/src/ipc/post.rs`; cấm tuyệt đối gọi `request.reply(...)` khi `!has_operation()` (chống làm bẩn raw mailbox của caller).
    - Bổ sung `LocalEndpoint::submit` (bọc `PendingCall::submit` + phân loại kết quả `try_take` qua `call_outcome::classify`) trong `libs/ostd/src/cluster_endpoint.rs` cho các caller non-blocking.
  - Sinh `&'static InterfaceDescriptor` + `render_varlink_idl(&InterfaceDescriptor) -> String` và thí điểm cho `wire::c2c_diag` (`org.cellos.c2c.diag`, `SERVICE_ID = 0x01C2 >= 0x0100`: `Ping`, `Echo`, `Notify`, `StreamSeq`, `BulkRead`) cùng descriptor cho `wire::verify`.
  - Ghi hợp đồng biên Class `C` cho `C2cMethodHeader` vào `docs/abi-boundary-records.md` và đăng ký Byte-0 `0xC2` vào `docs/specs/17-ipc-wire-contract.md` (§3 & §9); ghi nhận giao slice Pha 1–3 vào `.agents/cell-contract-0024-locks.md`.
- **Non-functional:** `#![no_std]` sạch trên `x86_64-unknown-none`, `#![deny(unsafe_code)]` trên toàn bộ mô-đun mới.

## Architecture

```mermaid
flowchart LR
    IDL["c2c_interface! Macro"] --> HDR["16B C2cMethodHeader (0xC2)<br/>export_id + payload_len + digest8"]
    IDL --> HASH["const fn SHA-256<br/>SCHEMA_DIGEST"]
    IDL --> META["InterfaceDescriptor + .varlink Emitter"]
    HDR --> DISP["ContractServerDispatcher<br/>CallerOrigin + Guest-Proxy Guard"]
    HASH --> HDR
```

## Assumptions

- **Claim:** `serde 1.0.229` trong `Cargo.lock` và `scripts/tier1-closure.generated.toml` đã chứa sẵn mã nguồn feature `"alloc"`, bật trong `libs/wire/Cargo.toml` không kéo thêm crate mới.
  **Confidence:** high
  **How to verify:** Chạy `cargo check --locked -p wire -p ostd --target x86_64-unknown-none`.

## Related Files

- Modify: `.agents/cell-contract-0024-locks.md`
- Modify: `libs/wire/Cargo.toml`
- Create: `libs/wire/src/c2c_schema.rs`
- Create: `libs/wire/src/c2c_diag.rs`
- Modify: `libs/wire/src/lib.rs`
- Modify: `libs/ostd/src/ipc/post.rs`
- Modify: `libs/ostd/src/cluster_endpoint.rs`
- Create: `libs/ostd/src/c2c_contract.rs`
- Modify: `libs/ostd/src/lib.rs`
- Modify: `docs/abi-boundary-records.md`
- Modify: `docs/specs/17-ipc-wire-contract.md`

## Implementation Steps

1. Ghi nhận bản giao slice giới hạn file trong `.agents/cell-contract-0024-locks.md` (theo xác nhận của chủ dự án), đăng ký Byte-0 `0xC2` trong `docs/specs/17-ipc-wire-contract.md`, và thêm bản ghi biên Class `C` cho `C2cMethodHeader` vào `docs/abi-boundary-records.md`.
2. Bật `serde/alloc` trong `libs/wire/Cargo.toml`; cài đặt `const fn` SHA-256, `C2cMethodHeader` (16 byte, kiểm tra `reserved == 0`, cờ hợp lệ, `payload_len <= buf.len() - 16`), AST `InterfaceDescriptor`, `render_varlink_idl` và macro `c2c_interface!` trong `libs/wire/src/c2c_schema.rs`.
3. Thêm `Incoming::has_operation` (`libs/ostd/src/ipc/post.rs`), `LocalEndpoint::submit` (`cluster_endpoint.rs`), và `DescribedCellMethod` + `ContractServerDispatcher` (`c2c_contract.rs`) với kiểm tra `FLAG_GUEST_PROXIED` → `CallerOrigin`.
4. Khai báo `libs/wire/src/c2c_diag.rs` (`SERVICE_ID = 0x01C2`) và descriptor cho `org.cellos.verify`; viết unit tests kiểm tra digest, cắt `payload_len` trên buffer 4064 B đệm 0, từ chối `FLAG_GUEST_PROXIED` giả mạo hoặc `guest_exportable == false`, và xuất `.varlink`.

## Success Criteria

- [x] `cargo test --locked -p wire -p ostd` và `cargo check --locked -p wire -p ostd --target x86_64-unknown-none` PASS 100%.
- [x] Giải mã chính xác payload nằm trong buffer `4064 B` đệm 0 nhờ `payload_len`; từ chối `reserved != 0`, bit cờ lạ, lệch `schema_digest8`, và từ chối `FLAG_GUEST_PROXIED` khi người gửi không phải live `HYPERVISOR_SERVICE_ID` hoặc `guest_exportable == false`.
- [x] `git diff libs/abi libs/types kernel Cargo.lock` rỗng 100%.

## Security Considerations

`ContractServerDispatcher` xóa hoàn toàn cờ đặc quyền (`VFS_MUTATE`, `NET_L2`) trên `CallerOrigin::GuestBridge` và không bao giờ trả raw `post()` khi `!has_operation()`, chặn đứng tấn công confused-deputy và đầu độc raw mailbox.

## Risk Notes

- Varlink JSON chỉ có kiểu số nguyên có dấu `int` (`i64`); `FieldDescriptor` giữ nguyên `ScalarType::U64` cho `postcard`, còn bộ chuyển đổi JSON ở Pha 3–4 sẽ kiểm tra biên nghiêm ngặt.

## Deviation Log

None.
