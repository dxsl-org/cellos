---
phase: 5
title: "Host VMM AC-24 Export Gate, Slot-7 VirtIO Port, and Intel x86-64 E2E Qualification"
status: completed
priority: P1
effort: "8h"
dependencies: [3, 4]
tier: thinking
---

# Phase 05: Host VMM `AC-24` Export Gate, Slot-7 VirtIO Port, and Intel x86-64 E2E Qualification

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Hoàn thiện mặt Host VMM của cầu nối Tier-3 Linux Guest trên **VirtIO-MMIO Slot 7** (`0xd000_0e00`) với cổng kiểm duyệt non-blocking, chống confused-deputy **`GuestBridgeGate` (`Spec 25 AC-24` dev preview)**, gắn responder `c2c-diag` vào `/bin/vm-runner` sẵn trong catalog, và nối bộ kiểm thử E2E x86_64 QEMU vào hệ thống integration lane chuẩn.

## Requirements

- **Functional:**
  - **Responder dịch vụ thử nghiệm `c2c-diag` không chạm `kernel/` (`cells/apps/vm-runner`):**
    - Bổ sung Cargo feature opt-in `c2c-diag-responder` vào `cells/apps/vm-runner` (vốn đã được ghim `plain("/bin/vm-runner")` với zero ambient privilege tại `kernel/src/catalog.rs:497` và allowlist sẵn trong `init_profile` tại `profiles.rs:34`). Khi chạy với cờ `--serve-c2c-diag` và được `init` đăng ký `service_id = 0x01C2` (`450 >= 0x0100`) qua thư mục `CELLOS_CONFIG_DIR` riêng của image smoke, Cell này phục vụ trọn bộ `org.cellos.c2c.diag` (`Ping`, `Echo`, `Notify`, `StreamSeq`, `BulkRead`).
  - **Cổng kiểm duyệt `GuestBridgeGate` & Bảng ảo hóa non-blocking (`cells/services/hypervisor/src/c2c_bridge_gate.rs`):**
    - Khóa toàn bộ đường Slot 7 sau Cargo feature dev opt-in `guest-c2c-bridge-dev` (mặc định tắt trên build release/canonical để tôn trọng khóa `CELL-CONTRACT-0024` P09) **và** chỉ bật khi đọc được chính sách hợp lệ `/etc/cellos/guest-c2c-bridge.cfg` (đọc qua VFS handle traversal `OpenRootDir("/") -> OpenDir("etc") -> OpenDir("cellos")` giống `persistent_disk.rs:117` hoặc VIFS1 `sys_open_cap`, ghi bản ghi biên Class `S` vào `docs/abi-boundary-records.md`).
    - **Chặn cứng toàn bộ dải dịch vụ hệ thống/driver `service_id <= 31`** (bao phủ toàn bộ `abi::syscall::service::*` `1..=22` như `VFS`, `NET`, `KMS`, `SUPERVISOR`, `SILO`, `HYPERVISOR`, `XE_GPU` + khoảng đệm dự phòng) — ngay cả khi file cấu hình ghi nhầm cũng từ chối trước khi gửi IPC! Chỉ cho phép export thuộc `service_id >= 0x0100` khớp chính xác `(service_id, export_id, schema_digest8, allowed_modes, max_credit, max_deadline_ms)` và luôn đóng bit **`FLAG_GUEST_PROXIED`** lên `C2cMethodHeader` để đích xóa cờ đặc quyền VMM.
    - **Ảo hóa Stream/Bulk ID:** Duy trì `GuestStreamTable` (`MAX_GUEST_STREAMS = 4`, `MAX_GUEST_BULK = 2`) ánh xạ ID phía guest sang `(service_tid, host_stream_id)` do VMM giữ; guest ghi thẳng vào `/dev/hvc*` không bao giờ thấy hay đoán được `host_stream_id` thực.
  - **Non-blocking `GuestBridgeInflight` & Slot-7 `C2cBridgePort` (`c2c_bridge_port.rs`):**
    - **Cấm tuyệt đối gọi `LocalEndpoint::call` đồng bộ trong `service-hypervisor`:** Đặt bảng `GuestBridgeInflight` (16 slot `PendingCall`) **bên ngoài `Mutex<Machine>`** trên luồng BSP (`run_loop_x86.rs:122`); mỗi nhịp `serve_host` chỉ gọi `PendingCall::submit` / `PendingCall::try_take` (0-wait), giữ chỗ trước trong vòng đệm RX cố định 16 khung (`<= 64 KiB`) trước khi `submit` (chống guest ngâm `receiveq` làm kẹt 64 slot operation của VMM!), hủy sạch mọi `PendingCall` + gửi `StreamCancel` khi reset thiết bị hoặc tắt VM, và kích hoạt `eager_polls = EAGER_POLLS` (1 ms) khi có MMIO write vào `C2C_BRIDGE_SLOT = 7` hoặc `!inflight.is_empty()`.
  - **Nghiệm thu E2E & Đấu nối Integration Lane (`docs/code-standards.md:581-611`):**
    - Viết `scripts/x86/qemu-c2c-varlink-smoke.py` + test target trong `tests/integration/Cargo.toml`, đăng ký vào `scripts/lanes.toml` và `.github/workflows/ci.yml`: kiểm chứng (1) `cellbox c2c` (`list | where`, `introspect --varlink`, `call`, `--more | take 3`, `--oneway`, `upgrade` `LocalPipe`, `ssh://` loopback), và (2) Tier-3 Linux guest `cellos-guest-bridge` (`/dev/hvc0` → `/run/cellos/c2c.sock` `GetInfo`, `GetInterfaceDescription`, `Echo`, `StreamSeq`, `BulkRead`) kèm **6 negative controls `AC-24`** (gọi export ngoài allowlist, gọi `VFS=1`/`KMS=13`, giả mạo `StreamPull` ID lạ, lệch `schema_digest8`, khung hỏng CRC, và ngâm `receiveq` bơm >16 request trả `Busy` không làm đơ vCPU/timer).
- **Non-functional:** Giữ `libs/abi/**`, `libs/types/**`, `kernel/**` bất biến 100%; ghi rõ trần bằng chứng ở mức `x86_64 QEMU (TCG/KVM) dev preview`, không tuyên bố hoàn tất nghiệm thu vật lý Intel VMX/EPT của P09.

## Architecture

```mermaid
flowchart LR
    G["Linux Guest (/dev/hvc0 or hvc1)"] -->|"C2CB v1"| PORT["Slot-7 C2cBridgePort<br/>16-Frame Static RX Reservation"]
    PORT --> GATE["GuestBridgeGate (AC-24)<br/>Deny service_id<=31 + GuestStreamTable"]
    GATE -->|"Outside Mutex<Machine>"| INF["16-Slot PendingCall::submit/try_take<br/>+ FLAG_GUEST_PROXIED + EAGER_POLLS"]
    INF --> DIAG["/bin/vm-runner --serve-c2c-diag<br/>(SERVICE_ID = 0x01C2, CapSet::EMPTY)"]
```

## Assumptions

- **Claim:** `service-hypervisor` đã khai báo đủ các bit allowlist cho `LookupServiceBound`, `Send` (`IpcSubmit`), `Recv` (`IpcTake`/`IpcCancel`), `WaitForEvent`, và `GetTime` tại `cells/services/hypervisor/src/main.rs:34-79`.
  **Confidence:** high
  **How to verify:** Đã xác minh tại `cells/services/hypervisor/src/main.rs:34-79` và `libs/abi/abi/syscalls.toml`; kiểm chứng lại bằng `cargo build -p service-hypervisor --features guest-c2c-bridge-dev`.

## Related Files

- Modify: `cells/apps/vm-runner/Cargo.toml`
- Modify: `cells/apps/vm-runner/src/main.rs`
- Modify: `cells/services/hypervisor/Cargo.toml`
- Create: `cells/services/hypervisor/src/c2c_bridge_gate.rs`
- Create: `cells/services/hypervisor/src/c2c_bridge_port.rs`
- Modify: `cells/services/hypervisor/src/x86-machine.rs`
- Modify: `cells/services/hypervisor/src/x86-mmio-dispatch.rs`
- Modify: `cells/services/hypervisor/src/x86-irq-dispatch.rs`
- Modify: `cells/services/hypervisor/src/run_loop_x86.rs`
- Modify: `cells/services/hypervisor/src/boot_x86_profile.rs`
- Create: `scripts/x86/qemu-c2c-varlink-smoke.py`
- Create: `tests/integration/tests/c2c-varlink-x86.rs`
- Modify: `tests/integration/Cargo.toml`
- Modify: `scripts/lanes.toml`
- Modify: `.github/workflows/ci.yml`
- Modify: `docs/abi-boundary-records.md`
- Modify: `docs/specs/20-unified-ipc-contract.md`
- Modify: `docs/cellbox-cli.md`
- Modify: `docs/guides/tier3b-linux-vm.md`

## Implementation Steps

1. Thêm feature `c2c-diag-responder` vào `cells/apps/vm-runner` phục vụ `org.cellos.c2c.diag` (`SERVICE_ID = 0x01C2`) trên `ostd::service::serve` + `ContractServerDispatcher`.
2. Ghi bản ghi biên Class `S` cho `/etc/cellos/guest-c2c-bridge.cfg` vào `docs/abi-boundary-records.md`; cài đặt `GuestBridgeGate` (chặn cứng `service_id <= 31`, `GuestStreamTable`, gắn `FLAG_GUEST_PROXIED`) và `C2cBridgePort` (vòng đệm RX tĩnh 16 khung dùng `virtqueue_guard`) sau feature `guest-c2c-bridge-dev` trong `cells/services/hypervisor`.
3. Nối `C2C_BRIDGE_SLOT = 7` vào `x86-{mmio,irq}-dispatch.rs`, `x86-machine.rs` (`EAGER_POLLS`), `boot_x86_profile.rs`, và đặt bảng `GuestBridgeInflight` (`PendingCall::submit`/`try_take`) ngoài `Mutex<Machine>` trong `run_loop_x86.rs`.
4. Xây dựng `scripts/x86/qemu-c2c-varlink-smoke.py` (dùng `CELLOS_CONFIG_DIR` riêng đăng ký `/bin/vm-runner` ở `service_id = 450` và đóng gói `cellos-guest-bridge` vào initramfs guest), đấu nối vào `tests/integration/Cargo.toml`, `scripts/lanes.toml` (`python3 scripts/check-lanes.py`), `.github/workflows/ci.yml`, và cập nhật tài liệu `docs/specs/20-unified-ipc-contract.md`, `docs/cellbox-cli.md`, `docs/guides/tier3b-linux-vm.md`.

## Success Criteria

- [x] Host tests của `service-hypervisor` (`--features guest-c2c-bridge-dev`) và `python3 scripts/check-lanes.py` PASS 100%.
- [x] Integration test `c2c-varlink-x86` trên QEMU PASS trọn vẹn cả `cellbox c2c` typed pipeline lẫn Tier-3 Linux guest Varlink (`/run/cellos/c2c.sock`) + 6 ca đối chứng âm `AC-24` (bao gồm ca ngâm `receiveq` không làm đơ vCPU/AP).
- [x] Build mặc định (không bật `guest-c2c-bridge-dev`) không chứa mã mở cổng Slot 7; `git diff libs/abi libs/types kernel` rỗng 100%.

## Security Considerations

Kết hợp 3 lớp phòng thủ chiều sâu cho `AC-24`: (1) cấm toàn bộ `service_id <= 31` tại `GuestBridgeGate`, (2) đóng cờ `FLAG_GUEST_PROXIED` để đích xóa cờ đặc quyền của VMM và kiểm tra `guest_exportable == true`, (3) chạy responder thử nghiệm trong `/bin/vm-runner` có `CapSet::EMPTY` và giữ chỗ RX tĩnh trước khi `PendingCall::submit`.

## Risk Notes

- Nghiệm thu hoàn chỉnh `Spec 25 AC-24` trên phần cứng vật lý Intel VMX/EPT vẫn thuộc `CELL-CONTRACT-0024` P09/P10; tài liệu và báo cáo test ghi nhận minh bạch đây là bằng chứng dev preview ở trần QEMU x86_64.

## Deviation Log

- **Decision (Split Host & Tier-3 Guest Witness ISOs Sharing Identical Cell Binaries):** In console mode (`session.is_none()`), `service-hypervisor` drains UART `sys_read(0)` for the guest serial console, while `ContractServerDispatcher::default_is_live_hypervisor` requires `init` to register `/bin/hypervisor` at `HYPERVISOR_SERVICE_ID (14)`.
- **Approach:** `scripts/x86/qemu-c2c-varlink-smoke.py` compiles and signs the bare-metal Cell set once, then packages two isolated witness ISOs (`vicell-x86-c2c-varlink-host.iso` for `cellbox sh` + `/bin/vm-runner --serve-c2c-diag`, and `vicell-x86-c2c-varlink-guest.iso` where `init` registers both `/bin/vm-runner` at `450` and `/bin/hypervisor` at `14`).
- **Impact:** Zero UART stdin contention in Leg 1 and real kernel-registry `sender_is_live_provider(HYPERVISOR_SERVICE_ID)` attestation in Leg 2; both legs execute in `9.24s` under QEMU KVM.
- **Verification:** `cargo test --manifest-path tests/integration/Cargo.toml --target x86_64-unknown-linux-gnu --test c2c-varlink-x86 -- --nocapture` PASS.
