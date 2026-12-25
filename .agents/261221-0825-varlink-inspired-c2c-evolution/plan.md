---
title: "Varlink-Inspired C2C Evolution: Declarative IDL, Credit Streaming, Bulk Upgrade, Cellbox CLI, and Tier-3 Guest Bridge"
description: "Adopt six Varlink design strengths into Cellos C2C on Intel x86-64 while preserving postcard binary framing, multiplexed operation tokens, kernel capability attestation, and CallOutcome semantics."
status: completed
priority: P1
effort: 39h
branch: lipos-sync
tags: [feature, api, infra, critical]
blockedBy: []
blocks: []
created: 2026-12-21
---

# Varlink-Inspired C2C Evolution Plan

## Overview

Chắt lọc 6 tinh hoa thiết kế của **Varlink** đưa vào hệ sinh thái **Cell-to-Cell (C2C) trên Intel x86-64** ([ADR-0022](../../docs/decisions/0022-intel-x86-64-c2c-only-direction.md)) mà **giữ trọn ưu thế cốt lõi của Cellos** (`postcard` zero-alloc trên wire nội bộ, exact-operation multiplexing không bị Head-of-Line blocking, attestation `(cell_id, generation)` của kernel và bộ ba `CallOutcome::{Reply, Refused, Uncertain}`):
1. **Declarative C2C IDL & Schema Digest (`0xC2`)** xóa rủi ro đụng độ Byte-0 thủ công, tách lỗi ứng dụng khỏi `CallOutcome` và tự sinh đặc tả `.varlink`.
2. **Credit-Bounded `more`/`continues` & `oneway`** chống tràn mailbox 64-slot, cùng **`upgrade` Control-to-Bulk Handoff** qua `LocalPipe` do caller cấp phát (kèm trailer toàn vẹn) và `FramedBulkStream`.
3. **URI tường minh Locality (`local:`, `node:`, `ssh://`, `guest:`)** kết hợp công cụ **`cellbox c2c`** nối thẳng vào Typed Record Pipeline của Cellos Terminal.
4. **Chuẩn giao thức Varlink (`JSON + \0`) bên trong Tier-3 Linux Guest Bridge** qua `/run/cellos/c2c.sock` + cổng kiểm duyệt `AC-24` non-blocking trên VirtIO-MMIO Slot 7 (`/dev/hvc*`), giúp Linux microVM gọi C2C không cần D-Bus.

## Phases

| Phase | Name | Effort | Tier | Status |
|-------|------|-------:|------|--------|
| 1 | [Declarative C2C Contract IDL, Schema Digest, and Typed Application Errors](./phase-01-declarative-idl-and-schema-digest.md) | 7h | thinking | completed |
| 2 | [Credit-Bounded Streaming (`more`/`continues`), `oneway`, and `upgrade` Bulk Handoff](./phase-02-credit-streaming-and-bulk-upgrade.md) | 8h | thinking | completed |
| 3 | [Locality-Explicit Endpoint URIs and `cellbox c2c` Typed Pipeline CLI](./phase-03-uri-endpoints-and-cellbox-c2c-cli.md) | 8h | medium | completed |
| 4 | [Tier-3 Linux Guest Varlink Daemon (`cellos-guest-bridge`) and Binary `C2CB` Wire](./phase-04-tier3-varlink-guest-bridge-daemon.md) | 8h | thinking | completed |
| 5 | [Host VMM `AC-24` Export Gate, Slot-7 VirtIO Port, and Intel x86-64 E2E Qualification](./phase-05-vmm-ac24-gate-and-x86-e2e-qualification.md) | 8h | thinking | completed |

## Dependencies & Governance Boundaries

- **Codebase orientation:** Xem [Scout Report](./scout-report.md) để tra cứu ánh xạ `file:line`, precedents và blast radius.
- **Zero Frozen-ABI / Kernel Diff:** Giữ `libs/abi/**`, `libs/types/**`, `kernel/**` bất biến 100%; ghi hợp đồng biên vào `docs/abi-boundary-records.md` (Law 1 boundary records) và đăng ký Byte-0 `0xC2` vào `docs/specs/17-ipc-wire-contract.md`.
- **`CELL-CONTRACT-0024` & `ADR-0028` Gate:** Trước khi sửa code (`/hc-cook`), ghi nhận bản giao **Bounded Adopted Slice** vào [cell-contract-0024-locks.md](../cell-contract-0024-locks.md) (thu hẹp Row 36 cho Pha 1–3; khóa Pha 5 VMM Slot 7 sau feature dev `guest-c2c-bridge-dev` bị từ chối ở release posture, không tuyên bố thay thế nghiệm thu Intel VMX vật lý của P09). `/bin/cellbox` giữ zero-network-capability; `net-broker` giữ `NotSupported` cho tới khi qua cổng `AC-012`.

## Red Team & Validation Summary

Đã hoàn tất phản biện 3 góc nhìn đối kháng song song và kiểm chứng thực tế mã nguồn (chi tiết tại [Red Team & Validation Report](./reports/red-team-and-validation.md)):
- **Chặn Confused-Deputy & Treo VMM trên Slot 7:** `GuestBridgeGate` cấm cứng toàn bộ dịch vụ hệ thống `service_id <= 31`, đóng cờ `FLAG_GUEST_PROXIED` xóa cờ đặc quyền VMM, ảo hóa `stream_id` và chạy `PendingCall::{submit, try_take}` ngoài `Mutex<Machine>` kèm `EAGER_POLLS`.
- **An toàn Bộ nhớ & Ngữ nghĩa Lỗi:** Bỏ `LocalGrantRing` (tránh UAF khi cấp lại frame SAS), chuyển `LocalPipe` sang caller-allocated kèm CRC32 sentinel trailer, chuyển `Oneway` sang `PendingCall::submit` + pre-handler ack, tự phát hiện `/dev/hvc0` vs `/dev/hvc1` qua sysfs `d0000e00` + `TCSETS2` raw mode.
- **Verification Results:** `Claims checked: 20 | Verified: 20 (sau hiệu chỉnh 7 giả định) | Failed: 0 | Unverified: 0 (Consistency: OK)`.
