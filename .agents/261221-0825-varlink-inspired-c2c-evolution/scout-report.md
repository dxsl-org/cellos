# Scout Report — Varlink-Inspired C2C Evolution on Intel x86-64

**Date:** 2026-12-21  
**Branch:** `lipos-sync`  
**Active Direction:** Headless/CLI Intel x86-64 C2C Anywhere (`docs/decisions/0022-intel-x86-64-c2c-only-direction.md`)

## 1. Relevant Files and Verified Roles (`file:line`)

| Module / Path | Verified Role & Current Contract |
|---|---|
| `libs/ostd/src/cluster_endpoint.rs:20-217`<br>`libs/ostd/src/ipc.rs:265-353` | Định nghĩa `CellMethod`, `LocalEndpoint::bind` (`LookupServiceBound = 429`), `RemoteEndpoint` (`NotSupported`), và `PendingCall::{submit, try_take, cancel}` (exact-operation multiplexing, tối đa 64 slot/task). |
| `libs/ostd/src/call_outcome.rs:17-147` | Phân tách `CallOutcome<T>` (`Reply(T)`, `Refused(Refusal)`, `Uncertain(Uncertainty)`) và `classify(error, stale)` theo generation của provider. |
| `libs/ostd/src/service/serve.rs:42-137,268-299`<br>`libs/ostd/src/service/mod.rs:61-69` | `Request::payload()` luôn là slice `4064 B` đệm 0; `OWNER_WATCH` chỉ được nhân cấp cho `VFS`, `NET`, `COMPOSITOR`, `XE_GPU` (dịch vụ thường phải dùng `WatchPolicy::OnRequest` kết hợp `lease_ticks`). |
| `libs/ostd/src/syscall.rs:427-509`<br>`libs/ostd/src/ring_channel.rs:25-33` | `sys_pipe_create` tính hạn ngạch `Account::Memory` vào Cell tạo pipe và không cần allowlist bit; ngược lại `ring_channel` giữ `NonNull` không tự thu hồi trong SAS nên **không dùng** làm API `upgrade` tổng quát. |
| `libs/wire/src/lib.rs:1-51`<br>`libs/wire/Cargo.toml:1-20` | Crate `#![no_std]` + `alloc` mở rộng tự do không cần 2× CP1/CP2 (`docs/code-standards.md:41`), nhưng cần bật `serde` feature `"alloc"` cho `Vec<T>`/`String` và vẫn phải ghi `docs/abi-boundary-records.md` + `Spec 17 §3`. |
| `cells/tools/cellbox/src/{typed,native_rows,executor,oneshot,ledger,ssh}.rs` | `Head::Producer` đi qua `native_rows.rs:42`; `ledger.rs` và `.agents/261020-1750-cellbox-cli/command-catalog.md` ghim chặt bảng lệnh; `oneshot.rs:19-21` cấm spawn tiến trình con; `ssh.rs` báo kết quả gửi qua slot-5 `CompletionV1.dispatch`. |
| `cells/apps/vm-runner/src/main.rs:24-40` | Đã nằm sẵn trong `kernel/src/catalog.rs:497` (`plain("/bin/vm-runner")`, zero ambient privilege) và `init_profile` (`profiles.rs:34`); có thể đóng vai responder opt-in `c2c-diag` (`SERVICE_ID = 0x01C2 >= 0x0100`) do `init` đăng ký mà không sửa `kernel/`. |
| `cells/services/hypervisor/src/{x86-mmio-dispatch,boot_x86_profile,run_loop_x86}.rs`<br>`libs/abi/src/hypervisor.rs:97-111` | `virtio_isr_set` hỗ trợ sẵn slot `0..=31`; **slot `7` (`0xd000_0e00`, `DISPLAY_IRQ = 3`) trống**. Trên `Console`/`Fixture` (không có slot 2) Linux tạo `/dev/hvc0`, trên `Chrome` tạo `/dev/hvc1` kèm `N_TTY` mặc định; `serve_host` chạy dưới `Mutex<Machine>` nên bắt buộc dùng `PendingCall` non-blocking. |

## 2. Patterns the Implementation Must Follow

- **Giữ trọn ưu thế cốt lõi của Cellos C2C:** Giữ nhị phân `postcard` trên wire nội bộ, multiplexing theo exact-operation token / `request_id: u64`, attestation `(cell_id, generation, sender_tid)` của kernel và bộ ba `CallOutcome::{Reply, Refused, Uncertain}`.
- **Zero Kernel / Frozen-ABI Diff & Explicit Governance:** Giữ `libs/abi/**`, `libs/types/**`, `kernel/**` bất biến 100%; ghi nhận bản ghi biên tại `docs/abi-boundary-records.md`, đăng ký Byte-0 `0xC2` tại `docs/specs/17-ipc-wire-contract.md`, và lập bản giao slice giới hạn file trong `.agents/cell-contract-0024-locks.md` trước khi viết code.
- **Kỷ luật Non-Blocking & Confused-Deputy Zero-Trust:** VMM `GuestBridgeGate` cấm toàn bộ dịch vụ hệ thống `service_id <= 31`, đóng cờ `FLAG_GUEST_PROXIED`, ảo hóa `stream_id`, và chạy `PendingCall` ngoài `Mutex<Machine>`.

## 3. Precedents & Blind-Spot Candidates

- `79b78dd5a2` (*"local-only opt-in inbound sshd"*): Mọi giao tiếp mở qua biên phải mặc định tắt (opt-in fail-closed) và chặn ở posture release nếu là tính năng dev.
- `f05a3b85cb` & kiểm tra chéo `app-cellbox`:
  - `⚠ Blind spot resolved: cells/tools/cellbox/src/{native_rows,ledger}.rs` + `.agents/261020-1750-cellbox-cli/command-catalog.md` — bắt buộc cập nhật đồng bộ để vượt qua bộ tripwire tests của `app-cellbox`.
  - `⚠ Blind spot resolved: Cargo.toml` (`exclude`) + `libs/wire/Cargo.toml` (`serde/alloc`) — giữ sạch `cargo check --workspace --target x86_64-unknown-none`.
  - `⚠ Blind spot resolved: tests/integration/Cargo.toml` + `scripts/lanes.toml` + `.github/workflows/ci.yml` — nối E2E smoke vào hệ thống lane chuẩn theo `docs/code-standards.md:581-611`.

## 4. Prior Failures (`.agents/failure-history.jsonl` Read-Back & Red-Team Additions)

- `⚠ Prior failure (2026-10-11, AC-28):` Độ trễ mạng và lệch đồng hồ khiến `relative_deadline` tại đích không chứng minh được hạn tuyệt đối ở nguồn (`cells/services/net-broker`) → quá hạn sau khi đã gửi qua `ssh://`/bridge phải trả `Uncertain` (`78`).
- `⚠ Rejected in Red Team (2026-12-21):` (1) Bỏ `LocalGrantRing` khỏi API `upgrade` tổng quát do rủi ro UAF khi cấp phát lại frame trong Tier-1 SAS (`ring_channel.rs:29-33`); (2) Bỏ `TrySend`/`post` cho `Oneway` (dùng `PendingCall::submit` + ack tức thì trước handler); (3) Chuyển `sys_pipe_create` về phía Caller và cấm gọi `LocalEndpoint::call` đồng bộ trong `serve_host` của VMM.

## 5. Blast Radius & Technical Debt Noted

- **Mở rộng có kiểm soát:** `libs/wire`, `libs/ostd`, `cells/tools/cellbox`, `cells/apps/vm-runner` (feature `c2c-diag-responder`), `cells/services/hypervisor` (feature `guest-c2c-bridge-dev`), `tools/cellos-guest-bridge`, `docs/abi-boundary-records.md`, `docs/specs/{17,20}*.md`, `tests/integration`, `scripts/lanes.toml`.
- **Giữ bất biến 100%:** `libs/abi/**`, `libs/types/**`, `kernel/**`, `C2cEnvelope` V1. `RemoteEndpoint::call` trực tiếp qua `net-broker` giữ nguyên `NotSupported` cho tới khi mở cổng `KMS/Silo AC-012`.
