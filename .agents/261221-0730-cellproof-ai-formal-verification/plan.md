---
title: "CellProof: AI-Assisted Multi-Language Formal Verification for Cellos"
description: "Deliver Proof-Carrying Cell verification across Rust, C, C++, Zig, and Python with anti-cheat gates, manual-proof fallback, C2C worker offload, and capability-isolated AI spec protection."
status: completed
priority: P1
effort: 44h
branch: lipos-sync
tags: [feature, infra, auth, critical]
blockedBy: []
blocks: []
created: 2026-12-21
---

# CellProof Implementation Plan

## Overview

Xây dựng năng lực **CellProof** giúp dev ngồi trên **Cellos CLI (`cellbox`)** dùng AI (`hypha` / `haily-agent`) viết và chứng minh an toàn toán học cho 5 ngôn ngữ (**Rust, C, C++, Zig, Python**) trên kiến trúc **Intel x86-64 C2C** ([ADR-0022](../../docs/decisions/0022-intel-x86-64-c2c-only-direction.md)). Kế hoạch ưu tiên các pha có ROI bảo mật tức thì, không đụng ABI đóng băng (`libs/abi/`, `libs/types/` theo Law 1) và không vi phạm khóa `CELL-CONTRACT-0024`. Khi code vượt ngoài tập con kiểm chứng tự động, hệ thống chuyển sang chế độ **Human-Authored Proof + PartialVerified Ledger** (bắt buộc dev viết/duyệt hàm chứng minh toán học trong Lean 4/Verus và ghi nhận trung thực tỷ lệ nghĩa vụ/giả định biên `<100%`, không bao giờ báo khống `100% Verified`).

## Phases

| Phase | Name | Effort | Tier | Status |
|-------|------|-------:|------|--------|
| 1 | [Anti-Cheat Engine, Proof Receipt Schema, and Non-Vacuity Core](./phase-01-anti-cheat-and-receipt-core.md) | 6h | thinking | completed |
| 2 | [Rust Core Verification Pilot and cellos-sign Proof Gate](./phase-02-rust-core-pilot-and-sign-gate.md) | 8h | thinking | completed |
| 3 | [Multi-Language Verifiable Subsets and Manual-Proof Fallback](./phase-03-multilang-verifiable-subsets.md) | 8h | thinking | completed |
| 4 | [C2C Verification Wire Protocol and Remote/Host Worker Daemon](./phase-04-c2c-verify-wire-and-worker.md) | 7h | medium | completed |
| 5 | [Cellbox Verify CLI Pipelines and Capability-Isolated AI Spec-Guard](./phase-05-cellbox-cli-and-spec-guard-ai.md) | 8h | thinking | completed |
| 6 | [Intel x86-64 ELF Binary Validation (V4) and QEMU Dev-Day Qualification](./phase-06-x86-binary-validation-and-e2e.md) | 7h | thinking | completed |

## Dependencies & Governance Boundaries

- **Codebase orientation:** Xem [Scout Report](./scout-report.md) để tra cứu ánh xạ `file:line` và hợp đồng hiện có.
- **Zero Law-1 / Lock-0024 conflict:** Mọi thông điệp C2C mới đặt tại `libs/wire/` (được phép mở rộng theo `docs/code-standards.md:41`); không sửa `libs/abi/`, `libs/types/` hay đường chạy runtime của `kernel/`.
- **Execution boundary:** Các bộ giải nặng (Z3/Bitwuzla, Verus, Kani, ESBMC, CN, Zean, CrossHair, Lean 4) chạy trên Host / Remote Intel x86-64 C2C Worker (hoặc Tier-3 Linux VM), giao tiếp với `cellbox` và `hypha` qua C2C/bridge giống mô hình cross-build B8 (`scripts/cellos-pkg-build.py`).

## Red Team & Validation Summary

Đã hoàn tất phản biện 4 góc nhìn đối kháng và kiểm chứng thực tế mã nguồn (chi tiết tại [Red Team & Validation Report](./reports/red-team-and-validation.md)):
- **Chặn AI lách luật qua macro/tiền xử lý:** Kết hợp quét từ vựng (`lexer.py`) + hậu kiểm ngữ nghĩa kernel (`lean --trust=0` `#print axioms` cấm `sorryAx`, Verus JSON cấm `admit`/`external_body` lậu, `clang -E` + `--unwinding-assertions` cho C/C++).
- **Chặn đặc tả rỗng (`requires false`):** Mọi hợp đồng `V1+` bắt buộc qua cổng **Non-Vacuity Witness (`SAT`)** chứng minh tồn tại ít nhất một đầu vào thỏa tiền điều kiện.
- **Không phình kích thước ELF (`PKG_MAX = 2 MiB`):** Giữ chứng chỉ đầy đủ ở `*.proof.json` tách rời và chỉ nhúng digest `.note.cellproof` 64 byte vào ELF, tương thích 100% với `ADR-0004` và `cellos-sign`.
- **Verification Results:** `Claims checked: 18 | Verified: 18 | Failed: 0 | Unverified: 0 (Consistency: OK)`.
