# Scout Report — CellProof AI-Assisted Formal Verification

**Date:** 2026-12-21  
**Branch:** `lipos-sync`  
**Active Direction:** Headless/CLI Intel x86-64 C2C Anywhere (`docs/decisions/0022-intel-x86-64-c2c-only-direction.md`)

## 1. Governance & Hard Boundaries (Verified Facts)

- **Law 1 Frozen Boundary (`docs/code-standards.md:40-46`):**
  - `libs/abi/` và `libs/types/` bị đóng băng; mọi thay đổi đòi hỏi quy trình 2 bước CP1 + CP2 từ chủ dự án.
  - **`libs/wire/` được phép mở rộng tự do không cần CP1/CP2** (`docs/code-standards.md:41`: *"service contracts in `libs/wire/` are extensible without it"*).
- **Controlling Lock `CELL-CONTRACT-0024` (`.agents/cell-contract-0024-locks.md:1-92`):**
  - Không tự ý sửa hành vi runtime của `kernel/src/cell/cspace.rs` hay mở khóa các plan cũ bị chặn. Việc kiểm chứng `cspace.rs` ở Pha 2 chỉ thực hiện qua harness kiểm chứng đọc-chỉ (read-only/extracted proof harness), không sửa logic runtime kernel.
- **Licensing Boundary (`docs/decisions/0030-license-model-and-copyleft-boundary.md`, `deny.toml`):**
  - Chỉ nhúng mã nguồn có giấy phép permissive (`MIT`, `Apache-2.0`, `Apache-2.0 WITH LLVM-exception`, `BSD`). Các solver/prover bên ngoài (Z3 MIT, Bitwuzla MIT, Lean 4 Apache-2.0, Verus MIT, Kani Apache-2.0/MIT, ESBMC Apache-2.0, CN BSD-2, CrossHair MIT, Rattle `x86-model` Lean specs Apache-2.0) chạy ở tầng tool/worker ngoài image kernel hoặc qua tiến trình độc lập.

## 2. Existing 5-Language & Tooling Touchpoints in Repo

| Thành phần | File thực tế đã xác minh (`file:line`) | Vai trò đối với CellProof |
|---|---|---|
| **Admission & Lexer** | `scripts/cellos_sign/__init__.py:1-62`<br>`scripts/cellos_sign/lexer.py:86-136`<br>`scripts/cellos_sign/allowlist.py:37-118`<br>`scripts/cellos_sign/elf_manifest.py:21-98`<br>`scripts/cellos_sign/signing.py:49-99` | Đã có sẵn bộ bóc tách comment/string chuẩn `rustc` (`strip_noncode`), cổng F1/F1b kiểm soát `#![forbid(unsafe_code)]` và [scripts/unsafe-allowlist.toml](../../scripts/unsafe-allowlist.toml). Điểm mở rộng lý tưởng để gắn `proof_receipt` (`V0..V4`). |
| **Package Builder (B8)** | `scripts/cellos-pkg-build.py:1-98` | Quy trình chuẩn cross-build từ host và cài vào `/data/bin` qua `pkg install` với trần `PKG_MAX = 2 * 1024 * 1024` (2 MiB). Có bước `check` để gắn cổng kiểm tra chứng chỉ toán học trước khi push/stage. |
| **Rust Targets** | `cells/apps/hypha/tools/fs/src/workspace.rs:14-70`<br>`libs/durable-charge-journal/src/superblock.rs`<br>`libs/attestation/src/token.rs`<br>`kernel/src/cell/cspace.rs:13-89` | Các module Rust thuần logic/bảo mật cao, ít phụ thuộc phần cứng, phù hợp nhất làm mục tiêu chứng minh toán học thực chiến ngay ở Pha 2 bằng Kani + Verus / Aeneas-Lean 4. |
| **C & C++ Runtimes** | `docs/guides/tier1b-c-zig.md:1-88`<br>`docs/decisions/0034-hosted-cxx-runtime-profile.md:31-85` | C chạy trên `posix-shim` hoặc `mlibc`; C++ chạy trên `cpp-hosted` (LLVM `libc++`/`libc++abi`/`libunwind` tĩnh trên x86_64 Tier-2), bắt buộc biên FFI `extern "C" noexcept` và không trao đổi float/vector qua biên Rust↔C. |
| **Zig Binding** | `libs/zig-syscall/build.zig`<br>`libs/zig-syscall/src/syscall.zig`<br>`libs/zig-syscall/src/manifest.zig` | Đã có thư viện Zig gọi thẳng syscall và xuất section `__ViCell_manifest` cho Cellos; có thể trích xuất Zig AIR cho **Zean (Lean 4)** và LLVM `.bc` cho **ESBMC**. |
| **Python Runtime** | `cells/runtimes/python/Cargo.toml:1-56`<br>`cells/runtimes/python/src/limits.rs`<br>`cells/runtimes/python/src/budget.rs` | Nhúng `monty = 1.7.0-beta.1` (tập con Python an toàn viết bằng Rust, có `counting_alloc` và `budget`), khớp tự nhiên với thiết kế **Strict Typed Monty-Python Subset** để kiểm chứng bằng CrossHair / Dafny. |
| **CLI (`cellbox`)** | `cells/tools/cellbox/src/commands.rs:6-40`<br>`cells/tools/cellbox/src/typed.rs`<br>`docs/decisions/0028-cellbox-cli-first-structured-pipelines-and-tui.md:50-58` | Hỗ trợ luồng dữ liệu định kiểu (Typed Record Streams) và đầu ra JSON tại biên tường minh; nơi đặt client mỏng `cellbox verify`. |
| **AI Agents** | `cells/apps/haily-agent/src/main.rs:48-115`<br>`cells/apps/hypha/README.md:1-45`<br>`libs/agent-proto/src/lib.rs:19-62` | Đã tách quyền từng công cụ thành Cell riêng (`/bin/hypha-tool-fs`, `/bin/hypha-tool-sys`, `/bin/hypha-tool-spawn`) và có `HailyClusterCoordinator` chọn Worker Node qua C2C. Nền tảng sẵn có để thêm `/bin/hypha-tool-spec` (`Spec-Guard`) và `/bin/hypha-tool-verify`. |

## 3. Architectural Pattern Selected

- **Pattern:** *Detached Proof Generation + Small-Kernel Mechanical Checking + OS-Capability Spec Pinning*.
- **Rationale:**
  1. Giữ TCB kiểm tra cực nhỏ (Lean 4 kernel `--trust=0`, SMT certificate/solver replay tất định, và `cellproof` anti-cheat scanner).
  2. Tôn trọng sự thật toán học (theo thống nhất với chủ dự án): Chỉ những module tuân thủ **Verifiable Subset** của từng ngôn ngữ mới chạy kiểm chứng tự động khép kín (`V1..V4`). Khi dev viết code ngoài tập con tự động, hệ thống bắt buộc chuyển sang **Human-Authored Proof Mode** (dev cung cấp hàm chứng minh trong Lean 4 / Verus) và đóng dấu **`PartialVerified`** kèm danh sách `residual_assumptions` và tỷ lệ nghĩa vụ đã chứng minh (`proved_obligations / total_obligations`), tuyệt đối không đánh lừa người dùng là đã verify 100%.
