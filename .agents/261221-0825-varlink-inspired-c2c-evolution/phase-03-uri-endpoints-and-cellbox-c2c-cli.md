---
phase: 3
title: "Locality-Explicit Endpoint URIs and cellbox c2c Typed Pipeline CLI"
status: completed
priority: P1
effort: "8h"
dependencies: [1, 2]
tier: medium
---

# Phase 03: Locality-Explicit Endpoint URIs and `cellbox c2c` Typed Pipeline CLI

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Hiện thực hóa công cụ `cellbox c2c` (tương đương `varlinkctl`) kết nối trực tiếp vào **Typed Record Pipelines** (`Value` / `RowSource`) và bộ định danh **URI tường minh Locality** (`local:`, `node:`, `ssh://`, `guest:`), giúp dev khám phá schema, gọi RPC/streaming cục bộ hoặc xuyên node qua `/bin/cellbox-ssh` mà giữ nguyên wire `postcard` và biên bảo mật zero-network-capability của `/bin/cellbox`.

## Requirements

- **Functional:**
  - **Bộ phân tích Endpoint URI (`libs/wire/src/c2c_uri.rs`):**
    - Hỗ trợ 4 scheme tường minh locality: `local:<service>`, `node:<peer>/<service>` (trả trung thực `NotSupported` mã thoát `75` khi cổng `AC-012` đang đóng), `ssh://<user>@<host>[:port]/<service>`, và `guest:<vm>/<service>`.
    - Ràng buộc từ vựng chống flag-injection tuyệt đối: `service` và `method` bắt buộc khớp `[A-Za-z][A-Za-z0-9_]*` (ký tự đầu tiên phải là chữ cái, cấm dấu `-` đứng đầu!); `user` cấm bắt đầu bằng `-` và chỉ chứa `[A-Za-z0-9._-]`; `host` xác thực qua cùng quy tắc `vissh::args::parse_host` (hỗ trợ cả IPv6 `[::1]`).
  - **Lệnh `cellbox c2c` & Tích hợp Pipeline (`cmd_c2c.rs`, `native_rows.rs`, `typed.rs`, `executor.rs`):**
    - Phân loại chính xác trong `typed.rs`: chỉ các tiểu lệnh sinh bảng bản ghi (`c2c list`, `c2c info`, `c2c call`) đăng ký là `Class::Producer` (khởi tạo qua `cells/tools/cellbox/src/native_rows.rs`); `c2c introspect <uri> [--varlink]` giữ ở `CmdClass::Builtin` để in thẳng văn bản IDL `.varlink` mà không bị ép thành bảng.
    - Mở rộng `CompletionSlot` / `RunFailure` trong `cells/tools/cellbox/src/executor.rs` áp dụng cho **mọi** `Head::Producer` (không chỉ riêng `rg`), đảm bảo mã thoát `0` (`Reply(Ok)`), `1` (`AppError`), `2` (lỗi cú pháp/schema), `75` (`Refused`), `78` (`Uncertain`) truyền nguyên vẹn qua cả pipeline `c2c call ... | where ... | take N`.
    - `c2c call [--more] [--credit N] [--oneway] [--timeout MS] [--auth publickey|password] [--identity KEY_ID] <uri> <method> [KEY=VAL... | --json JSON]`:
      - Ánh xạ hai chiều `Value` ↔ `postcard` theo `MethodDescriptor`; với `--more`, `Drop` của `RowSource` kích hoạt hủy stream bounded 50 ms ngay khi `take N` đủ dòng hoặc nhận `Ctrl-C`.
      - Với `--oneway` trong tiến trình ngắn hạn, gọi `OnewayReaper::flush_bounded` trước khi thoát để bảo toàn attestation.
  - **Cầu nối vận hành `ssh://` an toàn & Cô lập `oneshot.rs`:**
    - Trong chế độ `oneshot.rs` (`oneshot.rs:19-21` cấm sinh tiến trình con), chỉ cho phép URI `local:` và từ chối ngay `ssh://`, `node:`, `guest:` với mã thoát `2`.
    - Trong phiên shell chuẩn, nhánh `ssh://` gọi `/bin/cellbox-ssh` truyền `--` trước `<host>`, làm sạch biến môi trường nội bộ `CELLBOX_*`, và **truyền toàn bộ payload yêu cầu qua `stdin`** tới `c2c call --stdio-rpc` phía đích (tuyệt đối không truyền hex qua argv để không đụng trần `ARGV_COMMAND = 480 B` của `sshd`!).
    - Kiểm tra kép phía nhận: mọi dòng JSONL trả về từ SSH đều được đối chiếu khớp kiểu với `MethodDescriptor` cục bộ (giới hạn AST heap `<= MAX_TABLE_HEAP_BYTES = 512 KiB`, lọc bỏ ký tự điều khiển terminal) và bắt buộc có **cả** bản ghi kết thúc `{"c2c_end":true,"status":...}` trên stdout **lẫn** slot-5 `wire::ssh_completion::CompletionV1`: `Dispatch::NotSent` → `75` (`Refused`); thiếu bản ghi kết thúc hoặc `Dispatch::{MayHaveRun, Accepted}` nhưng đứt kết nối → `78` (`Uncertain`).
  - **Đồng bộ Ledger & Catalog:** Cập nhật đầy đủ `cells/tools/cellbox/src/ledger.rs`, `.agents/261020-1750-cellbox-cli/command-catalog.md`, `oneshot.rs`, `commands.rs`, và `man.rs` (đúng thứ tự bảng chữ cái của `man::PAGES`).
- **Non-functional:** Tuân thủ trần arena `6 MiB` của `cellbox`; giữ nguyên zero-network-capability cho `/bin/cellbox`.

## Architecture

```mermaid
flowchart LR
    CLI["c2c call --more local:diag StreamSeq count=5 | take 2"] --> ADMIT["typed.rs + native_rows.rs<br/>Head::Producer + CompletionSlot"]
    ADMIT -->|"local:"| LOC["Value<->Postcard + C2cStreamReader"]
    ADMIT -->|"ssh://user@host/svc (stdin)"| SSH["/bin/cellbox-ssh + CompletionV1"]
    LOC --> SINK["Typed Pipeline + Exit 0/1/2/75/78"]
    SSH -->|"Schema-Validated JSONL + End Trailer"| SINK
```

## Assumptions

- **Claim:** Slot-5 `wire::ssh_completion::CompletionV1` đã được `cells/tools/cellbox/src/ssh.rs` ghi lại sau mỗi lần chạy `/bin/cellbox-ssh`, cho phép phân biệt chính xác `Dispatch::NotSent` với `MayHaveRun`/`Accepted`.
  **Confidence:** high
  **How to verify:** Kiểm tra `cells/tools/cellbox/src/ssh.rs:176-226` và `libs/wire/src/ssh_completion.rs`.

## Related Files

- Create: `libs/wire/src/c2c_uri.rs`
- Modify: `libs/wire/src/lib.rs`
- Create: `cells/tools/cellbox/src/cmd_c2c.rs`
- Modify: `cells/tools/cellbox/src/main.rs`
- Modify: `cells/tools/cellbox/src/commands.rs`
- Modify: `cells/tools/cellbox/src/native_rows.rs`
- Modify: `cells/tools/cellbox/src/typed.rs`
- Modify: `cells/tools/cellbox/src/executor.rs`
- Modify: `cells/tools/cellbox/src/oneshot.rs`
- Modify: `cells/tools/cellbox/src/ledger.rs`
- Modify: `cells/tools/cellbox/src/man.rs`
- Modify: `.agents/261020-1750-cellbox-cli/command-catalog.md`

## Implementation Steps

1. Cài đặt `C2cUri` trong `libs/wire/src/c2c_uri.rs` với luật từ vựng cấm dấu `-` đầu cho `user`/`service`/`method` và parser host tương thích IPv4/IPv6/domain.
2. Cài đặt bộ dịch `Value <-> postcard`, chế độ `--stdio-rpc` (đọc frame yêu cầu từ stdin, xuất JSONL kèm trailer `c2c_end`), và trình gọi `/bin/cellbox-ssh` kiểm tra `CompletionV1` trong `cells/tools/cellbox/src/cmd_c2c.rs`.
3. Nối `c2c` vào `native_rows.rs`, `typed.rs` (tách `Producer` cho `list|info|call` và `Builtin` cho `introspect`), và tổng quát hóa `CompletionSlot` trong `executor.rs` để bảo toàn mã thoát `75`/`78`.
4. Cập nhật `main.rs`, `commands.rs`, `oneshot.rs` (chặn URI ngoài `local:`), `ledger.rs`, `man.rs` (theo thứ tự chữ cái) và `.agents/261020-1750-cellbox-cli/command-catalog.md`.
5. Viết unit tests cho `C2cUri` (chặn `-p`, `--json`, ký tự shell meta), pipeline `c2c list | where ...`, early-cancel `take 2`, bảo toàn mã thoát `75`/`78` qua pipeline, cắt đứt luồng `ssh://` thiếu trailer `c2c_end` báo `78`, và toàn bộ tripwire tests của `ledger`/`man`/`oneshot`.

## Success Criteria

- [x] `cargo test --locked -p wire -p app-cellbox` và `cargo clippy -p app-cellbox --features shell_test -- -D warnings` PASS 100% (bao gồm mọi tripwire của `ledger.rs`, `oneshot.rs`, `man::PAGES`).
- [x] `c2c call ...` trả `Refused` hoặc `Uncertain` vẫn giữ đúng `$? = 75` hoặc `78` kể cả khi đứng đầu một typed pipeline; luồng `ssh://` đứt ngang trước `c2c_end` không bao giờ báo khống `0`.
- [x] Mọi nỗ lực truyền `-flag` vào `user`/`host`/`service`/`method` hoặc gọi `ssh://` từ `oneshot` đều bị từ chối với mã thoát `2`.

## Security Considerations

Truyền đối số qua `stdin` kết hợp `--` trước `<host>`, cấm dấu `-` đứng đầu định danh, kiểm tra cứng schema + trần `512 KiB` trên dữ liệu trả về từ SSH và lọc ký tự escape ANSI giúp triệt tiêu hoàn toàn nguy cơ flag injection, OOM arena và terminal/pipeline poisoning từ node từ xa.

## Risk Notes

- Trong môi trường host unit test (`shell_test`), `cmd_c2c` gắn sẵn in-process mock provider cho `local:diag` khi syscall `LookupServiceBound` không chạy trên kernel thật, giúp test tất định 100% các nhánh `Reply`, `Refused (75)`, `Uncertain (78)` và `--more`.

## Deviation Log

None.
