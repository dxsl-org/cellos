---
phase: 5
title: "Tier 3: cellproof CLI, MCP Server, Keyring-Signed spec.lock & Universal Agent Kit"
status: planned
priority: P1
effort: "6h"
dependencies: [2, 3]
tier: medium
---

# Phase 05: Tier 3 — `cellproof` CLI, MCP Server, Signed `spec.lock` & Universal Agent Kit

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Đóng gói **Tầng 3 (`cellproof-cli`)** để biến CellProof thành công cụ chứng minh toán học dùng chung cho **mọi AI Coding Agent** (Claude Code, Cursor, Codex, OpenCode, Antigravity, v.v.) ngoài hệ sinh thái Cellos và Haily.

Trọng tâm bảo mật của pha này là giải quyết lỗ hổng đặc thù của các agent phổ thông: khác với Cellos (cưỡng chế VFS capability) và Haily (cưỡng chế qua `gates.rs` + shadow-git revert), các agent ngoài chạy chung quyền shell của người dùng và có thể tự chạy `bash` để sửa `spec.lock`. Vì vậy Phase 05 triển khai **chữ ký Ed25519 lưu khóa trong OS Keyring + xác nhận TTY trực tiếp** trên `spec.lock`, kết hợp với MCP server chỉ đọc/kiểm chứng và bộ `PreToolUse` hook mẫu.

## Requirements

- **Functional:**
  - **CLI chuẩn tắc (`cellproof` binary):**
    - `cellproof init <lang> [dir]`: Khởi tạo khung `.agents/specs/` và cấu hình mẫu.
    - `cellproof lock-spec <spec.toml> [--out spec.lock] [--sign]`: Khóa đặc tả; khi bật `--sign` (mặc định cho môi trường agent bên ngoài), **bắt buộc đọc xác nhận từ terminal điều khiển thực sự của con người** (`/dev/tty` trên Unix, `CONIN$` trên Windows — từ chối cứng nếu stdin bị pipe hoặc không phải TTY!) rồi ký `spec.lock` bằng khóa Ed25519 lưu trong OS Keyring (hoặc khóa dự án riêng), xuất kèm public key `.cellproof/maintainer.pub`.
    - `cellproof verify-lock <spec.lock> [--pubkey ...]`: Xác thực chữ ký và hash của toàn bộ đặc tả.
    - `cellproof scan [--lang ...] [--json] <files...>`: Quét Anti-Cheat + Subset (`< 1 ms`, không cần cài solver).
    - `cellproof verify <entry> --spec <spec> --lock <lock> [--runner local|wsl|docker] [--strict-spec] [--allow-partial] [--json]`: Chạy toàn bộ đường ống kiểm chứng, trả về JSON cấu trúc hóa kèm `CounterexampleRecord` cho vòng lặp CEGIS của AI.
    - `cellproof explain-spec <spec.toml> [--json]`: Dùng Z3/AST sinh **2–3 bộ giá trị đầu vào biên cụ thể** (positive witnesses + boundary cases) giúp con người không chuyên toán hình thức vẫn duyệt được đặc tả trước khi bấm ký `lock-spec`.
    - `cellproof receipt <receipt.json|elf> [--require V1..V4] [--allow-partial] [--json]`: Kiểm tra độ tươi mới (`freshness`) và cấp độ đảm bảo.
    - `cellproof daemon`: Worker `CPW1` (từ Phase 04).
    - `cellproof mcp`: MCP Server (JSON-RPC 2025-06-18 qua stdio).
  - **MCP Server (`cellproof mcp`) — Tách quyền cứng:**
    - Chỉ expose 4 tool an toàn cho AI gọi:
      1. `proof_scan`: Quét Anti-Cheat & Subset cục bộ (`< 1 ms`).
      2. `proof_verify`: Chạy kiểm chứng theo `spec.lock` đã ký và trả về verdict + `CounterexampleRecord`.
      3. `proof_check_receipt`: Kiểm tra `ProofReceipt` có còn tươi (`freshness`) hay đã `StaleSource`.
      4. `proof_explain_spec`: Sinh ví dụ biên từ đặc tả để trình bày cho người dùng duyệt.
    - **Nguyên tắc bất di bất dịch:** Tuyệt đối **KHÔNG** expose `lock-spec` hay bất kỳ thao tác ký/sửa `spec.lock` nào lên MCP!
  - **Universal Agent Kit (`cellproof/skills/cellproof/`):**
    - `SKILL.md`: Quy chuẩn tự sửa CEGIS đa ngôn ngữ (Rust/Verus, Monty-Python/CrossHair, C/C++/ESBMC, Zig/Lean 4, Pure TS), tổng quát hóa từ `docs/ai-skills/cellproof/SKILL.md` (bỏ đường dẫn cứng `/data/hypha/`).
    - `hooks/claude-code-pre-tool-use.sh`: Mẫu `PreToolUse` hook cho Claude Code chặn mọi lệnh ghi vào `.agents/specs/**` và `spec.lock`.
    - `hooks/haily-hooks.json`: Mẫu hook tương thích `crates/haily-core/src/hooks/` của Haily.
    - `hooks/git-pre-commit.sh`: Git hook từ chối commit nếu file nguồn có `ProofReceipt` đi kèm bị `StaleSource` hoặc chữ ký `spec.lock` không hợp lệ.
- **Non-functional:** Một binary tĩnh duy nhất, chạy tức thì trên Windows/macOS/Linux; đầu ra `--json` ổn định schema (v1).

## Architecture

```text
cellproof/
├── crates/cellproof-cli/
│   ├── Cargo.toml                 # clap, serde_json, keyring (optional), ed25519-dalek
│   └── src/
│       ├── main.rs
│       ├── cmd_scan.rs
│       ├── cmd_verify.rs
│       ├── cmd_lock.rs            # Interactive TTY /dev/tty & CONIN$ + Ed25519 sign
│       ├── cmd_explain.rs         # Z3 witness generator for human spec review
│       ├── cmd_receipt.rs
│       ├── daemon.rs              # CPW1 TCP + watch-dir server
│       └── mcp.rs                 # Stdio JSON-RPC MCP server (4 read/verify tools only)
└── skills/cellproof/
    ├── SKILL.md
    └── hooks/
        ├── claude-code-pre-tool-use.sh
        ├── haily-hooks.json
        └── git-pre-commit.sh
```

## Related Files

- Create: `cellproof/crates/cellproof-cli/Cargo.toml`
- Create: `cellproof/crates/cellproof-cli/src/{main,cmd_scan,cmd_verify,cmd_lock,cmd_explain,cmd_receipt,mcp}.rs`
- Create: `cellproof/skills/cellproof/SKILL.md`
- Create: `cellproof/skills/cellproof/hooks/{claude-code-pre-tool-use.sh,haily-hooks.json,git-pre-commit.sh}`
- Modify: `cellproof/Cargo.toml` (thêm `crates/cellproof-cli` vào `members`)

## Implementation Steps

1. Hoàn thiện toàn bộ subcommand của `cellproof-cli` (`init`, `scan`, `verify`, `receipt`, `explain-spec`, `verify-lock`).
2. Cài đặt `cmd_lock.rs`: cưỡng chế đọc xác nhận trực tiếp từ controlling TTY (`/dev/tty` / `CONIN$`), từ chối nếu chạy không tương tác (trừ chế độ CI explicit `--key-file`), ký Ed25519 và ghi `spec.lock` + chữ ký chuẩn tắc.
3. Cài đặt `mcp.rs` theo chuẩn JSON-RPC 2025-06-18 stdio (`initialize`, `tools/list`, `tools/call`, `notifications/cancelled`), viết unit test khẳng định `tools/list` không bao giờ chứa tool sửa/ký spec.
4. Soạn `skills/cellproof/SKILL.md` và 3 file hook mẫu; kiểm tra hoạt động thực tế của `git-pre-commit.sh` và `claude-code-pre-tool-use.sh`.

## Verification & Success Criteria

- [ ] `cargo test --manifest-path cellproof/Cargo.toml -p cellproof-cli` PASS 100%.
- [ ] Thử nghiệm đối kháng: chạy `echo y | cellproof lock-spec foo.spec.toml --sign` bị từ chối cứng vì không phải interactive TTY; tự sửa 1 byte trong `spec.lock` bằng shell khiến `cellproof verify` trả về `SecurityRefused: InvalidSpecLockSignature`.
- [ ] `cellproof mcp` phản hồi chuẩn `initialize` và `tools/list` (chỉ đúng 4 tool `proof_scan`, `proof_verify`, `proof_check_receipt`, `proof_explain_spec`).
- [ ] `cellproof explain-spec` sinh ra tối thiểu 2 ví dụ biên dễ hiểu cho người dùng từ một file `spec.toml` mẫu.

## Security Considerations

- Không lưu private key ký `spec.lock` ở dạng plain text trong thư mục repo (nơi AI có quyền `fs_read`). Luôn lưu trong OS Keyring (Windows Credential Manager / macOS Keychain / Linux Secret Service) hoặc khóa phần cứng/biến CI ngoài repo.
- Mọi kết quả từ `proof_verify` trả về qua MCP đều phải giới hạn dung lượng (≤ 32 KiB) để tránh làm tràn context window của agent.

## Risk Notes

- Trên môi trường WSL2 headless không chạy `gnome-keyring`/`dbus`, crate `keyring` có thể không có backend mặc định. Mitigation: hỗ trợ fallback tường minh `--key-env` hoặc file khóa nằm ngoài workspace người dùng có quyền `0600` (chỉ dùng khi người dùng cấu hình chủ động, không tự động lưu vào repo).

## Deviation Log

None.
