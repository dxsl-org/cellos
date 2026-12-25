---
phase: 2
title: "Rust Core Verification Pilot and cellos-sign Proof Gate"
status: completed
priority: P1
effort: "8h"
dependencies: [1]
tier: thinking
---

# Phase 02: Rust Core Verification Pilot and cellos-sign Proof Gate

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Đem lại giá trị bảo mật trực tiếp cao nhất cho chính mã nguồn Cellos: dùng **Kani (L2)** và **Verus / Lean 4 (L3/L4)** chứng minh toán học cho 3 module Rust nhạy cảm của hệ thống, đồng thời tích hợp cổng kiểm tra `proof_receipt` vào `scripts/cellos_sign` và `scripts/cellos-pkg-build.py` để bắt đầu thay thế dần các ngoại lệ duyệt tay trong `scripts/unsafe-allowlist.toml`.

## Requirements

- **Functional:**
  - Chứng minh toán học (kèm `witness_sat` không rỗng và `ProofReceipt` hợp lệ) cho 3 mục tiêu thực tế của Cellos mà **không làm đổi ABI hay hành vi runtime**:
    1. **Vùng cô lập đường dẫn AI (`V2`/`V3`):** `workspace::confine` trong `cells/apps/hypha/tools/fs/src/workspace.rs:38-70` (chứng minh tuyệt đối không lọt `..`, `.`, ký tự điều khiển, `\\`, hay đường dẫn ngoài `/data/hypha`).
    2. **Sổ cái ngân sách bền vững (`V2`):** Bất biến chọn slot và tính toàn vẹn chuỗi bản ghi trong `libs/durable-charge-journal/src/slot_select.rs` & `head_record.rs` (không tràn số, tính đơn điệu generation).
    3. **Mô hình bất biến CSpace (`V3`):** Trích xuất mô hình thuần của giới hạn độ sâu ủy quyền `MAX_LINEAGE_DEPTH = 8`, `MAX_SLOTS_PER_CELL = 256` và thu hồi cây con của `kernel/src/cell/cspace.rs:15-89` vào crate kiểm chứng đọc-chỉ `tools/proofs/rust-core/` (không sửa file `kernel/src/cell/cspace.rs` để tôn trọng tuyệt đối khóa `CELL-CONTRACT-0024`).
  - Mở rộng `scripts/cellos_sign/allowlist.py` và `scripts/unsafe-allowlist.toml`: hỗ trợ trường tùy chọn `proof_receipt = "proofs/<target>.proof.json"` và `min_assurance = "V2"`. Khi một mục `[[file]]` hoặc `[[crate]]` khai báo `proof_receipt`, `cellos-sign --check` tự động gọi `cellproof.receipt.verify_receipt_freshness()` — nếu mã nguồn hoặc đặc tả đã trôi lệch so với chứng minh toán học, build/sign bị từ chối cứng!
  - Mở rộng `scripts/cellos-pkg-build.py check` hỗ trợ cờ `--require-proof [V1|V2|V3|V4]` và kiểm tra section tùy chọn `.note.cellproof` (≤64 byte, nằm gọn dưới trần `PKG_MAX = 2 MiB`).
- **Non-functional:** Tương thích ngược 100% với các mục cũ trong `unsafe-allowlist.toml` chưa gắn `proof_receipt` và không ảnh hưởng tới `QUALIFIED_ROUTES` đã ghim SHA-256 trong `scripts/cellos_sign/signing.py:66-99`.

## Architecture

```text
tools/proofs/rust-core/ (Kani + Verus harnesses) ──► proofs/*.proof.json
                                                          │
scripts/unsafe-allowlist.toml (proof_receipt = ...) ──────┼──► cellos-sign --check / --sign
scripts/cellos-pkg-build.py check --require-proof ────────┘
```

## Assumptions

- **Claim:** `kani-verifier` và `verus` có thể cài đặt trên máy host Linux/WSL2 x86_64 mà không xung đột với `rust-toolchain.toml` của repo Cellos (vì chạy trong workspace độc lập `tools/proofs/`).
  **Confidence:** high
  **How to verify:** Chạy `cargo kani --version` và `verus --version` trong `tools/proofs/rust-core/`.
- **Claim:** Việc thêm trường tùy chọn `proof_receipt` vào `Entry` trong `scripts/cellos_sign/allowlist.py:61-82` không làm hỏng các test hiện có của `cellos-sign`.
  **Confidence:** high
  **How to verify:** Chạy toàn bộ test Python của `cellos_sign` và `scripts/test_cellos_pkg_build.py`.

## Related Files

- Create: `tools/proofs/rust-core/Cargo.toml`
- Create: `tools/proofs/rust-core/src/lib.rs`
- Create: `tools/proofs/rust-core/src/hypha_workspace_proofs.rs`
- Create: `tools/proofs/rust-core/src/charge_journal_proofs.rs`
- Create: `tools/proofs/rust-core/src/cspace_model_proofs.rs`
- Create: `scripts/install-verifiers-host.sh`
- Modify: `scripts/cellos_sign/allowlist.py`
- Modify: `scripts/cellos_sign/cli.py`
- Modify: `scripts/cellos-pkg-build.py`
- Modify: `scripts/test_cellos_pkg_build.py`

## Implementation Steps

1. Viết `scripts/install-verifiers-host.sh` ghim đúng phiên bản và SHA-256 của Kani, Verus và Lean 4 (`elan` + toolchain cố định) cho môi trường WSL2/Linux x86_64.
2. Khởi tạo workspace độc lập `tools/proofs/rust-core/` và viết các harness chứng minh Kani + đặc tả Verus (`requires`/`ensures` + `witness_sat`) cho 3 mục tiêu: `hypha_workspace_proofs`, `charge_journal_proofs`, và `cspace_model_proofs` (kèm cơ chế hash đối chiếu đoạn mã gốc để phát hiện nếu code thực tế bị sửa mà mô hình chưa cập nhật).
3. Chạy `scripts/cellproof/cli.py` sinh bộ chứng chỉ `tools/proofs/receipts/{hypha_workspace,charge_journal,cspace_model}.proof.json`.
4. Cập nhật `scripts/cellos_sign/allowlist.py` và `cli.py`: thêm trường tùy chọn `proof_receipt` và `min_assurance` vào `Entry`; khi có mặt, kiểm tra biên nhận còn tươi (freshness), không có vi phạm anti-cheat và đạt cấp độ đảm bảo tối thiểu.
5. Cập nhật `scripts/cellos-pkg-build.py` (`build --attach-proof`, `check --require-proof`) để nhúng/đọc section `.note.cellproof` 64 byte trước khi ký, và bổ sung test hồi quy vào `scripts/test_cellos_pkg_build.py`.

## Success Criteria

- [x] Cả 3 bộ chứng minh Rust core (`hypha_workspace`, `charge_journal`, `cspace_model`) chạy PASS qua Kani/Verus với 0 vi phạm Anti-Cheat và sinh `ProofReceipt` đạt cấp `V2`/`V3`.
- [x] `python3 -m unittest` / `pytest` trên `scripts/cellos_sign` và `scripts/test_cellos_pkg_build.py` PASS 100%, bao gồm test âm từ chối ký khi file Rust đã sửa nhưng `proof_receipt` chưa chứng minh lại.
- [x] Không có bất kỳ thay đổi nào trên `libs/abi/`, `libs/types/`, `kernel/` hay `X86_CANDIDATE_RECIPE_SHA256`.

## Security Considerations

Không tự động miễn trừ `review_by` cho một mục `unsafe` nếu `ProofReceipt` chỉ ở trạng thái `PartialVerified` mà chưa có chữ ký `approver` xác nhận danh sách `residual_assumptions`.

## Risk Notes

- `X86_CANDIDATE_RECIPE_SHA256` trong `scripts/cellos_sign/signing.py:67` ghim cứng hash của `scripts/assemble-x86-image.py`; do đó Pha 2 tuyệt đối không sửa `assemble-x86-image.py`.

## Deviation Log

None.
