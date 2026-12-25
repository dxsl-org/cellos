---
phase: 5
title: "Tier 3: cellproof CLI, Passphrase/SSH-Signed spec.lock, Universal Agent Hooks & Optional Pinned MCP"
status: planned
priority: P1
effort: "6h"
dependencies: [2, 3]
tier: medium
---

# Phase 05: Tier 3 — `cellproof` CLI, Passphrase/SSH-Signed `spec.lock`, Universal Agent Hooks & Optional Pinned MCP

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Đóng gói **Tầng 3 (`cellproof-cli`)** theo mô hình **CLI-First + Cổng Cưỡng Chế Độc Lập (Independent Harness/Git Gates)** để biến CellProof thành công cụ chứng minh toán học dùng chung cho **mọi AI Coding Agent** (Claude Code, Cursor, Codex, OpenCode, Antigravity, v.v.) ngoài hệ sinh thái Cellos và Haily (riêng Cellos và Haily nhúng thẳng crate Rust ở Tầng 1–2, **không qua MCP**).

Trọng tâm bảo mật của pha này xử lý dứt điểm hai lỗ hổng cổ điển của các agent có quyền `bash` cùng UID người dùng:
1. **Không dựa vào `/dev/tty` (`y/n`) hay OS Keyring mở tự động cho cùng UID:** Một tiến trình do AI spawn qua `bash` có thể dùng `pty.fork()` tạo controlling pseudo-TTY giả để lừa `/dev/tty`, hoặc gọi `secret-tool`/`security`/`CredRead` đọc trộm private key từ login keyring đang mở khóa. Do đó `cellproof lock-spec --sign` bắt buộc dùng **khóa Ed25519 mã hóa passphrase** (Argon2id + AEAD + `zeroize`) hoặc **OpenSSH/FIDO2 (`ssh-keygen -Y sign` với touch phần cứng / `ssh-agent -c`)**.
2. **Không đặt niềm tin vào lệnh CLI mà AI tự gõ (AI có thể tự truyền `--allow-partial` hay `--spec` giả):** AI dùng CLI trong vòng lặp CEGIS (0 tốn token schema MCP, không chết timeout 60s), còn **chốt chặn chống vượt mặt** nằm ở các cổng độc lập do **Harness/Git/CI** gọi với cờ cố định (`PreToolUse`, **`Stop`/`TaskCompleted` hook**, `git pre-commit`, và CI). `cellproof mcp` chỉ giữ như một **Cargo feature tùy chọn cực mỏng (`--features mcp`, ~150 LOC)** cho IDE không có hook mạnh, trong đó Host phải ghim cứng `--project-root`, `--lock`, `--pubkey`, `--strict-spec` ngay lúc khởi chạy server.

## Requirements

- **Functional:**
  - **CLI chuẩn tắc (`cellproof` binary):**
    - `cellproof init <lang> [dir]`: Khởi tạo khung `.agents/specs/`, `.cellproof/` và cấu hình mẫu.
    - `cellproof keygen [--out ~/.config/cellproof/signing.key.enc] [--pubkey .cellproof/maintainer.pub]`: Sinh cặp khóa Ed25519; private key được mã hóa bằng **passphrase do con người nhập** (Argon2id + ChaCha20Poly1305/AES-GCM, tắt echo, xóa sạch bộ nhớ bằng `zeroize`) và lưu ngoài thư mục repo với quyền `0600`; xuất public key `.cellproof/maintainer.pub` để commit vào repo.
    - `cellproof lock-spec <spec.toml> [--out spec.lock] [--sign] [--ssh-key <key>]`: Khóa đặc tả và ký mật mã theo 2 chế độ an toàn trước tiến trình cùng UID:
      1. **Passphrase-encrypted Ed25519 keyfile (mặc định):** Đọc passphrase trực tiếp không echo để giải mã `~/.config/cellproof/signing.key.enc`, ký `spec.lock`, rồi `zeroize` key ngay lập tức (không bao giờ lưu plaintext key trong repo hay auto-unlocked OS Keyring).
      2. **OpenSSH/FIDO2 (`--ssh-key`):** Ủy quyền ký qua `ssh-keygen -Y sign -n cellproof-spec-lock` (hỗ trợ FIDO2 hardware touch `-O Touch-Required` hoặc `ssh-agent -c` yêu cầu xác nhận vật lý).
    - `cellproof verify-lock <spec.lock> --pubkey <.cellproof/maintainer.pub>`: Xác thực chữ ký Ed25519/SSH và SHA-256 của toàn bộ đặc tả (fail-closed nếu thiếu public key hoặc chữ ký sai).
    - `cellproof scan [--lang ...] [--json] <files...>`: Quét Anti-Cheat + Subset (`< 1 ms`, không cần cài solver).
    - `cellproof verify <entry> --spec <spec> --lock <lock> [--pubkey <pub>] [--runner local|wsl|docker] [--strict-spec] [--allow-partial] [--json]`: Chạy toàn bộ đường ống kiểm chứng, trả về JSON cấu trúc hóa kèm `CounterexampleRecord` cho vòng lặp CEGIS của AI.
    - `cellproof explain-spec <spec.toml> [--json]`: Dùng Z3/AST sinh **2–3 bộ giá trị đầu vào biên cụ thể** (positive witnesses + boundary cases) giúp con người không chuyên toán hình thức vẫn duyệt được đặc tả trước khi nhập passphrase ký `lock-spec`.
    - `cellproof receipt <receipt.json|elf> [--lock <spec.lock> --pubkey <pub>] [--require V1..V4] [--allow-partial] [--json]`: Kiểm tra độ tươi mới (`freshness`), chữ ký `spec.lock` gốc, và cấp độ đảm bảo.
    - `cellproof daemon`: Worker `CPW1` (từ Phase 04).
    - `cellproof mcp --project-root <DIR> --lock <SPEC_LOCK> --pubkey <PUBKEY> [--strict-spec]` *(chỉ biên dịch khi bật Cargo feature tùy chọn `--features mcp`)*: Thin JSON-RPC 2025-06-18 stdio adapter (~150 LOC).
  - **Optional Host-Pinned MCP Server (`--features mcp`) — Khóa cứng tham số từ phía Host:**
    - Không bật mặc định trong lõi, không coi là hàng rào bảo mật duy nhất khi agent vẫn có tool `Bash`.
    - Bắt buộc nhận `--project-root`, `--lock`, `--pubkey` (và mặc định bật `--strict-spec`, từ chối `PartialVerified` trừ khi Host chủ động cấu hình) qua tham số khởi động server do Host kiểm soát.
    - Chỉ expose 4 tool chỉ đọc/kiểm chứng (`proof_scan`, `proof_verify`, `proof_check_receipt`, `proof_explain_spec`); **tuyệt đối KHÔNG expose `lock-spec` và schema JSON-RPC KHÔNG có trường `lock_path`, `pubkey`, `strict_spec`, hay `allow_partial`** để AI không thể hạ chuẩn qua tham số gọi tool.
  - **Universal Agent Kit (`cellproof/skills/cellproof/`):**
    - `SKILL.md`: Quy chuẩn vòng lặp CEGIS **CLI-first** (`cellproof scan`, `cellproof verify --json`) đa ngôn ngữ (Rust/Verus, Monty-Python/CrossHair, C/C++/ESBMC, Zig/Lean 4, Pure TS `bigint`/`boolean`), tổng quát hóa từ `docs/ai-skills/cellproof/SKILL.md` (bỏ đường dẫn cứng `/data/hypha/`).
    - `hooks/claude-code-pre-tool-use.sh`: Mẫu `PreToolUse` hook chặn mọi lệnh ghi/sửa/shell redirection chạm vào `.agents/specs/**`, `.cellproof/**`, `.git/hooks/**`, và cấu hình hook của agent (`.claude/**`).
    - `hooks/agent-stop-verify-gate.sh` (**Cổng `Stop` / `TaskCompleted` chống vượt mặt**): Do Harness agent tự động kích hoạt trước khi cho AI kết thúc nhiệm vụ; gọi trực tiếp `cellproof verify-lock` + `cellproof receipt --require V2` với `--pubkey .cellproof/maintainer.pub` cố định (không truyền `--allow-partial`). Mọi trò lách luật AI làm trong lượt `bash` (tự thêm `--allow-partial`, verify file tạm `/tmp`, in JSON giả, hoặc né không chạy verify) đều bị chặn đứng tại đây!
    - `hooks/haily-hooks.json`: Mẫu hook tương thích `crates/haily-core/src/hooks/` của Haily.
    - `hooks/git-pre-commit.sh`: Git hook từ chối commit nếu `spec.lock` sai chữ ký `.cellproof/maintainer.pub` hoặc bất kỳ file nguồn nào có `ProofReceipt` bị `StaleSource` / thiếu chứng minh.
- **Non-functional:** Một binary tĩnh duy nhất, chạy tức thì trên Windows/macOS/Linux (**0 phụ thuộc C/DBus OS keyring**); đầu ra `--json` ổn định schema (v1).

## Architecture

```text
cellproof/
├── crates/cellproof-cli/
│   ├── Cargo.toml                 # clap, serde_json, ed25519-dalek, argon2, chacha20poly1305, zeroize; optional feature `mcp`
│   └── src/
│       ├── main.rs
│       ├── cmd_scan.rs
│       ├── cmd_verify.rs
│       ├── cmd_lock.rs            # Passphrase-encrypted Ed25519 (Argon2id+AEAD) & ssh-keygen -Y sign
│       ├── cmd_explain.rs         # Z3 witness generator for human spec review
│       ├── cmd_receipt.rs
│       ├── daemon.rs              # CPW1 TCP + watch-dir server
│       └── mcp.rs                 # #[cfg(feature = "mcp")] thin host-pinned stdio JSON-RPC adapter (~150 LOC)
└── skills/cellproof/
    ├── SKILL.md
    └── hooks/
        ├── claude-code-pre-tool-use.sh
        ├── agent-stop-verify-gate.sh
        ├── haily-hooks.json
        └── git-pre-commit.sh
```

## Related Files

- Create: `cellproof/crates/cellproof-cli/Cargo.toml`
- Create: `cellproof/crates/cellproof-cli/src/{main,cmd_scan,cmd_verify,cmd_lock,cmd_explain,cmd_receipt,mcp}.rs`
- Create: `cellproof/skills/cellproof/SKILL.md`
- Create: `cellproof/skills/cellproof/hooks/{claude-code-pre-tool-use.sh,agent-stop-verify-gate.sh,haily-hooks.json,git-pre-commit.sh}`
- Modify: `cellproof/Cargo.toml` (thêm `crates/cellproof-cli` vào `members`)

## Implementation Steps

1. Hoàn thiện toàn bộ subcommand của `cellproof-cli` (`init`, `keygen`, `scan`, `verify`, `receipt`, `explain-spec`, `verify-lock`).
2. Cài đặt `cmd_lock.rs`: hỗ trợ (a) sinh & dùng khóa Ed25519 mã hóa passphrase (Argon2id + AEAD + `zeroize`, lưu ngoài repo `0600`) đọc passphrase không echo, và (b) ký qua `ssh-keygen -Y sign` (FIDO2/hardware touch hoặc `ssh-agent -c`), cộng với `verify-lock` kiểm chứng offline bằng `.cellproof/maintainer.pub`.
3. Cài đặt `mcp.rs` sau `#[cfg(feature = "mcp")]` (~150 LOC) theo chuẩn JSON-RPC 2025-06-18 stdio (`initialize`, `tools/list`, `tools/call`, `notifications/cancelled`), bắt buộc nhận `--project-root`, `--lock`, `--pubkey`, `--strict-spec` từ cấu hình Host lúc khởi động, và viết unit test khẳng định `tools/list` không chứa `lock-spec` và schema đầu vào không cho phép truyền `allow_partial` / `pubkey` / `lock_path`.
4. Soạn `skills/cellproof/SKILL.md` (CLI-first CEGIS) và 4 file hook mẫu (`claude-code-pre-tool-use.sh`, `agent-stop-verify-gate.sh`, `haily-hooks.json`, `git-pre-commit.sh`); kiểm tra thực tế cả kịch bản tích cực lẫn đối kháng.

## Verification & Success Criteria

- [ ] `cargo test --manifest-path cellproof/Cargo.toml -p cellproof-cli` và `--features mcp` đều PASS 100%.
- [ ] Thử nghiệm đối kháng 1 (chống `pty.fork()` & sửa `spec.lock`): một script Python tự cấp pseudo-TTY (`pty.fork()`) nhưng không biết passphrase của con người bị `cellproof lock-spec --sign` từ chối cứng; tự sửa 1 byte trong `spec.lock` bằng shell khiến `cellproof verify-lock` và `cellproof verify` trả về `SecurityRefused: InvalidSpecLockSignature`.
- [ ] Thử nghiệm đối kháng 2 (chống AI tự truyền cờ lách CLI): AI chạy `cellproof verify --allow-partial` hoặc bỏ qua bước verify trong phiên làm việc vẫn bị `hooks/agent-stop-verify-gate.sh` và `hooks/git-pre-commit.sh` chặn đứng (`exit != 0`) vì các gate này do Harness/Git gọi với `--pubkey` và chính sách cố định.
- [ ] Thử nghiệm đối kháng 3 (`--features mcp`): `cellproof mcp` chỉ expose đúng 4 tool (`proof_scan`, `proof_verify`, `proof_check_receipt`, `proof_explain_spec`) và từ chối mọi yêu cầu JSON-RPC cố gắng chèn `allow_partial`, `pubkey` khác, hoặc `lock_path` ngoài cấu hình Host đã ghim.
- [ ] `cellproof explain-spec` sinh ra tối thiểu 2 ví dụ biên dễ hiểu cho người dùng từ một file `spec.toml` mẫu.

## Security Considerations

- **Mô hình đe dọa cùng UID:** Tuyệt đối không lưu private key ở dạng plaintext trong thư mục repo và không dựa vào OS Keyring mở tự động cho cùng UID (vì bất kỳ lệnh `bash` nào của AI chạy cùng UID đều có thể đọc trộm qua `secret-tool`/`security`/`CredRead`, và `pty.fork()` có thể giả lập `/dev/tty`). Bí mật ký phải nằm ngoài tầm đọc tự động của UID (passphrase con người nhập hoặc xác nhận chạm phần cứng FIDO2/SSH).
- **Bảo vệ cấu hình Hook:** `PreToolUse` hook phải khóa luôn chính thư mục hook và `.cellproof/maintainer.pub` để AI không thể tự sửa public key hoặc vô hiệu hóa `agent-stop-verify-gate.sh` trong phiên làm việc; đồng thời `git pre-commit` + CI làm tuyến phòng thủ độc lập cuối cùng.
- Mọi kết quả từ `proof_verify` (CLI `--json` và MCP) đều giới hạn dung lượng (≤ 32 KiB) để tránh làm tràn context window của agent.

## Risk Notes

- Với nhóm dự án chưa muốn quản lý passphrase riêng cho `cellproof`, chế độ `--ssh-key` (`ssh-keygen -Y sign`) tái sử dụng ngay SSH/FIDO2 key sẵn có của developer và hỗ trợ `allowed_signers` quen thuộc trên Git/CI mà không cần cài thêm bất kỳ dịch vụ keyring nền nào (chạy sạch trên WSL2 headless, Linux server, macOS và Windows).

## Deviation Log

None.
