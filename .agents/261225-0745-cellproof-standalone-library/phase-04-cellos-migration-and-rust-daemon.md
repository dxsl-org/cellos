---
phase: 4
title: "Cellos In-Tree Consumer Migration & Rust CPW1 Worker Daemon"
status: planned
priority: P1
effort: "6h"
dependencies: [1, 2, 3]
tier: medium
---

# Phase 04: Cellos In-Tree Consumer Migration & Rust `CPW1` Worker Daemon

> **Required — deviation-log:** Log every Decision / Deviation / Surprise in § Deviation Log the moment it occurs — not at report time. On an edge case that diverges from this plan, choose the smallest reversible option, log four lines, and continue. Escalate only irreversible or contract-breaking divergence.

## Overview

Chuyển toàn bộ các điểm tiêu thụ CellProof bên trong Cellos sang dùng trực tiếp **`cellproof-core`** (`no_std`) và thay thế daemon Python `tools/cellproof-daemon/server.py` bằng binary Rust **`cellproof daemon`**. Sau pha này, Cellos không còn duy trì hai bộ quét Anti-Cheat hay hai bộ giải mã `.note.cellproof` song song giữa Rust và Python nữa, trong khi 100% test hồi quy và giao thức `CPW1` vẫn tương thích từng byte.

## Requirements

- **Functional:**
  - **`libs/wire`:** Thêm dependency `cellproof-core = { path = "../../cellproof/crates/cellproof-core", default-features = false }` (**0 crate mật mã/JSON ngoài**). Rút gọn `libs/wire/src/verify.rs` xuống lớp re-export mỏng:
    ```rust
    pub use cellproof_core::wire::*;
    pub use crate::verify_schema::{
        C2C_DESCRIPTOR, VERIFY_SCHEMA_DIGEST, VERIFY_SCHEMA_DIGEST8, VERIFY_SERVICE_ID,
    };
    ```
    Giữ nguyên `libs/wire/src/verify_schema.rs` trong `libs/wire/`.
  - **`cells/tools/cellbox/src/cmd_verify.rs`:**
    - Dùng `cellproof-core = { path = "../../../cellproof/crates/cellproof-core", default-features = false }` (hoặc chỉ bật thêm `receipt-json` nếu cần thay bộ đọc `*.proof.json`, **tuyệt đối không bật feature `signing`** để giữ `ed25519-dalek`/`curve25519-dalek` ngoài `/bin/cellbox` và Tier-1 closure).
    - Xóa bản trùng lặp `decode_proof_note`, `extract_elf_proof_note` và bản quét thô `preflight_scan_text`.
    - Gọi trực tiếp `cellproof_core::receipt::{unpack_elf_note, extract_elf64_proof_note}`, `cellproof_core::anticheat::scan_source`, và `cellproof_core::subsets::check_language_subset` để `cellbox verify scan` trong bare-metal Cellos đạt năng lực Anti-Cheat + Subset đầy đủ trong `< 1 ms`.
  - **`cells/apps/hypha/tools/spec/src/lib.rs`:**
    - Dùng `cellproof-core = { path = "../../../../../cellproof/crates/cellproof-core", default-features = false }`.
    - Ủy quyền logic confinement và format `spec.lock` sang `cellproof_core::spec_guard::SpecRoot::new("/data/hypha/specs")`, giữ nguyên 100% public API và unit tests của `hypha-tool-spec`.
  - **Rust `CPW1` Worker Daemon (`cellproof daemon`):**
    - Hỗ trợ đồng thời khung `CPW1` thô (`magic == b"CPW1"`) và khung length-prefixed (`<u32 LE><frame>`) khớp từng byte với `tools/cellproof-daemon/server.py:488-560`.
    - Hỗ trợ giới hạn concurrency (`--jobs`), hủy job (`CancelVerifyJob`), ký `worker_sig_tag` bằng HMAC-SHA256, và chế độ `--watch-dir` cho các lane QEMU offline không bật mạng.
  - **Tương thích ngược cho Python scripts & `cellos-sign`:**
    - Giữ shim mỏng trong `scripts/cellproof/` (gọi binary `cellproof` hoặc duy trì hợp đồng JSON đồng nhất) để `scripts/cellos_sign/`, `scripts/cellproof_dev_day.py`, `scripts/qemu-cellproof-dev-day.sh`, và toàn bộ 7 bộ `pytest scripts/tests/test_cellproof_*.py` chạy xanh 100% không cần sửa caller.
- **Non-functional:** 0 byte diff trên `libs/abi/`, `libs/types/` và `kernel/`. Không tăng kích thước nhị phân `/bin/cellbox` vượt trần `PKG_MAX = 2 MiB`.

## Architecture

```mermaid
flowchart LR
  WIRE["cellos/libs/wire/src/verify.rs<br/>(thin re-export + verify_schema.rs)"] --> CORE["cellproof-core (no_std)"]
  CBOX["cellos/cells/tools/cellbox<br/>(cmd_verify.rs)"] --> CORE
  SPEC["cellos/cells/apps/hypha/tools/spec"] --> CORE
  DAEMON["cellproof daemon (Rust CPW1)"] --> ENGINE["cellproof-engine (std)"]
  ENGINE --> CORE
  CBOX -->|"CPW1 TCP / watch-dir"| DAEMON
```

## Related Files

- Modify: `libs/wire/Cargo.toml`, `libs/wire/src/verify.rs`
- Modify: `cells/tools/cellbox/Cargo.toml`, `cells/tools/cellbox/src/cmd_verify.rs`
- Modify: `cells/apps/hypha/tools/spec/Cargo.toml`, `cells/apps/hypha/tools/spec/src/lib.rs`
- Create/Update: `cellproof/crates/cellproof-cli/src/daemon.rs` (tạo khung `cellproof-cli` tối thiểu cho lệnh `daemon`, mở rộng đầy đủ CLI/MCP ở Phase 05)
- Update: `tools/cellproof-daemon/README.md` (đánh dấu chuyển tiếp sang `cellproof daemon`, giữ `test_daemon.py` kiểm tra chéo binary Rust)

## Implementation Steps

1. Cập nhật `libs/wire/Cargo.toml` và `libs/wire/src/verify.rs` re-export từ `cellproof-core`; chạy `cargo test -p wire` và `cargo check -p wire --target x86_64-unknown-none`.
2. Cập nhật `cells/tools/cellbox` dùng `cellproof-core` cho `scan`, `receipt`, và `pack-job`; kiểm tra kích thước ELF `/bin/cellbox` vẫn nằm gọn dưới `PKG_MAX`.
3. Cập nhật `cells/apps/hypha/tools/spec` dùng `cellproof_core::spec_guard::SpecRoot`; chạy `cargo test -p hypha-tool-spec`.
4. Cài đặt `cellproof daemon` (CPW1 TCP + `--watch-dir`) và chạy chéo `tools/cellproof-daemon/test_daemon.py` trỏ thẳng vào daemon Rust mới.
5. Cập nhật/kiểm tra Tier-1 closure (`python3 scripts/gen-tier1-closure.py --check` — tái tạo `scripts/tier1-closure.generated.toml` nếu có thêm crate trong closure) và chạy `python3 scripts/cellos-sign --check --strict`.
6. Chạy toàn bộ bộ test hồi quy `pytest scripts/tests/test_cellproof_*.py`, `python3 scripts/test_cellproof_ci.py`, và `scripts/cellproof_dev_day.py`.

## Verification & Success Criteria

- [ ] `cargo test --target x86_64-unknown-linux-gnu -p wire -p app-cellbox -p hypha-tool-spec` PASS 100%.
- [ ] `cargo check --target x86_64-unknown-none -Z build-std=core,alloc -p wire -p app-cellbox -p hypha-tool-spec` PASS 100%.
- [ ] `python3 scripts/gen-tier1-closure.py --check && python3 scripts/cellos-sign --check --strict` PASS 100% (0 crate `ed25519-dalek` lọt vào Tier-1 closure của `libs/wire` / `cellbox`).
- [ ] `pytest tools/cellproof-daemon/test_daemon.py scripts/tests/test_cellproof_*.py` và `python3 scripts/test_cellproof_ci.py` PASS 100% khi chạy đối chiếu với `cellproof daemon` Rust.
- [ ] `git diff --stat libs/abi libs/types kernel` trống hoàn toàn (0 thay đổi trên Law 1 / `CELL-CONTRACT-0024`).
- [ ] Kích thước binary `/bin/cellbox` không vượt quá trần `PKG_MAX = 2 MiB`.

## Security Considerations

- Đảm bảo `cellproof daemon` giữ nguyên mặc định bind `127.0.0.1:9477`, từ chối frame vượt `2 MiB` trước khi cấp phát, và bắt buộc qua `bundle_guard` trước khi tạo bất kỳ file tạm nào.

## Risk Notes

- `cellbox` có unit test bắt buộc phủ `man.rs` (xem RT-08 ở kế hoạch CellProof v1): nếu thêm cờ mới vào `cellbox verify`, phải cập nhật đồng bộ `cells/tools/cellbox/src/man.rs`.

## Deviation Log

None.
