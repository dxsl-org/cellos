---
title: "Thiết kế stop/continue Cell cho Ctrl-Z, bg/fg và relay job nền khi chạy lệnh ngoài trần"
status: completed
created: 2026-12-20
---

# Thiết kế `stop`/`continue` Cell cho `Ctrl-Z`, `bg`/`fg` và relay job nền

**Trạng thái:** Đã hoàn tất triển khai (Pha 1–4) và đã được chủ dự án duyệt cả **Law 1 CP1** lẫn **CP2** (2026-12-21).

---

## 1. Mục tiêu, Phạm vi & Phi mục tiêu

### Mục tiêu
Đóng nốt nợ CLI trong `.agents/TODO.md`:
1. Hỗ trợ **`Ctrl-Z`**, **`bg [%N]`**, **`fg [%N]`** (trao lại cả quyền đọc bàn phím thật lẫn chế độ terminal cho job sinh ở foreground bị dừng), **`jobs [-l|-p]`**, và **`kill -STOP/-TSTP/-CONT %N`** trên shell có `TerminalSession` (`Serial`, `Gui`, `Ssh`).
2. Dừng và tiếp tục **nguyên tử toàn bộ cây `Operation`** — bao gồm Cell đơn đa luồng (tối đa `MAX_THREADS_PER_CELL = 32` luồng như `c-pthread`) và pipeline nhiều stage (`a | b | c`).
3. Giải quyết dứt điểm lỗi tồn đọng: *"lệnh ngoài trần tự đọc console thì shell không relay job nền"* (`executor.rs:6333`).

### Phi mục tiêu
- Không thêm bảng POSIX process group (`setpgid`/`tcsetpgrp`) hay bảng signal tổng quát vào kernel SAS; đơn vị quản trị job là chính cây **`Operation`** đã có trong `CellSessionV1` (syscall `262`).
- Không hỗ trợ job control (`&`, `Ctrl-Z`, `bg`) trên legacy headless shell không có `TerminalSession` (vốn đã từ chối `&` tại `executor.rs:2161`).
- Không thay đổi chữ ký ELF hay thêm bit allowlist trong `__ViCell_syscalls`.

---

## 2. Phân tích 4 Nút Thắt Gốc Rễ Hiện Tại

1. **(N1) Kernel Scheduler chưa có trạng thái dừng cho job control (`kernel/src/task/tcb.rs:41`):**
   - `TaskState` chỉ có `Ready`, `Running`, `Blocked`, `Terminated`, `Retiring`, `Frozen { swap_id }`.
   - Không thể tái sử dụng `TaskState::Frozen` (dành cho Supervisor hot-swap): `ForceExit` từ chối task `Frozen` với `PermissionDenied` (`kernel/src/task/syscall/spawn.rs:733-741`), `ipc_send` đẩy tin thẳng vào `pending_msgs` và trả `Ok(0)` (`task.rs:2125-2145`), và `Frozen` gắn chặt với `SWAP_CEILINGS`.
   - Trong kiến trúc Single Address Space / Tier-2 SMP, một luồng đang thực thi giữa syscall trên hart khác có thể đang giữ `Spinlock` phân hạng (`kernel/src/sync/rank.rs`), `HeapIrqMask` (`memory/heap.rs:265`), `user_copy_guard_active`, `SessionOutputPin` (`task/syscall/mod.rs:647`), hoặc `RunVcpu`. **Tuyệt đối không được đóng băng tức thì ngữ cảnh đang chạy trong kernel.**
2. **(N2) Thu hồi & cấp lại Foreground Input bị khóa bởi 3 bất biến cũ:**
   - `RestoreSessionInput` (`kernel/src/ipc/cell_session.rs:2589-2652`) bắt buộc child đã kết thúc (`p.state == 3`) và gọi `close_holder(sched, ei, 1)` đóng vĩnh viễn đầu ghi `stdin_writer`/`control_writer` của child.
   - `Session::foreground: Option<Foreground>` (`cells/services/input/src/session.rs:260`) chỉ có đúng **1 slot**: nếu giữ slot này cho child bị dừng thì lệnh ngoài kế tiếp bị `PrepareForeground` từ chối `Status::WouldBlock`.
   - `TerminalSession::from_own_context` của child (`libs/terminal/src/session.rs:536, 561`) ghim cứng `self.epoch` lúc khởi động và trả `Status::WrongEpoch` nếu nhận event mang epoch khác; trong khi `session.epoch` của controller phải tăng đơn điệu qua mỗi chu kỳ suspend/lệnh mới/resume để chống replay và bảo vệ trust prompt.
3. **(N3) Bẫy Liveness (`heartbeat_deadline`) & Tương thích Telemetry V1:**
   - `Scheduler::pick_next` (`kernel/src/sched/scheduler.rs:2548-2593`) quét `heartbeat_deadline` trên **mọi** task và giết cả Cell với `CellHung` nếu quá hạn — bất kể task đang ngủ hay dừng.
   - `TelemetryTaskV1::valid()` (`libs/abi/src/telemetry.rs:384`) kiểm tra cứng `self.state <= task_state::RETIRING` (`<= 3`). Nếu phát ra giá trị state mới (`4`) trong snapshot V1 thì các binary đã ký (`ps`, `top`) sẽ từ chối toàn bộ snapshot.
4. **(N4) Lệnh ngoài trần chặn relay job nền (`executor.rs:6314-6490`, `libs/terminal/src/session.rs:1084`):**
   - `run_foreground` giữ chặt `let mut slot = SERIAL_SESSION.lock()` suốt vòng đời child, và `prepare_foreground` delegate trực tiếp `session.stdout`/`session.stderr` cho child. Gọi `bgjobs::relay_during_foreground()` bên trong sẽ deadlock trên `SERIAL_SESSION.lock()`, đồng thời trộn byte đầu ra của job nền vào `RelayScreen` của child.

---

## 3. Thiết kế Kernel Scheduler & Điểm Dừng An Toàn (`kernel/src/sched/`, `kernel/src/task/`)

### 3.1. Trạng thái dừng ở mức Cell Incarnation & Task
- Trên `TaskState` (`kernel/src/task/tcb.rs:41`): thêm biến thể **`TaskState::Stopped`**.
- Trên `Task`: thêm trường `paused_heartbeat_remaining: Option<u64>`.
- Trên `CellOwnerSlot::Live` (hoặc bảng phụ theo `(CellId, generation)` bảo vệ dưới khóa `SCHEDULER` trong `kernel/src/sched/scheduler.rs:413`): lưu **`stop_reason: Option<StopReason>`** (`User = 1`, `Tstp = 2`, `Ttin = 3`).
- **Tương thích `TelemetryTaskV1`**: trong `encode_task_state` (`kernel/src/task/syscall/misc.rs:498-505`), `TaskState::Stopped` tiếp tục encode thành **`2` (`WAITING`)** giống `Blocked` và `Frozen`. Trạng thái `Stopped` chi tiết được báo qua `CellSessionV1::QueryOperationStop` cho chủ sở hữu `Operation`.

### 3.2. Điểm Dừng An Toàn (Safe Stop Points) cho toàn bộ ≤32 luồng của Cell
Khi kernel dừng một Cell incarnation `(cell_id, generation)` dưới khóa `SCHEDULER`:
1. **Hàng rào Critical Service Guard** (giống `ForceExit` tại `kernel/src/task/syscall/spawn.rs:716-731`):
   - Từ chối với `PermissionDenied` nếu root task của Cell giữ `has_block_io_cap`, `has_network_cap`, `has_supervisor_cap`, `driver_cell::owns_any_role(root_tid)`, hoặc `is_trusted_init(root_tid)`. Không bao giờ cho phép dừng `vfs`, `net`, `input`, `supervisor`, `init`, hay driver phần cứng.
2. **Đóng băng Heartbeat**:
   - Với mọi luồng thuộc Cell có `heartbeat_deadline == Some(d)`: lưu `paused_heartbeat_remaining = Some(d.saturating_sub(now))` và đặt `heartbeat_deadline = None`.
3. **Chuyển trạng thái theo trạng thái hiện hành của từng luồng**:
   - **`Ready`**: gọi `ready::remove_from_all(tid)` và đặt `task.state = TaskState::Stopped`.
   - **`Running` (hart hiện tại hoặc hart khác)**: giữ nguyên ngữ cảnh đang chạy trong kernel, bật `stop_reason` trên Cell incarnation, và gửi IPI preempt tới hart đang chạy `tid` (`smp::request_preemption(hart)` trên x86_64; `smp::send_ipi(hart)` trên rv64 và aarch64). Luồng đó hoàn tất trọn vẹn syscall hiện tại (nhả hết mọi `Spinlock`, `HeapIrqMask`, `user_copy_guard`), rồi bị chặn tại **rãnh biên thoát về User Mode** (cuối `ViCell_syscall_dispatch` tại `kernel/src/task/syscall/mod.rs:1430`, và cuối `vi_timer_tick`/`vi_ipi_service` khi trap đến từ U-mode/EL0/Ring-3): kiểm tra `sched.is_cell_stopped(current_tid)` → nếu đúng thì chuyển `task.state = TaskState::Stopped` và gọi `yield_cpu()`.
   - **`Blocked { wait, deadline }`**: giữ nguyên trạng thái `Blocked` (0 CPU, vẫn nằm hợp lệ trên hàng đợi pipe/futex/timer/IPC). Chặn tại **chokepoint duy nhất `Scheduler::push_ready(&mut self, id: usize)`** (`kernel/src/sched/scheduler.rs:948-969`): nếu Cell của `id` có `stop_reason.is_some()`, `push_ready` **không đẩy `id` vào `ready::push_on_hart`** mà chuyển thẳng `task.state = TaskState::Stopped` và trả `Wake::None`. Nhờ vậy, Cell đang dừng tuyệt đối không chạy thêm vòng lặp đọc pipe/stdin khi có dữ liệu tới.
4. **Tiếp tục (`Continue`)**:
   - Dưới khóa `SCHEDULER`: xóa `stop_reason = None`; với từng luồng thuộc Cell, khôi phục `heartbeat_deadline = paused_heartbeat_remaining.take().map(|rem| now.saturating_add(rem))`; mọi luồng đang `TaskState::Stopped` được đưa lại vào hàng đợi chạy qua `push_ready(tid)` (luồng vẫn đang `Blocked` tiếp tục chờ sự kiện bình thường).

### 3.3. Dọn sạch khi Hủy / Kill / Shell Thoát lúc Job Đang `Stopped`
- `CancelOperation`, `ForceExit`, hoặc khi shell cha thoát (`retire_cell_incarnation_participants` tại `scheduler.rs:1573-1639` → `exit_task` tại `scheduler.rs:1650-2040`) duyệt mọi `member_tid` theo `(cell_id, generation, root_tid)` bất kể `TaskState` là `Ready`, `Blocked`, hay `Stopped`.
- Quá trình retire xóa `stop_reason`, rút task khỏi pipe/futex/async_ipc/death-watch, giải phóng `SessionOutputPin`, grants và `Stack` frames qua `take_quiescent_root_retirements`, và trả `CellId` qua `finish_root_retirement` (`scheduler.rs:782`). Không cần chạy lại user code của Cell đã dừng và không rò rỉ tài nguyên.

---

## 4. Thiết kế Quản trị `Operation` & ABI Biên (`CellSessionV1` — Bản Ghi ABI §42)

Bitmap 64-bit `__ViCell_syscalls` (`libs/abi/abi/syscalls.toml`) đã kín 64/64 bit; `CellSessionV1` (syscall `262`) là dispatch-gated nên mọi selector mới đặt trong `CellSessionV1` **không tốn allowlist bit** và giữ nguyên tương thích nhị phân.

### 4.1. Phân bổ Selector (chốt ở CP1)
- **`libs/abi/src/cell_session.rs` (`KernelOp`, hiện tới `QueryChild = 30`)**:
  - `StopOperation = 31`
  - `ContinueOperation = 32`
  - `SuspendSessionInput = 33`
  - `ResumeSessionInput = 34`
  - `QueryOperationStop = 35` *(giữ nguyên `Prepared.state` trong `0..=3` và `QueryChild` `0..=5` để không phá vỡ bất biến terminal của `RestoreSessionInput` và `pipe_child.rs:607`!)*
- **`libs/abi/src/cell_session.rs` (`InputOp`, hiện tới `CollectTrustDecision = 31`)**:
  - `SuspendForeground = 32`
  - `ResumeForeground = 33`
- **`libs/wire/src/session.rs` (`event_kind`, hiện tới `TRUST_PROMPT_END = 10`)**:
  - `SUSPEND = 11` (control notice cho shell controller khi `Ctrl-Z` xảy ra trong lúc `ExtRun` pipeline đang chạy và `s.foreground` là `None`).

### 4.2. Bảng Biên ABI (chuẩn `docs/abi-boundary-records.md` §38–§41 — dự thảo §42)

| Family | Class | Identity | Version | Length | Reserved / unknown | Validation before effect | CP |
|---|---|---|---|---|---|---|---|
| `CellSessionV1` `StopOperation` | Kernel lifecycle op | `KernelOp = 31` | v1 | req 24 B (`op: ObjectRefV1 (16 B), reason: u32, rsv: u32`); rep 16 B (`stop_seq: u64, live: u32, rsv: u32`) | `rsv != 0` or `reason ∉ 1..=3` → `InvalidArg` | `actor == op.owner` OR (`actor == service::INPUT` holding live `kind=1` receipt for `op`); Critical Service Guard checked for **all** live stages in subtree before stopping any; if 0 live stages → `Stale` | CP1 |
| `CellSessionV1` `ContinueOperation` | Kernel lifecycle op | `KernelOp = 32` | v1 | req 24 B (`op: ObjectRefV1 (16 B), rsv: u64`); rep 8 B (`resumed: u32, rsv: u32`) | `rsv != 0` → `InvalidArg` | `actor == op.owner`; `op` live and non-cancelled; if 0 live stages → `Stale` | CP1 |
| `CellSessionV1` `SuspendSessionInput` | Kernel input-binding op | `KernelOp = 33` | v1 | req 40 B (`receipt: ObjectRefV1 (16 B), session: ObjectRefV1 (16 B), rsv: u64`); rep 0 B | `rsv != 0` → `InvalidArg` | `actor == receipt.issuer` (`INPUT`), `receipt.kind == 1`, `receipt.state == 1`, `!receipt.restored`, `!receipt.suspended`, target `op` already stopped; flushes baseline ring, sets `receipt.suspended = true`, keeps `rr.producers` **open** | CP1 |
| `CellSessionV1` `ResumeSessionInput` | Kernel input-binding op | `KernelOp = 34` | v1 | req 40 B (`receipt: ObjectRefV1 (16 B), session: ObjectRefV1 (16 B), rsv: u64`); rep 0 B | `rsv != 0` → `InvalidArg` | `actor == receipt.issuer`, `receipt.kind == 1`, `receipt.suspended == true`, `!receipt.restored`, child still live (`p.state == 1`); clears `receipt.suspended = false` | CP1 |
| `CellSessionV1` `QueryOperationStop` | Kernel lifecycle query | `KernelOp = 35` | v1 | req 24 B (`op: ObjectRefV1 (16 B), rsv: u64`); rep 24 B (`stopped: u32, reason: u32, stop_seq: u64, live: u32, rsv: u32`) | `rsv != 0` → `InvalidArg` | `actor == op.owner` OR live receipt issuer; read-only | CP1 |
| `InputOp` `SuspendForeground` | Input service op | `InputOp = 32` | v1 | req 48 B (`session: ObjectRefV1 (16 B), epoch: u64, rsv: u64, child_op: ObjectRefV1 (16 B)`); rep 16 B (`next_epoch: u64, saved_mode: u32, rsv: u32`) | `rsv != 0` → `InvalidArg` | `sender == session.controller`, `epoch == session.epoch`, `session.foreground` matches `child_op`, `session.suspended.len() < 8`; stops `child_op` (if not stopped), cancels open trust prompt, calls `SuspendSessionInput`, parks `Foreground` into `session.suspended`, increments `session.epoch` | CP1 |
| `InputOp` `ResumeForeground` | Input service op | `InputOp = 33` | v1 | req 48 B (`session: ObjectRefV1 (16 B), epoch: u64, rsv: u64, child_op: ObjectRefV1 (16 B)`); rep 16 B (`next_epoch: u64, restored_mode: u32, rsv: u32`) | `rsv != 0` → `InvalidArg` | `sender == session.controller`, `epoch == session.epoch`, `session.foreground.is_none()`, `child_op` present in `session.suspended`; calls `ResumeSessionInput`, restores `Foreground` + `saved_modes`, sets `s.reader_epoch = f.bound_epoch`, queues `RESIZE`, increments `session.epoch` | CP1 |
| `wire::session::event_kind::SUSPEND` | Session control event | `kind = 11` | v1 | standard 24 B event envelope (`flags=0, payload_len=0`) | non-zero payload/flags refused by decoder | Emitted only by `input` when `!raw_mode`, `!in_paste`, `s.foreground.is_none()`, and `KEY('z'|'Z', CONTROL, pressed=1)` arrives | CP1 |

### 4.3. Tính nguyên tử trên Pipeline nhiều Stage & Tự động dừng `STOP_TTIN`
- **Nguyên tử trên pipeline `a | b | c`**: `StopOperation(root_op, reason)` dùng chung bộ duyệt cây tuyến tính như `cancel_subtree` (`kernel/src/ipc/cell_session.rs:716-777`). Trước khi dừng bất kỳ stage nào, kiểm tra Critical Service Guard cho **toàn bộ** stage còn sống trong cây `root_op`; nếu tất cả hợp lệ, đặt `op.stopped = Some((reason, seq))` và dừng đồng thời mọi Cell stage dưới **một lần khóa `SCHEDULER`**. `ContinueOperation(root_op)` đánh thức đồng thời toàn bộ stage.
- **Tự động dừng `STOP_TTIN` khi job nền đọc terminal**:
  - Khi job sinh ở foreground bị `Ctrl-Z` rồi chạy nền bằng `bg %N`, shell gọi `ContinueOperation(job.op)` **nhưng không gọi `ResumeForeground`** (`rr.suspended == true`, lease của job vẫn nằm trong `session.suspended`).
  - Nếu job chỉ tính toán hoặc ghi stdout/file: chạy nền bình thường.
  - Nếu job cố đọc terminal — cụ thể là (a) gọi `ReadStream` trên `stdin` slot 0 khi ring rỗng và `rr.suspended == true` trong `cell_session.rs`, hoặc (b) gọi `InputOp::PollEvents` với `lease` đang nằm trong `session.suspended` ở dịch vụ `input` — kernel/`input` tự động kích `StopOperation(job.op, STOP_TTIN = 3)`! Job tự chuyển sang `Stopped (tty input)` thay vì treo vô hạn hoặc ăn trộm phím của shell.

---

## 5. Thiết kế Dịch vụ `input`, `TerminalSession` & `sshd`

### 5.1. Đường đi của `Ctrl-Z` (`0x1a`)
- `SerialDecoder` (`libs/wire/src/session.rs:412-424`) **đã giải mã sẵn** byte `0x1a` thành `KEY(code='z'=0x7a, modifiers=CONTROL=2, pressed=1)`. Điều này bao phủ đồng thời:
  - UART serial console (`FrontendKind::Serial`),
  - `sshd` PTY (`pty-req`, `cells/services/sshd/src/remote.rs:95-155` đẩy qua `SerialDecoder` → `SubmitEvents`),
  - GUI Terminal (`FrontendKind::Gui`).
- `sshd` `exec` không PTY (`pty == false`) dùng `SubmitRaw` (`CELLBOX_STDIN=stream`), không giải mã phím tắt — byte `0x1a` vẫn đi nguyên vẹn như dữ liệu nhị phân.
- Trong `Sessions::admit_events` (`cells/services/input/src/session.rs:2598-2672`):
  - Chỉ bắt khi **`!raw_mode`** (`s.mode & 1 == 0`) và không nằm trong bracketed paste (nếu ứng dụng đang ở `MODE_RAW` như `edit`/`top`, `KEY('z', CONTROL)` đi thẳng tới ứng dụng).
  - Nếu `s.foreground` đang active: `input` gọi ngay `KernelOp::StopOperation(f.operation, STOP_TSTP = 2)` và gửi thông báo nhẹ (hoặc để `run_foreground` phát hiện qua `QueryOperationStop` trong vòng lặp 50 ms) để shell gọi `InputOp::SuspendForeground`.
  - Nếu `s.foreground` là `None` (shell đang là reader — ví dụ chạy `ExtRun` pipeline `a | b` hoặc đang đứng ở dấu nhắc): đẩy control event **`event_kind::SUSPEND (11)`** vào `s.controls`.

### 5.2. Giải quyết Triệt để Bài toán `epoch` Cứng & Multi-Suspended Slot
- Trong `Session` (`cells/services/input/src/session.rs:250-275`):
  - Thêm **`suspended: Vec<Foreground>`** với trần **`MAX_SUSPENDED_FOREGROUNDS = 8`** (khớp `bgjobs::MAX_JOBS = 8`). Khi `SuspendForeground`, `input` cất `Foreground` từ `s.foreground.take()` vào `s.suspended.push(f)` → `s.foreground` trở về `None` → shell chạy lệnh ngoài B, C… hoàn toàn bình thường.
  - **Tách `session.epoch` và `session.reader_epoch`**:
    - `session.epoch` tăng đơn điệu trên mọi chuyển đổi (`PrepareForeground`, `SuspendForeground`, `ResumeForeground`, `RestoreForeground`) để bảo vệ controller và VFS trust prompt.
    - Mỗi `Foreground` giữ nguyên `f.bound_epoch` (epoch mà child đọc một lần duy nhất lúc khởi động qua `ReadOwnSessionBinding`) và `f.lease` duy nhất toàn cục.
    - Khi controller đọc: `s.reader_epoch = s.epoch`. Khi `ResumeForeground` cho child A: `s.epoch += 1` (trả về cho controller), nhưng đặt **`s.reader_epoch = f.bound_epoch`** để đóng dấu các event `PollEvents`/control gửi cho child A và chấp nhận `(f.lease, f.bound_epoch)` ở `SetMode`/`AcknowledgeControl`/`BeginTrustConfirmation`, trong khi `s.sequence` vẫn tăng đơn điệu (`event.sequence > child.delivered`).
    - **Kết quả**: bất kỳ binary Cell con nào dùng `TerminalSession::from_own_context` đều sống sót qua vô số chu kỳ `Ctrl-Z` / `fg` **không cần sửa mã nguồn và không bao giờ gặp `Status::WrongEpoch`**.
- **Bảo toàn Chế độ Màn hình & Trust Prompt**:
  - `SuspendForeground`: hủy ngay trust confirmation đang mở của child (chống khóa cứng phiên), cất `f.saved_modes = take(&mut s.modes)` và `f.saved_mode = s.mode`, khôi phục `s.modes = take(&mut s.baseline_modes)`, xóa `s.typed`/`s.raw`, gọi `SuspendSessionInput`. Phía shell kiểm `screen.needs_reset()` (`screen_reset.rs:21`) và in `SOFT_RESET` (`\x1b[?1049l\x1b[?25h\x1b[?2004l\x1b[0m`) trước khi vẽ prompt.
  - `ResumeForeground`: cất `s.baseline_modes`, khôi phục `s.modes = f.saved_modes` và `s.mode = f.saved_mode`, gọi `ResumeSessionInput`, đẩy ngay `RESIZE(s.rows, s.cols)` mới nhất vào `control_writer` của child (để TUI vẽ lại đúng nếu cửa sổ SSH/GUI đổi kích thước lúc dừng), và phía shell phát lại chuỗi DECSET tương ứng nếu `RelayScreen` ghi nhận child đang ở alternate screen / cursor hidden / bracketed paste.
- **Cô lập nhiều phiên SSH (KL5)**: mọi bảng `suspended` nằm riêng trong từng `Session` (`SessionRef`); `Ctrl-Z` ở phiên SSH A không bao giờ chạm tới phiên SSH B hay console cục bộ.

---

## 6. Thiết kế Job Control & Relay trong `cellbox` (`libs/terminal`, `executor.rs`, `bgjobs.rs`, `jobs.rs`)

### 6.1. Tách Stream `stdout`/`stderr` riêng cho `ForegroundChild` (Đóng luôn lỗi Relay Lệnh Ngoài Trần)
- Hiện tại `PrepareForeground` ở `input` (`cells/services/input/src/session.rs:2180-2194`) chỉ kiểm tra slot 1 (`Stdout`) và slot 2 (`Stderr`) là endpoint ghi hợp lệ khớp `ChildContext` — **không bắt buộc** là `session.stdout`/`session.stderr`.
- Thay đổi `TerminalSession::prepare_foreground` (`libs/terminal/src/session.rs:1084`): cấp **2 stream riêng (`child_stdout`, `child_stderr`)** dưới `session.operation` (giống hệt `completion` stream ở dòng 1029) và trả 2 đầu đọc về `ForegroundChild`.
- Trong `run_foreground` (`cells/tools/cellbox/src/executor.rs:6314-6490`):
  - **Không giữ `SERIAL_SESSION.lock()` xuyên suốt vòng chờ**: chỉ khóa ngắn khi ghi byte ra terminal, xử lý trust prompt, hoặc gọi `SuspendForeground`/`RestoreForeground`.
  - Vòng lặp 50 ms bơm `child_stdout`/`child_stderr` ra terminal qua `RelayScreen` (chỉ thấy byte của đúng child đó) đồng thời:
    - Khi `!screen.needs_reset() && !prompt.drawn`: gọi **`bgjobs::relay_during_foreground()`** (relay đầu ra job nền và ghi `> FILE` ngay cả khi đang chạy lệnh ngoài trần!).
    - Khi `screen.needs_reset() || prompt.drawn`: gọi **`bgjobs::relay_while_screen()`** (giữ đầu ra terminal tối đa 64 KiB vào `HELD`, vẫn ghi nối file `> FILE`, không làm vỡ màn hình TUI hay trust prompt).

### 6.2. Hợp nhất `BgJob` & Máy Trạng Thái Job Control
- Mở rộng `JobState` (`cells/tools/cellbox/src/jobs.rs:7`): `Running`, `Stopped(StopReason)`, `Done`.
- Mở rộng `BgJob` (`cells/tools/cellbox/src/bgjobs.rs:106`) mang `kind: BgJobKind`:
  - `BgJobKind::Pipeline(PipelineJob)` — sinh từ `cmd &`, `a | b &`, hoặc foreground `ExtRun` bị `Ctrl-Z` (`event_kind::SUSPEND`).
  - `BgJobKind::Foreground(SuspendedForeground)` — sinh từ lệnh ngoài trần bị `Ctrl-Z`, mang theo `ForegroundChild` (`child_stdout`, `child_stderr`, `ForegroundRef` đang nằm trong `session.suspended`, `CwdLease`, `completion`, `RelayScreen`).
- Quản lý job hiện tại (`current_job`: `%+` / `%%`) và job kế trước (`prev_job`: `%-`).
- Hành vi lệnh:
  - **`Ctrl-Z` trên lệnh ngoài trần / `ExtRun`**: dừng `Operation`, gọi `SuspendForeground` (với lệnh ngoài trần), đưa job vào `bgjobs::JOBS` ở `JobState::Stopped(Tstp)`, đặt `$? = 148` (`128 + 20`), cập nhật `%+`, in `^Z\n[N]+  Stopped  <cmd>` lên `shell_stderrln`, trả prompt ngay. (Nếu bảng job đã đầy 8 slot: không suspend, thông báo lỗi và để child tiếp tục hoặc yêu cầu `fg`/`kill`).
  - **`bg [%N]`**: mặc định `%+`; nếu job đang `Stopped`, gọi `ContinueOperation(job.op)`, chuyển sang `JobState::Running`, in `[N]+ <cmd> &\n`. `bgjobs::relay_turn` hút `child_stdout`/`child_stderr` bằng đúng cơ chế dùng cho `Pipeline`. Nếu job đọc tty sẽ tự dừng lại (`Stopped (tty input)`).
  - **`fg [%N]`**: mặc định `%+`; với `BgJobKind::Foreground`, gọi `ResumeForeground` + khôi phục DECSET + `ContinueOperation` rồi quay lại `run_foreground` (trao lại bàn phím thật, hỗ trợ tiếp `Ctrl-C` → 130 và `Ctrl-Z` → 148); với `BgJobKind::Pipeline`, gọi `ContinueOperation` (nếu đang `Stopped`) và chờ foreground qua `job_latch()` (hỗ trợ cả `Ctrl-C` → 130 lẫn `Ctrl-Z` → 148).
  - **`jobs [-l|-p]`**: liệt kê `[N]+/-  Running | Stopped | Stopped (tty input)  <cmd>`.
  - **`kill [-s SIG | -SIG] %N | TID`**: mở rộng `cmd_kill` (`bgjobs.rs:554`) hỗ trợ `-STOP`/`-19`, `-TSTP`/`-20` (gọi `StopOperation`), `-CONT`/`-18` (gọi `ContinueOperation`), bên cạnh `-TERM`/`-KILL`/`-INT`.
  - **Thoát shell (`cancel_all`)**: mọi job `Running` và `Stopped` đều bị `CancelOperation`, và với `BgJobKind::Foreground` còn gọi `RestoreForeground` + thả `CwdLease` để thu hồi đủ quota child (32 slot) và slot `session.suspended`.

---

## 7. Kế hoạch Kiểm thử & Lộ trình Triển khai (sau khi duyệt CP1)

### Lộ trình 4 Pha
1. **Pha 1 — Law-1 CP1 & ABI Freeze (chờ xác nhận 2× của chủ dự án):**
   - Ghi nhận §42 vào `docs/abi-boundary-records.md`.
   - Bổ sung selector `KernelOp::{StopOperation..QueryOperationStop}`, `InputOp::{SuspendForeground, ResumeForeground}` vào `libs/abi/src/cell_session.rs` và `event_kind::SUSPEND` vào `libs/wire/src/session.rs`.
2. **Pha 2 — Kernel Scheduler & `CellSessionV1`:**
   - Thêm `TaskState::Stopped`, `stop_reason`, `paused_heartbeat_remaining`, chặn tại `Scheduler::push_ready` và biên thoát user mode (3 kiến trúc `riscv64`/`x86_64`/`aarch64`), Critical Service Guard, `StopOperation`/`ContinueOperation`/`SuspendSessionInput`/`ResumeSessionInput`/`QueryOperationStop`, và `STOP_TTIN` trên `ReadStream`.
   - Host unit tests (`kernel`): dừng/tiếp tục Cell đa luồng, pipeline nhiều stage, heartbeat không bị `CellHung` sau khoảng dừng dài hơn hạn heartbeat, `TelemetryTaskV1::valid()` vẫn pass, từ chối dừng service/driver hệ thống, `CancelOperation`/`ForceExit` trên Cell đang `Stopped` dọn sạch 100% tài nguyên, negative test gọi `StopOperation` từ Cell không phải owner/INPUT bị `PermissionDenied`.
3. **Pha 3 — `input` Service & `libs/terminal`:**
   - Thêm `suspended: Vec<Foreground>` (cap 8), tách `session.epoch` / `reader_epoch`, `SuspendForeground`/`ResumeForeground`, `event_kind::SUSPEND`, `STOP_TTIN` trên `PollEvents`, và tách `child_stdout`/`child_stderr` trong `TerminalSession::prepare_foreground`.
   - Host unit tests (`cells/services/input/src/session_tests.rs`): chu kỳ `Ctrl-Z` → chạy lệnh B → `fg` lại lệnh A (kiểm tra `bound_epoch` không bị `WrongEpoch`, nhận `RESIZE`, khôi phục `saved_modes`), cô lập 2 phiên `FrontendKind::Ssh` (Ctrl-Z phiên A không ảnh hưởng phiên B), hủy trust prompt khi suspend, chạm trần 8 job suspended trả `WouldBlock`.
4. **Pha 4 — `cellbox` Job Control & Nghiệm thu CP2 trên QEMU:**
   - Cập nhật `executor.rs`, `bgjobs.rs`, `jobs.rs`, `man.rs`, `docs/cellbox-cli.md`, `docs/security-model.md`, `.agents/TODO.md`.
   - Host tests (`app-cellbox`): máy trạng thái `Running`/`Stopped`/`Done`, `%+`/`%-`, `kill -STOP/-CONT`, `jobs`, `$? = 148`, relay job nền trong `run_foreground`.
   - QEMU smoke (serial console & `ssh -tt` 2 phiên song song): chạy lệnh ngoài lâu → `Ctrl-Z` → chạy lệnh khác → `jobs` → `bg %1` → kiểm tra output relay cả khi đang chạy lệnh ngoài trần → `fg %1` → `Ctrl-C` (130), và ca `bg` đọc tty tự dừng `Stopped (tty input)`.

---

## 8. Ghi nhận Triển khai (2026-12-21)

- **Pha 1 (ABI §42 & Wire):** Đã ghi bản ghi `## 42` trong `docs/abi-boundary-records.md`; thêm `STOP_REASON_{USER,TSTP,TTIN}`, `KernelOp` `31..=35`, `InputOp` `32..=33` trong `libs/abi/src/cell_session.rs` (kích thước wire chuẩn `ObjectRefV1 = 16 B` khớp bảng §4.2); thêm `event_kind::SUSPEND = 11` trong `libs/wire/src/session.rs`; cập nhật pin SHA-256 `libs/abi/src/cell_session.rs` trong `scripts/qemu-phase04-terminal-test.sh`.
- **Pha 2 (Kernel & HAL 3 kiến trúc):** Thêm `TaskState::Stopped`, `paused_heartbeat_remaining` (đơn vị `system_ticks`), `StopReason`, Critical Service Guard (`driver_cell::owns_any_role`), safe stop points tại `Scheduler::push_ready` và biên thoát user-mode của `riscv64`/`riscv32`/`x86_64`/`aarch64` qua `vi_park_if_stopped_from_user` (không chỉnh `kernel/src/task/syscall/{mod,misc,ipc}.rs` nên giữ nguyên 33/33 `tests/rust-std-promotion`), `KernelOp` `31..=35`, `STOP_TTIN` trên `stream_io`, và chấp nhận `child_stdout`/`child_stderr` tách biệt trong `register_receipt`.
- **Pha 3 (`service-input`, `libs/terminal`, `libs/vitui`):** Thêm `Session::suspended` (trần 8), tách `reader_epoch` / `controller_event`, lưu/khôi phục `saved_modes` + `saved_cursor` + `RESIZE`, `SuspendForeground`/`ResumeForeground`, `Ctrl-Z` (`STOP_REASON_TSTP` / `event_kind::SUSPEND`), `STOP_TTIN` trên `PollEvents`, `Operation`/`Pipeline` stop/resume/query_stop, và `TerminalSession::spawn_foreground_isolated` (giữ nguyên `spawn_foreground` cho `phase02-session-parent`).
- **Pha 4 (`app-cellbox` & Tài liệu):** Thêm `RelayScreen::resume_bytes`, `JobState::Stopped(StopReason)`, hợp nhất `BgJobKind::{Pipeline, Foreground}` với thứ tự khóa chặt `SERIAL_SESSION -> HELD -> JOBS`, `Ctrl-Z` (`$? = 148`), `bg`/`fg`/`jobs [-l|-p]`/`kill -STOP|-TSTP|-CONT|-TERM|-KILL|-INT` (giữ zero-IPC cho non-job TID), relay job nền khi chạy lệnh ngoài trần, `ExtRun` `Ctrl-Z`, cập nhật `man.rs`, `docs/cellbox-cli.md`, `docs/security-model.md`, `.agents/TODO.md`.
- **Nghiệm thu Law 1:** Chủ dự án đã duyệt **CP1** và **CP2** ngày 2026-12-21 trên diff `libs/abi/` (SHA-256 `libs/abi/src/cell_session.rs`: `98d985fb70b39ef24e9683a9f35f8d591ea756c857212b9da3d28eea89b3a075`) cùng bộ bằng chứng kiểm thử.
