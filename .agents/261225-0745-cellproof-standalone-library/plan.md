---
title: "CellProof Standalone: 3-Tier Rust Formal Verification Library for Cellos, Haily, and Universal AI Agents"
description: "Consolidate and extract CellProof from mixed Rust/Python scripts into a standalone, zero-C-FFI, 3-tier Rust workspace (cellproof-core no_std, cellproof-engine std, cellproof-cli + independent harness/git hooks + optional pinned MCP) consumable by Cellos, Haily desktop, and any external AI coding agent."
status: planned
priority: P1
effort: 42h
branch: lipos-sync
tags: [feature, formal-verification, standalone-library, security, ai-agents, cli, mcp]
blockedBy: []
blocks: []
created: 2026-12-25
---

# CellProof Standalone Implementation Plan

## Overview

Chuẩn hóa, làm chín và tách **CellProof** từ trạng thái hiện tại (đang chia đôi giữa Rust `no_std` ở `libs/wire`, `cellbox`, `hypha-tool-spec` và ~3.500 dòng Python ở `scripts/cellproof/` + `tools/cellproof-daemon/`) thành một **workspace thư viện Rust độc lập 3 tầng (`cellproof/`)** thuần Safe Rust (`#![forbid(unsafe_code)]`, **0 static C/C++ FFI**).

Chiến lược triển khai bám sát tiền lệ đã chứng minh hiệu quả của [viui-standalone](../261209-2003-viui-standalone/plan.md):
1. **Chín nội bộ trước khi tách repo:** Xây dựng và hợp nhất toàn bộ 3 tầng dưới `cellproof/` ngay trong cây Cellos, xóa bỏ sự trùng lặp/lệch chuẩn giữa Rust và Python, bổ sung các lớp phòng thủ còn thiếu (`WeakSpec` mutation sanity, chữ ký mật mã cho `spec.lock` trước các agent có quyền shell tự do).
2. **Chứng minh độc lập qua CI out-of-tree gate:** Chạy `scripts/check-cellproof-standalone.sh` sao chép `cellproof/` ra ngoài repo Cellos để bảo đảm 0 phụ thuộc ngược vào `libs/abi`, `libs/types`, `libs/wire`, build sạch cho cả bare-metal `no_std` lẫn Windows/macOS/Linux.
3. **Tách repo & gắn vào Haily + mọi AI Agent:** Sau khi cổng độc lập xanh 100%, tách `cellproof/` bằng `git subtree split` để **Haily** (`D:\haily`) và **Cellos** nhúng trực tiếp `cellproof-core` + `cellproof-engine` (không qua MCP), còn mọi AI Agent bên ngoài (Claude Code, Cursor, Codex, OpenCode, Antigravity) dùng theo mô hình **CLI-First + `SKILL.md` + Cổng Hook/Git cưỡng chế độc lập (`PreToolUse`, `Stop`/`TaskCompleted`, `git pre-commit`, CI)**, kèm adapter tùy chọn `cellproof mcp` (`--features mcp`) bị Host ghim cứng cấu hình.

---

## 3-Tier Architecture

```mermaid
flowchart TD
  subgraph T1["Tier 1: cellproof-core (no_std + alloc, #![forbid(unsafe_code)], default = 0 crypto/JSON deps)"]
    WIRE["wire (CPW1 v1 binary codec)"]
    RECEIPT["receipt (64B .note.cellproof CPRF; +receipt-json canonical ASCII JSON & SHA-256)"]
    AC["anticheat (6-lang comment/string strippers + Layer-1 & Layer-2 parsers)"]
    SUB["subsets (Verifiable Subsets preflight < 1ms; ts_pure: bigint/boolean only)"]
    VAC_AST["vacuity_ast (Pure-Rust boundary witness + WeakSpec check)"]
    SPEC["spec_guard (Configurable SpecRoot + spec.lock; +signing Ed25519/HMAC)"]
  end

  subgraph T2["Tier 2: cellproof-engine (std, Pure Safe Rust, Windows/macOS/Linux, 0 libz3 FFI)"]
    RUNNER["runner (CommandRunner: Host Sandbox / WSL2 / Container / CPW1)"]
    BGUARD["bundle_guard (RT-03: block build.rs, proc-macro, symlinks, traversal)"]
    VAC_SMT["vacuity_smt (SMT-LIB2 over z3 -in + Mutation Sanity WeakSpec Gate)"]
    FRESH["freshness (Filesystem Merkle SHA-256 & StaleSource/StaleSpec checks)"]
    MANUAL["manual_fallback (residuals.toml 1-to-1 + lean --trust=0 + leanchecker replay)"]
    ADAPT["adapters (Verus, Kani, CrossHairMonty, CN, ESBMC, Zean, Pure-Rust ELF64+iced-x86 V4, TsPureSmt)"]
  end

  subgraph T3["Tier 3: cellproof-cli (CLI-First + Independent Harness Gates + Optional Pinned MCP)"]
    CLI["cellproof CLI (init, lock-spec --sign [passphrase/SSH-FIDO2], verify-lock, scan, verify, receipt, explain-spec)"]
    DAEMON["cellproof daemon (Rust CPW1 TCP + watch-dir, replaces server.py)"]
    MCP["cellproof mcp (optional --features mcp, host-pinned --lock/--pubkey/--strict-spec, 4 read/verify tools)"]
    KIT["skills/cellproof (SKILL.md + PreToolUse, Stop/TaskCompleted & Git pre-commit gates)"]
  end

  CELLOS["Cellos (libs/wire, cellbox, hypha-tool-spec)"] --> T1
  CELLOS_W["Cellos Worker / QEMU Lanes"] --> DAEMON
  HAILY["Haily Desktop (haily-tools code_run Monty + haily-core gates.rs + /goal)"] --> T1
  HAILY --> T2
  EXT["External AI Agents (Claude Code, Cursor, Codex, Antigravity)"] --> CLI
  EXT --> KIT
  EXT -. "optional (MCP-only IDEs)" .-> MCP
  T2 --> T1
  T3 --> T2
  T3 --> T1
```

---

## Phases

| Phase | Name | Effort | Tier | Checkpoint | Status |
|------:|------|-------:|------|:----------:|--------|
| 01 | [Tier 1: `cellproof-core` (`no_std` Anti-Cheat, Subsets, Receipt, Wire & Spec-Guard)](./phase-01-cellproof-core-nostd.md) | 8h | thinking | Slice A | planned |
| 02 | [Tier 2: `cellproof-engine` (Cross-Platform Runner, SMT-LIB2 Vacuity/Mutation, Freshness & Kernel Replay)](./phase-02-cellproof-engine-std.md) | 8h | thinking | — | planned |
| 03 | [Multi-Language Verifier Adapters, Monty-Python Shared Core & ELF64 V4](./phase-03-verifier-adapters-and-v4.md) | 8h | thinking | Slice B | planned |
| 04 | [Cellos In-Tree Consumer Migration & Rust `CPW1` Worker Daemon](./phase-04-cellos-migration-and-rust-daemon.md) | 6h | medium | — | planned |
| 05 | [Tier 3: `cellproof` CLI, Passphrase/SSH-Signed `spec.lock`, Universal Agent Hooks & Optional Pinned MCP](./phase-05-cli-mcp-and-universal-agent-kit.md) | 6h | medium | — | planned |
| 06 | [Out-of-Tree Standalone CI Gate, Repository Split & Haily Integration Blueprint](./phase-06-standalone-gate-and-haily-handoff.md) | 6h | thinking | Slice C | planned |

**Dependencies:** `01 → 02 → 03 → 04 → 06` và `02, 03 → 05 → 06`.

---

## Owner & Architectural Decisions (D1–D5)

- **D1 — In-tree staging first, repo split after standalone gate:** Toàn bộ 3 crate nằm dưới `cellproof/` trong repo Cellos trong suốt kế hoạch này (tương tự `viui-standalone` D2). Chỉ tách sang repo git độc lập và tích hợp vào Haily sau khi `scripts/check-cellproof-standalone.sh` xanh liên tục trên CI.
- **D2 — Permissive Dual License (`Apache-2.0 OR MIT`):** Cả 3 crate `cellproof-core`, `cellproof-engine`, `cellproof-cli` mang giấy phép `Apache-2.0 OR MIT` (giữ nguyên ghi nhận nguồn `SPDX-License-Identifier: Apache-2.0` cho `wire.rs` tách từ `libs/wire/src/verify.rs`), tương thích hoàn toàn với `docs/decisions/0030-license-model-and-copyleft-boundary.md`, `LICENSING.md`, `deny.toml` của Cellos và mô hình đóng gói của Haily.
- **D3 — Zero Static C/C++ FFI Link Tax:** Tuyệt đối không link tĩnh `z3-sys` / `libz3` hay LLVM C++ vào `cellproof-core` hoặc `cellproof-engine`. Giao tiếp Z3 bằng chuẩn văn bản **SMT-LIB2** qua tiến trình con `z3 -in` và điều phối bộ giải qua trait `CommandRunner` (Host / WSL2 / Container / `CPW1`). Điều này đảm bảo `haily-daemon` biên dịch nhanh, gọn, không làm hỏng `scripts/cargo-ecore.ps1`, `scripts/check-macos.sh` (`zig cc`) hay NSIS/DMG installer.
- **D4 — Law 1 & C2C Reflection Decoupling:** `libs/wire/src/verify.rs` trở thành lớp re-export mỏng `pub use cellproof_core::wire::*;` trong khi `libs/wire/src/verify_schema.rs` (`C2C_DESCRIPTOR` phụ thuộc `types::c2c::RetryClass`) ở lại `libs/wire/`. **0 byte thay đổi** đối với `libs/abi/`, `libs/types/` và `kernel/` (không chạm Law 1 và khóa `CELL-CONTRACT-0024`).
- **D5 — CLI-First + Passphrase/SSH-FIDO2 Signed `spec.lock` + Independent Harness Gates (Optional Host-Pinned MCP):** Khác với Cellos (cưỡng chế VFS capability qua `hypha-tool-fs`) và Haily (cưỡng chế qua `tool_call/gates.rs` + shadow-git post-checkpoint revert + `goal_check` — **cả hai nhúng thẳng crate Rust, không đi qua MCP**), các agent ngoài như Claude Code/Cursor có quyền chạy `bash` trên cùng UID người dùng. Một tiến trình AI cùng UID có thể qua mặt `/dev/tty` bằng `pty.fork()` và đọc trộm khóa từ OS Keyring đang mở khóa (`secret-tool`/`security`/`CredRead`), đồng thời có thể tự chọn cờ `--allow-partial` hay `--spec` giả khi tự chạy CLI. Do đó:
  1. `cellproof lock-spec --sign` ký bằng **bí mật mà tiến trình cùng UID không tự đọc được**: (a) khóa Ed25519 mã hóa **passphrase** (Argon2id + AEAD + `zeroize`, lưu ngoài workspace tại `~/.config/cellproof/signing.key.enc`), hoặc (b) **OpenSSH/FIDO2 (`ssh-keygen -Y sign` có touch phần cứng / `ssh-agent -c`)**, xác thực offline bằng `.cellproof/maintainer.pub` và trên CI.
  2. **Cổng cưỡng chế chống AI vượt mặt không đặt ở lệnh AI tự gõ**, mà đặt ở **Independent Harness/Git Gates** (`PreToolUse`, **`Stop`/`TaskCompleted` hook**, `git pre-commit`, và CI) gọi `cellproof verify-lock` + `cellproof receipt` với cờ `--pubkey`/`--strict-spec` cố định ngoài tầm điều khiển của AI.
  3. `cellproof mcp` là feature tùy chọn mỏng (`--features mcp`, ~150 LOC) cho các IDE chỉ hỗ trợ MCP, bắt buộc Host ghim cứng `--project-root`, `--lock`, `--pubkey`, `--strict-spec` ngay lúc khởi động server (schema JSON-RPC cấm AI ghi đè cờ lách luật).

---

## Red-Team Mitigations & Hardened Invariants

1. **Chặn `WeakSpec` (hậu điều kiện rỗng như `ensures true`):** Bổ sung **Mutation Sanity Gate** trong `cellproof-engine` (thử các giá trị trả về tầm thường `0`, `1`, `false`, `Err`, mảng rỗng; nếu qua mặt được `requires => ensures` thì báo `WeakSpecWarning` / chặn ở chế độ `--strict-spec`).
2. **Chặn tách lệch giữa Rust và Python Anti-Cheat:** Xóa bỏ bản quét dòng rút gọn `preflight_scan_text` trong `cellbox/src/cmd_verify.rs`, thay bằng bộ parser comment/string đầy đủ của `cellproof-core`.
3. **Đóng lỗ hổng Lean 4 metaprogramming (`debug.skipKernelTC` / `run_cmd`):** Mọi luồng Lean 4 (`Zean`, `ManualFallback`, `X86ElfV4`) bắt buộc chạy đủ chuỗi: Layer-1 lexical scan → `lean --trust=0` `#print axioms` → `leanchecker` replay `.olean` trong môi trường kernel sạch.
4. **Ranh giới ABI & giải mã Pure-Rust ở mức V4 (Mã máy):** `X86ElfLeanV4Adapter` kiểm chứng mã máy ELF64 System V AMD64 ABI (`e_machine == 62`) bằng **parser ELF64 `.symtab`/`.text` + bộ giải mã x86-64 thuần Safe Rust (`iced-x86`, 0 `unsafe`, 0 phụ thuộc text output của `objdump`)**, bảo đảm nhất quán trên Linux/Windows/macOS. Trên Windows (PE/COFF, Microsoft x64 ABI) và macOS (Mach-O ARM64), Haily và các agent desktop dùng **V1–V3**, chỉ bật V4 khi cross-build ELF qua WSL/Container.
5. **Tách Cargo feature tối giản trên `cellproof-core` (`default = []`):** Giữ `libs/wire` và `/bin/cellbox` không kéo thêm `ed25519-dalek`/`curve25519-dalek` hay `serde_json` vào bare-metal Tier-1 closure (bảo vệ trần `PKG_MAX = 2 MiB`); tách `receipt-json` và `signing` thành feature riêng, đồng thời cài đặt `to_canonical_json()` sắp xếp key theo byte ASCII để khớp từng byte SHA-256 với `receipt.py`.
6. **Chặn lỗi Soundness trên `ts_pure`:** Tuyệt đối không ánh xạ kiểu `number` (IEEE-754 `f64`, có `NaN`/`+/-0`/mất chính xác `> 2^53 - 1`) sang `Int` toán học của Z3; `subsets::ts_pure` và `TsPureSmtAdapter` chỉ chấp nhận `bigint`, `boolean`, và số nguyên an toàn `SafeInt53` có tiền điều kiện biên tường minh (từ chối phép chia thực `/`, literal số thực, `NaN`).

---

## Consumer Integration Matrix

| Consumer | Crates / Binaries sử dụng | Cơ chế cưỡng chế `Spec-Guard` | Cơ chế chạy Solver nặng |
|---|---|---|---|
| **Cellos (`libs/wire`, `cellbox`, `hypha`)** | `cellproof-core` (`no_std`) + `cellproof daemon` | VFS capability isolation (`hypha-tool-fs` chặn `/data/hypha/specs/*`) | `CPW1` over TCP / `--watch-dir` trên x86-64 Host/Worker |
| **Haily Desktop (`D:\haily`)** | `cellproof-core` + `cellproof-engine` (nhúng trong `haily-tools`/`haily-core`) | `tool_call/gates.rs` khóa `.agents/specs/**` + shadow-git `Tree` post-check auto-revert | Tầng 0 in-process (`<1ms`); Tầng 1–2 qua `ShellEnvironment` (`host` / `wsl` / `container`) + `JobManager` |
| **External AI Agents (Claude Code, Cursor, Codex, Antigravity)** | `cellproof` CLI + `SKILL.md` + `PreToolUse` / `Stop` / `TaskCompleted` & Git hooks (tùy chọn `cellproof mcp` qua `--features mcp`) | `spec.lock` ký Ed25519 (passphrase Argon2id / SSH-FIDO2) + `Stop`/`TaskCompleted` & `git pre-commit` CLI gate ghim cứng `--pubkey`/`--strict-spec` | Local / WSL / Docker `CommandRunner` qua `cellproof verify --json` (hoặc `cellproof mcp` bị Host ghim tham số) |

---

## Reference Documents

- Codebase audit chi tiết: [Scout Report](./scout-report.md)
- Kế hoạch CellProof gốc (v1): [261221-0730-cellproof-ai-formal-verification](../261221-0730-cellproof-ai-formal-verification/plan.md)
- Tiền lệ tách thư viện độc lập trong Cellos: [261209-2003-viui-standalone](../261209-2003-viui-standalone/plan.md)
