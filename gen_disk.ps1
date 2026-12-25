# Generate disk images for ViCell.
#
# Two separate images are produced:
#
#   kernel/src/embedded/kernel_fs.img  (~8 MB, FAT32)
#       Embedded in the kernel binary via ramdisk.rs (include_bytes!).
#       Contains release-built cell ELFs + /hostname + /readme.
#       Served by the kernel's internal filesystem (sys_open / ReadDir).
#
#   disk_v3.img  (~455 MB, MBR — see tools/write-mbr.py and abi::disk)
#       Passed to QEMU as a VirtIO block device (-drive file=disk_v3.img).
#       P1 @2048:   FAT32 interop volume (/mnt/sd)
#       P2 @526336: Cell bootstrap table read by the early loader.
#       P3 @600000: kernel heap snapshot region (Phase 29).
#       P4 @800000 and P5 @931072: offline-provisioned CellosFS /data and /srv.
#       SpawnFromPath uses the P2 table to load VFS, config, shell.

$kernel_root = Get-Location
$tools_dir   = "$kernel_root/tools"
$rel_dir     = "$kernel_root/target/riscv64gc-unknown-none-elf/release"
$include_capacity_probe = $env:CELLOS_INCLUDE_CAPACITY_PROBE -eq "1"

# Linux runners ship `python3` only; Windows dev boxes ship `python`.
$python = if (Get-Command python -ErrorAction SilentlyContinue) { "python" } else { "python3" }

# Toolchain for the littlefs C core inside service-vfs (littlefs2-sys):
# cross-compile with the xpack riscv gcc; bindgen needs a 64-bit libclang
# (the VS BuildTools x64 copy). LFS_NO_INTRINSICS avoids __bswapsi2/__popcountdi2
# libcalls whose prebuilt compiler-builtins objects carry a soft-float ABI tag
# and refuse to link with our lp64d objects.
# Respect a pre-set CC so Linux CI can point at its distro toolchain
# (gcc-riscv64-unknown-elf → riscv64-unknown-elf-gcc) — same for OBJCOPY below.

# Probe rather than assume a toolchain name. The xpack distribution installs
# `riscv-none-elf-*`, Ubuntu's gcc-riscv64-unknown-elf installs
# `riscv64-unknown-elf-*`, and hard-coding either makes this script fail on the
# other platform for a reason that surfaces only as a cc-rs "tool not found"
# deep inside a cell build. scripts/lib-sign-cells.sh probes the same way.
function Resolve-CrossTool([string[]]$Candidates, [string]$What) {
    foreach ($c in $Candidates) {
        if (Get-Command $c -ErrorAction SilentlyContinue) { return $c }
    }
    Write-Host "FATAL: no $What found (tried: $($Candidates -join ', '))" -ForegroundColor Red
    Write-Host "  Install one: bash scripts/dev-setup.sh (Linux) or the xpack riscv toolchain." -ForegroundColor Red
    exit 1
}

if (-not $env:CC_riscv64gc_unknown_none_elf) {
    $env:CC_riscv64gc_unknown_none_elf =
        Resolve-CrossTool @('riscv-none-elf-gcc', 'riscv64-unknown-elf-gcc') 'riscv cross gcc'
}
if (-not $env:AR_riscv64gc_unknown_none_elf) {
    $env:AR_riscv64gc_unknown_none_elf =
        Resolve-CrossTool @('riscv-none-elf-ar', 'riscv64-unknown-elf-ar') 'riscv cross ar'
}
if (-not $env:CFLAGS_riscv64gc_unknown_none_elf) {
    # -I third_party/freestanding-include: bare-metal gccs ship no libc headers and
    # littlefs includes <string.h>. Ubuntu's needs the vendored set; omitting it
    # fails the littlefs2-sys build rather than anything about the cell.
    $inc = Join-Path (Get-Location) "third_party/freestanding-include"
    $env:CFLAGS_riscv64gc_unknown_none_elf = "-march=rv64gc -mabi=lp64d -mcmodel=medany -ffreestanding -DLFS_NO_INTRINSICS -I$inc"
}
if (-not $env:LIBCLANG_PATH) {
    $vsLlvm = "C:/Program Files (x86)/Microsoft Visual Studio/2022/BuildTools/VC/Tools/Llvm/x64/bin"
    if (Test-Path "$vsLlvm/libclang.dll") { $env:LIBCLANG_PATH = $vsLlvm }
}

# 1. Build ALL cells in release mode.
# Release binaries are 10-100x smaller than debug, which matters because
# SpawnFromPath copies the full ELF into the 16MB kernel heap.
# Debug VFS=5.7MB, release VFS=3MB; Debug net=4.2MB, release net=~1MB.
Write-Host "Building release cells..."

# Fail-fast on core cell build errors: continuing would re-sign and ship the
# PREVIOUS binary from target/ — a silent build-skew that makes every later
# QEMU verify meaningless (you debug code that is not on the disk).
#
# CRITICAL: `cargo … | Select-Object` sets $LASTEXITCODE to Select-Object's exit
# (always 0), MASKING a cargo failure. So Build-Cargo captures output into a
# variable first — then $LASTEXITCODE reflects cargo — prints the tail, and only
# then checks. `mode 'core'` aborts; mode 'optional' records for the summary.
function Build-Cargo {
    param([string[]]$Packages, [string]$What, [string]$Mode = 'core', [int]$Tail = 4, [switch]$Gui)
    $pkgArgs = @()
    foreach ($p in $Packages) { $pkgArgs += @('-p', $p) }
    # -Gui: the package lives in the graphical-stack workspace (gui/Cargo.toml),
    # built into the shared target/ so its artifact lands beside the core cells.
    if ($Gui) { $pkgArgs = $script:GuiCargo + $pkgArgs }
    $out = & cargo build --release @pkgArgs 2>&1
    $code = $LASTEXITCODE                    # capture BEFORE any pipe resets it
    $out | Select-Object -Last $Tail
    if ($code -ne 0) {
        if ($Mode -eq 'optional') {
            $script:FailedOptional += $What
        } else {
            Write-Host "FATAL: cargo build failed for $What — aborting before a stale binary is signed/shipped." -ForegroundColor Red
            exit 1
        }
    }
}
# Legacy shim: some later cargo lines still pipe to Select-Object and then call
# Assert-BuildOk. Those are the raw-pipe form and remain UNRELIABLE — migrate
# them to Build-Cargo when touched. Kept only so an untouched call still errors
# loudly on the obvious case (Select-Object rarely fails, so treat any non-zero
# as fatal for the paths that still use it).
function Assert-BuildOk([string]$what) {
    if ($LASTEXITCODE -ne 0) {
        Write-Host "FATAL: cargo build failed for $what — aborting before a stale binary is signed/shipped." -ForegroundColor Red
        exit 1
    }
}
# Optional demo cells: never abort the disk, but record and report loudly at
# the end — a stale demo binary may be shipped in place of the failed build.
$script:FailedOptional = @()
# The GUI workspace builds into the same target dir as the core run.
# gui/ is a git submodule (dxsl-org/cellos-gui); this desktop disk needs it.
if (-not (Test-Path 'gui/Cargo.toml')) {
    Write-Host "FATAL: gui/ is not checked out. Run 'git submodule update --init --recursive' (the CLI-only image is scripts/gen-disk-ci.sh)." -ForegroundColor Red
    exit 1
}
$guiTargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$GuiCargo = @('--manifest-path', 'gui/Cargo.toml', '--target-dir', $guiTargetDir)
$script:GuiCargo = $GuiCargo
function Add-FailedOptional([string]$what) {
    if ($LASTEXITCODE -ne 0) { $script:FailedOptional += $what }
}

Build-Cargo -What "core services + drivers" -Tail 5 -Packages @(
    'app-init', 'app-cellbox', 'service-platform',
    'service-vfs', 'service-config',
    'service-input', 'service-net', 'service-kms', 'service-net-broker',
    'supervisor', 'driver-nvme', 'driver-e1000', 'driver-virtio-net', 'driver-virtio-blk', 'driver-virtio-gpu')
Build-Cargo -What "compositor" -Gui -Packages @('service-compositor')
# Spec 24 unified inference service + its QEMU oracle cell. The model fixture is
# the deterministic tiny GGUF built by scripts/gen-ai-test-model.py.
Build-Cargo -What "ai inference service + oracle" -Tail 3 -Packages @('service-ai', 'ai-test')
Build-Cargo -What "httpd" -Packages @('service-httpd')
Build-Cargo -What "app-bench"      -Packages @('app-bench')       # builds bench + bench-probe
Build-Cargo -What "app-net-tools"  -Packages @('app-net-tools')
Build-Cargo -What "app-sys-tools"  -Packages @('app-sys-tools')
Build-Cargo -What "robot-demo" -Packages @('robot-demo')
Build-Cargo -What "robot-dashboard" -Gui -Packages @('robot-dashboard')
Build-Cargo -What "fb-console + desktop + Ocel viewer + engine activator" -Gui -Packages @('fb-console', 'desktop', 'ocel', 'service-activator')
if ($env:CELLOS_NO_OCEL_QUICKJS -ne "1") {
    Build-Cargo -What "Ocel optional QuickJS engine" -Gui -Packages @('ocel-quickjs')
}
if ($env:CELLOS_NO_OCEL_PDF -ne "1") {
    Build-Cargo -What "Ocel optional PDF renderer" -Gui -Packages @('ocel-pdf')
}
Build-Cargo -What "hypha cells"    -Packages @('hypha-llm-gateway', 'hypha-core', 'hypha-tool-fs', 'hypha-tool-sys', 'hypha-tool-spawn')
Build-Cargo -What "input-test"     -Packages @('input-test')
Build-Cargo -What "window-policy-probe" -Gui -Packages @('window-policy-probe')
Build-Cargo -What "viui-demo"     -Gui -Packages @('viui-demo')
Build-Cargo -What "app-https-demo" -Packages @('app-https-demo')  # G14 TLS server-auth e2e gate
Build-Cargo -What "app-http-smoke" -Packages @('app-http-smoke')  # ostd::http + ostd::json e2e gate
Build-Cargo -What "cfi-test" -Packages @('cfi-test')   # Layer-2 CFI violation test cell
Build-Cargo -What "wx-test"  -Packages @('wx-test')    # W^X violation test cell
# Directory-capability pioneer: the only cell sealed to handle-addressed VFS ops,
# so it is the only place the "a sealed cell cannot use a path" guarantee can be
# demonstrated on a running system rather than argued from the table's contents.
Build-Cargo -What "vfs-test" -Packages @('app-vfs-test')
# Launches /bin/vfs-test and /bin/ai-test from the boot plan (init no longer does).
Build-Cargo -What "fixture-launcher" -Packages @('fixture-launcher')
# Built here for the same reason posix-shim-test is: the signing section below
# only Test-Path's these, so without a build step they are silently absent from
# the disk and tests/integration/tests/hotswap-smoke.rs fails with
# "command not found" rather than anything about hotswap.
Build-Cargo -What "hotswap demos" -Packages @('hotswap-demo-v1', 'hotswap-demo-v2')
# posix-shim-test must be BUILT here, not just Test-Path'd below — CI runs
# gen_disk on a fresh target/ and the posix_shim_* boot tests spawn it from
# the shell ("command not found" on CI was exactly this gap).
Build-Cargo -What "posix-shim-test" -Packages @('app-posix-shim-test')
Build-Cargo -What "tier2 test cells" -Packages @('tier2-smoke', 'tier2-exploit')
# B0 actor/supervisor witness (ADR-0021). The supervisor must be in VIFS1 (see
# the kfs_args note below), so leaving it out of this build step would make the
# VIFS1 row silently absent and the QEMU witness fail as "command not found".
Build-Cargo -What "backend supervisor witness" -Packages @('app-backend')
# Phase 09B recovery witness: built only by scripts/gen-disk-ci.sh for the
# `recovery-demo` packaging feature (fault-inject cells + recovery-fixture VFS).
# This script never ships it, so drop any artifact a Linux lane left behind.
Remove-Item "$rel_dir/recovery-authority", "$rel_dir/recovery-worker", "$rel_dir/recovery-client" -Force -ErrorAction SilentlyContinue

# DOOM — only if doomgeneric sources have been cloned. Custom --target + -Z so
# it can't use Build-Cargo; capture the exit code BEFORE the pipe (see Build-Cargo).
$doom_src = "gui/cells/demos/doom/src/c/doomgeneric/doomgeneric"
# Optional failures must omit the cell, never reuse an earlier release artifact.
Remove-Item "$rel_dir/doom" -Force -ErrorAction SilentlyContinue
if (Test-Path $doom_src) {
    Write-Host "Building DOOM cell..."
    $doomOut = & cargo build --release @GuiCargo -p doom --target riscv64gc-unknown-none-elf -Z build-std=core,alloc 2>&1
    $doomCode = $LASTEXITCODE
    $doomOut | Select-Object -Last 3
    if ($doomCode -ne 0) { $script:FailedOptional += "doom" }
} else {
    Write-Host "Skipping DOOM (clone doomgeneric to $doom_src first)."
}

# Tetris (pure Rust) — no external deps, always buildable.
Write-Host "Building Tetris (pure Rust)..."
Remove-Item "$rel_dir/tetris" -Force -ErrorAction SilentlyContinue
Build-Cargo -What "tetris" -Mode optional -Tail 3 -Gui -Packages @('tetris')

# Tetris-C — the Banaxi-Tech/Tetris-OS source is vendored in-tree (MIT; see
# gui/cells/demos/tetris-c/build.rs for provenance and the one RISC-V change).
$tetris_os_src = "gui/cells/demos/tetris-c/src/c/tetris-os"
$tetris_c_source = Join-Path $tetris_os_src "src/tetris.c"
# Never package a prior binary when the optional source checkout is incomplete.
Remove-Item "$rel_dir/tetris-c" -Force -ErrorAction SilentlyContinue
if (Test-Path $tetris_c_source -PathType Leaf) {
    Write-Host "Building Tetris-C cell (Banaxi-Tech/Tetris-OS port)..."
    Build-Cargo -What "tetris-c" -Mode optional -Tail 3 -Gui -Packages @('tetris-c')
} elseif (Test-Path $tetris_os_src) {
    Write-Host "Skipping Tetris-C (vendored source incomplete: $tetris_c_source is missing)."
} else {
    Write-Host "Skipping Tetris-C (vendored source missing at $tetris_os_src)."
}

# Tetris-Lua — embeds Lua 5.4 + tetris.lua via include_bytes!, shared C sources from lua runtime.
Write-Host "Building Tetris-Lua cell..."
Remove-Item "$rel_dir/tetris-lua" -Force -ErrorAction SilentlyContinue
Build-Cargo -What "tetris-lua" -Mode optional -Tail 3 -Gui -Packages @('tetris-lua')

# /bin/python: a Tier 2 rust-std cell behind CELLOS_PYTHON (off | auto | require),
# same contract as scripts/gen-disk-ci.sh. Its build is bash-only (sysroot overlay,
# json target), so the default is `require` on Linux and `auto` on Windows, where a
# missing toolchain skips python. The previous artifact goes first in every mode,
# so `off` or a skipped `auto` can never ship one.
Remove-Item "$rel_dir/python" -Force -ErrorAction SilentlyContinue
$python_mode = if ($env:CELLOS_PYTHON) { $env:CELLOS_PYTHON } elseif ($IsLinux) { "require" } else { "auto" }
if ($python_mode -notin @("off", "auto", "require")) {
    Write-Host "ERROR: CELLOS_PYTHON must be off, auto or require" -ForegroundColor Red
    exit 1
}
if ($python_mode -ne "off") {
    $monty_ready = Test-Path "third_party/monty-src/crates/monty/Cargo.toml"
    $bash_ready = [bool](Get-Command bash -ErrorAction SilentlyContinue)
    if ($python_mode -eq "auto" -and -not ($monty_ready -and $bash_ready)) {
        Write-Host "CELLOS_PYTHON=auto: Monty sources or bash missing; no /bin/python"
    } else {
        Write-Host "Building python cell (rust-std, riscv64)..."
        $saved_target = $env:CARGO_BUILD_TARGET; $saved_flags = $env:RUSTFLAGS
        Remove-Item Env:CARGO_BUILD_TARGET, Env:RUSTFLAGS -ErrorAction SilentlyContinue
        $python_out = & bash scripts/build-python-cell.sh riscv64 2>&1
        $python_status = $LASTEXITCODE
        $env:CARGO_BUILD_TARGET = $saved_target; $env:RUSTFLAGS = $saved_flags
        $python_out | ForEach-Object { Write-Host $_ }
        $python_elf = ($python_out | Select-String '^PYTHON_ELF=(.+)$' | Select-Object -Last 1).Matches.Groups[1].Value
        if ($python_status -ne 0 -or -not $python_elf -or -not (Test-Path $python_elf)) {
            Write-Host "ERROR: build-python-cell.sh failed (CELLOS_PYTHON=$python_mode)" -ForegroundColor Red
            exit 1
        }
        Copy-Item $python_elf "$rel_dir/python" -Force
    }
}

# 1c. Build Zig cells (opt-in: CELLOS_ZIG_CELLS=1 and zig 0.13+ in PATH).
$zig_elfs = @{}
$zig_output = & pwsh "$kernel_root/scripts/build-zig-cells.ps1" 2>&1
foreach ($line in $zig_output) {
    if ($line -match '^cell:(.+)=(.+)$') {
        $zig_elfs[$Matches[1]] = $Matches[2]
        Write-Host "  Zig cell ready: $($Matches[1]) -> $($Matches[2])"
    } else {
        Write-Host $line
    }
}

# ── Cell binary signing (Ed25519) ────────────────────────────────────────────
# Sign every cell ELF with the dev key before embedding, unconditionally — a
# cell with no __ViCell_sig is DENIED at spawn under the `signing-required`
# feature, and the guest never reaches a shell. The dev seed [0x43]*32 is fixed
# so rebuilds are reproducible and no key paste is required.
#
# Signing goes through `scripts/cellos-sign`, never the low-level signer: the
# signature attests that the pipeline enforced F1 and F5 (Spec 18 §2.1), and
# only that wrapper runs the check. A dev-key signature carries the same claim
# as a production one, because every local and QEMU image is a dev-key build.
# One invocation for the whole set — the F1 scan is per-tree, not per-binary.
#
# cellos-sign reads $env:OBJCOPY to select the correct cross-objcopy binary.
# Probed like the compiler above, since a host objcopy cannot read these ELFs.
if (-not $env:OBJCOPY) {
    $env:OBJCOPY = Resolve-CrossTool @('riscv-none-elf-objcopy', 'riscv64-unknown-elf-objcopy') 'riscv cross objcopy'
}
Write-Host "Signing cell binaries (Ed25519 dev key, objcopy=$($env:OBJCOPY))..."
$sign_script = "scripts/cellos-sign"
if (-not (Test-Path $sign_script)) {
    Write-Host "ERROR: $sign_script not found — run from the Cellos repo root." -ForegroundColor Red
    exit 1
}

$cells_to_sign = New-Object System.Collections.Generic.List[string]
function Add-CellToSign {
    param([string]$Path)
    if (-not (Test-Path $Path)) { return }  # optional cells handled below
    $cells_to_sign.Add($Path)
}

function Add-RequiredCellToSign {
    param([string]$Path, [string]$What)
    if (-not (Test-Path $Path -PathType Leaf)) {
        Write-Host "FATAL: required $What artifact missing at $Path — refusing to sign a partial image." -ForegroundColor Red
        exit 1
    }
    $cells_to_sign.Add($Path)
}

# Collect the cells that are embedded / placed in the disk image.
Add-RequiredCellToSign "$rel_dir/app-init" "app-init"
Add-RequiredCellToSign "$rel_dir/cellbox" "cellbox"
Add-CellToSign "$rel_dir/platform"
Add-RequiredCellToSign "$rel_dir/service-vfs" "service-vfs"
Add-RequiredCellToSign "$rel_dir/service-config" "service-config"
Add-CellToSign "$rel_dir/service-net"
Add-RequiredCellToSign "$rel_dir/service-kms" "service-kms"
Add-CellToSign "$rel_dir/service-net-broker"
Add-CellToSign "$rel_dir/service-compositor"
Add-RequiredCellToSign "$rel_dir/supervisor" "supervisor"
Add-CellToSign "$rel_dir/driver-nvme"
Add-CellToSign "$rel_dir/driver-e1000"
Add-CellToSign "$rel_dir/driver-virtio-net"
Add-CellToSign "$rel_dir/driver-virtio-blk"
Add-CellToSign "$rel_dir/driver-virtio-gpu"
Add-CellToSign "$rel_dir/service-ai"
Add-CellToSign "$rel_dir/service-httpd"
Add-CellToSign "$rel_dir/ai-test"
Add-CellToSign "$rel_dir/service-input"
Add-RequiredCellToSign "$rel_dir/bench" "app-bench (bench binary)"
Add-CellToSign "$rel_dir/bench-probe"
if ($include_capacity_probe) { Add-CellToSign "$rel_dir/capacity-probe" }
# app-net-tools is a package, not a binary: sign each tool it builds. An unsigned
# tool is admitted only as a Tier-2 domain, which the shell cannot launch.
foreach ($net_tool in @("curl", "wget", "nc", "mqtt", "ping")) { Add-CellToSign "$rel_dir/$net_tool" }
Add-CellToSign "$rel_dir/app-sys-tools"
Add-CellToSign "$rel_dir/robot-demo"
Add-CellToSign "$rel_dir/robot-dashboard"
Add-CellToSign "$rel_dir/fb-console"
Add-CellToSign "$rel_dir/desktop"
Add-CellToSign "$rel_dir/ocel"
Add-RequiredCellToSign "$rel_dir/service-activator" "service-activator"
if ($env:CELLOS_NO_OCEL_QUICKJS -ne "1") { Add-CellToSign "$rel_dir/ocel-quickjs" }
if ($env:CELLOS_NO_OCEL_PDF -ne "1") { Add-CellToSign "$rel_dir/ocel-pdf" }
Add-CellToSign "$rel_dir/hypha-llm-gateway"
Add-CellToSign "$rel_dir/hypha-core"
Add-CellToSign "$rel_dir/hypha-tool-fs"
Add-CellToSign "$rel_dir/hypha-tool-sys"
Add-CellToSign "$rel_dir/hypha-tool-spawn"
Add-CellToSign "$rel_dir/input-test"
Add-CellToSign "$rel_dir/window-policy-probe"
Add-RequiredCellToSign "$rel_dir/viui-demo" "viui-demo"
Add-CellToSign "$rel_dir/app-https-demo"
Add-CellToSign "$rel_dir/http-smoke"
Add-CellToSign "$rel_dir/cfi-test"
Add-CellToSign "$rel_dir/wx-test"
Add-CellToSign "$rel_dir/vfs-test"
Add-RequiredCellToSign "$rel_dir/fixture-launcher" "fixture-launcher"
Add-RequiredCellToSign "$rel_dir/backend-supervisor" "backend-supervisor"
Add-RequiredCellToSign "$rel_dir/backend-worker" "backend-worker"
Add-RequiredCellToSign "$rel_dir/hotswap-demo-v1" "hotswap-demo-v1"
Add-RequiredCellToSign "$rel_dir/hotswap-demo-v2" "hotswap-demo-v2"
Add-CellToSign "$rel_dir/ls"
Add-CellToSign "$rel_dir/cat"
Add-CellToSign "$rel_dir/echo"
Add-CellToSign "$rel_dir/ps"
Add-CellToSign "$rel_dir/kill"
Add-CellToSign "$rel_dir/shutdown"
Add-RequiredCellToSign "$rel_dir/free" "app-sys-tools (free binary)"
Add-RequiredCellToSign "$rel_dir/hotswap" "app-sys-tools (hotswap binary)"
if (Test-Path "$rel_dir/lua")          { Add-CellToSign "$rel_dir/lua" }
if (Test-Path "$rel_dir/doom")         { Add-CellToSign "$rel_dir/doom" }
if (Test-Path "$rel_dir/tetris")       { Add-CellToSign "$rel_dir/tetris" }
if (Test-Path "$rel_dir/tetris-c")     { Add-CellToSign "$rel_dir/tetris-c" }
if (Test-Path "$rel_dir/tetris-lua")   { Add-CellToSign "$rel_dir/tetris-lua" }
if (Test-Path "$rel_dir/python")       { Add-CellToSign "$rel_dir/python" }
if (Test-Path "$rel_dir/posix-shim-test") { Add-CellToSign "$rel_dir/posix-shim-test" }
# Sign Zig cells
foreach ($zig_path in $zig_elfs.Values) {
    if (Test-Path $zig_path) { Add-CellToSign $zig_path }
}

if ($cells_to_sign.Count -gt 0) {
    Write-Host "  cellos-sign --sign ($($cells_to_sign.Count) cells)"
    $sign_targets = $cells_to_sign.ToArray()
    & $python $sign_script --objcopy $env:OBJCOPY --sign $sign_targets
    if ($LASTEXITCODE -ne 0) {
        Write-Host "ERROR: cellos-sign refused — F1/F5 check failed or signing failed." -ForegroundColor Red
        exit 1
    }
}

Write-Host "All cells signed."

# 1b. Update kernel embedded cells (init, shell, vfs, config) from release builds.
# These 4 cells are embedded in kernel_fs.img via include_bytes!.
# NOTE: cells are already signed in-place by cellos-sign above.
Write-Host "Updating kernel embedded cells..."
$embedded = "kernel/src/embedded"
# Only `init` is embedded as a separate blob (kernel/src/main.rs INIT_ELF).
# shell/vfs/config/lua ship inside kernel_fs.img — the old standalone copies
# were dead weight that churned git on every gen_disk run.
# The directory holds only build outputs (gitignored), so a fresh checkout lacks it.
New-Item -ItemType Directory -Force $embedded | Out-Null
Copy-Item "$rel_dir/app-init"       "$embedded/init"   -Force

# 2. Paths — all bootstrap table entries use RELEASE builds.
$init_bin   = "$rel_dir/app-init"
$shell_bin  = "$rel_dir/cellbox"
$vfs_bin    = "$rel_dir/service-vfs"
$config_bin = "$rel_dir/service-config"
$lua_bin    = "$rel_dir/lua"
$doom_bin   = "$rel_dir/doom"              # DOOM cell (needs doomgeneric clone first)
$doom_wad   = "doom1.wad"                  # shareware WAD — place at d:/ViCell/doom1.wad
$tetris_bin     = "$rel_dir/tetris"        # Tetris — pure Rust, no external deps
$tetris_c_bin   = "$rel_dir/tetris-c"     # Tetris-C — Banaxi-Tech/Tetris-OS port
$tetris_lua_bin = "$rel_dir/tetris-lua"   # Tetris-Lua — Lua 5.4 embedded, tetris.lua included
$bench_bin       = "$rel_dir/bench"             # Phase 22 benchmark cell
$bench_probe_bin = "$rel_dir/bench-probe"      # bench probe/load child (VA 0x19000000)
$capacity_probe_bin = "$rel_dir/capacity-probe" # A2/A3 OOM + MemInfo runtime probe
$input_bin  = "$rel_dir/service-input"     # Phase 14: input service cell
$net_bin    = "$rel_dir/service-net"       # Phase 15: network service cell
$kms_bin          = "$rel_dir/service-kms"        # Phase 02B: node-identity authority
$net_broker_bin   = "$rel_dir/service-net-broker" # L.0: cluster net-broker cell
$supervisor_bin   = "$rel_dir/supervisor"         # Kernel Boundary Law: hotswap orchestration
$platform_bin     = "$rel_dir/platform"            # Kernel Boundary Law: PCIe ECAM Platform Cell
$nvme_bin         = "$rel_dir/driver-nvme"        # Kernel Boundary Law: NVMe PCIe Driver Cell
$e1000_bin        = "$rel_dir/driver-e1000"       # Kernel Boundary Law: e1000 PCIe Driver Cell
$virtio_net_bin   = "$rel_dir/driver-virtio-net"  # Kernel Boundary Law: VirtIO MMIO NIC Driver Cell
$virtio_blk_bin   = "$rel_dir/driver-virtio-blk"  # G2 loader redesign: VirtIO MMIO Block Driver Cell
$virtio_gpu_bin   = "$rel_dir/driver-virtio-gpu"  # Kernel Boundary Law: VirtIO GPU Driver Cell
$comp_bin      = "$rel_dir/service-compositor" # Phase 16: compositor + GPU
$ai_bin        = "$rel_dir/service-ai"        # Spec 24: unified AI inference service
$ai_test_bin   = "$rel_dir/ai-test"           # Spec 24: inference oracle cell
$ai_model      = "models/tiny-llama-64.gguf"  # Spec 24: deterministic tiny model fixture
$fb_console_bin = "$rel_dir/fb-console"       # HMI: mirror kernel log to HDMI screen
$desktop_bin   = "$rel_dir/desktop"
$ocel_bin      = "$rel_dir/ocel"
$ocel_quickjs_bin = "$rel_dir/ocel-quickjs"
$activator_bin = "$rel_dir/service-activator" # Ocel engine activation (OCEL_ACTIVATOR)
$robot_demo_bin = "$rel_dir/robot-demo"       # G1 sensor→actuator reference demo
$dashboard_bin = "$rel_dir/robot-dashboard"  # G1 Lipos v2 dashboard demo
$hypha_llm_bin = "$rel_dir/hypha-llm-gateway" # Hypha P0 — LLM network gateway
$hypha_core_bin = "$rel_dir/hypha-core"       # Hypha P1 — agent brain (chat)
$hypha_tool_fs_bin    = "$rel_dir/hypha-tool-fs"    # Hypha P2 — filesystem tool cell
$hypha_tool_sys_bin   = "$rel_dir/hypha-tool-sys"   # Hypha P3 — system introspection tool cell
$hypha_tool_spawn_bin = "$rel_dir/hypha-tool-spawn" # Hypha P3 — cell lifecycle tool cell
$nc_bin     = "$rel_dir/nc"               # Phase A: TCP netcat tool
$curl_bin   = "$rel_dir/curl"             # Phase B: HTTP GET client
$wget_bin   = "$rel_dir/wget"             # Phase U: HTTP wget tool
$httpd_bin  = "$rel_dir/service-httpd"   # Phase U: HTTP server
$mqtt_bin   = "$rel_dir/mqtt"             # Phase X-5: MQTT client
$posix_shim_test_bin = "$rel_dir/posix-shim-test"  # Tier 1b POSIX shim test cell
$input_test_bin      = "$rel_dir/input-test"       # P05 bare-cell input delivery test
$window_policy_probe_bin = "$rel_dir/window-policy-probe" # Compositor raise/focus integration probe
$viui_demo_bin = "$rel_dir/viui-demo" # Generated Lipos managed-surface runtime oracle
# Zig cells — paths resolved by build-zig-cells.ps1 into $zig_elfs hashtable
$https_demo_bin = "$rel_dir/app-https-demo"  # G14 TLS server-auth e2e gate (shell: `https-demo`)
$http_smoke_bin = "$rel_dir/http-smoke"      # ostd::http + ostd::json e2e gate (shell: `http-smoke`)
$cfi_test_bin   = "$rel_dir/cfi-test"        # Layer-2 CFI violation test (shell: `cfi-test`)
$wx_test_bin    = "$rel_dir/wx-test"         # W^X violation test (shell: `wx-test`)
$vfs_test_bin   = "$rel_dir/vfs-test"        # directory-capability pioneer (shell: `vfs-test`)
$fixture_launcher_bin = "$rel_dir/fixture-launcher" # launches the boot test fixtures init used to start
$hotswap_demo_v1_bin = "$rel_dir/hotswap-demo-v1"  # M4.1 hotswap demo cell v1
$hotswap_demo_v2_bin = "$rel_dir/hotswap-demo-v2"  # M4.1 hotswap demo cell v2
$backend_supervisor_bin = "$rel_dir/backend-supervisor"  # B0 actor/supervisor witness (shell: `backend-supervisor`)
$backend_worker_bin     = "$rel_dir/backend-worker"      # B0 supervised worker (spawned by the supervisor)
$tier2_smoke_bin   = "$rel_dir/tier2-smoke"
$tier2_exploit_bin = "$rel_dir/tier2-exploit"
$ls_bin   = "$rel_dir/ls"    # M3.2 embedded debug utils
$cat_bin  = "$rel_dir/cat"
$echo_bin = "$rel_dir/echo"
$ps_bin   = "$rel_dir/ps"
$kill_bin = "$rel_dir/kill"
$shutdown_bin = "$rel_dir/shutdown"
$free_bin = "$rel_dir/free"
$hotswap_bin = "$rel_dir/hotswap"

foreach ($pair in @(
    @{ Path = $init_bin;   Name = "app-init" },
    @{ Path = $shell_bin;  Name = "cellbox" },
    @{ Path = $vfs_bin;    Name = "service-vfs" },
    @{ Path = $config_bin; Name = "service-config" }
)) {
    if (-not (Test-Path $pair.Path)) {
        Write-Host "Error: $($pair.Name) not found at $($pair.Path)"
        exit 1
    }
}

if (-not (Test-Path $lua_bin)) {
    Write-Host "Warning: Lua binary not found - skipping Lua in FAT32 image."
    $lua_bin = $null
}

if (-not (Test-Path $doom_bin)) {
    Write-Host "Warning: DOOM binary not found - skipping DOOM in FAT32 image."
    $doom_bin = $null
}
if (-not (Test-Path $doom_wad)) {
    Write-Host "Warning: doom1.wad not found at $doom_wad - skipping WAD in FAT32 image."
    $doom_wad = $null
}

if (-not (Test-Path $upy_bin)) {
    Write-Host "Warning: MicroPython binary not found - skipping python in FAT32 image."
    $upy_bin = $null
}

if (-not (Test-Path $bench_bin)) {
    Write-Host "Warning: bench binary not found - run 'cargo build -p app-bench' first."
    $bench_bin = $null
}

# 3a. Generate kernel_fs.img (small embedded FAT32, ~8 MB, with release cells).
#     This image is embedded in the kernel binary via ramdisk.rs.
Write-Host "Generating kernel_fs.img (embedded FAT32, release cells)..."
# Repo-relative, NOT $env:TEMP: that variable is unset on the Linux CI runners, where
# "$env:TEMP/ViCell_kfs" collapsed to "/ViCell_kfs" at the filesystem root. The
# New-Item there failed with "Access to the path '/ViCell_kfs' is denied" and, because
# Set-Content errors are non-terminating, the script carried on and quietly shipped a
# CI image with no /etc/hostname and no /readme.txt. Only an explicit exit-code check
# on the next writer turned that into a visible failure.
$tmpDir = "target/ViCell_kfs"
New-Item -ItemType Directory -Force $tmpDir | Out-Null
Set-Content -Path "$tmpDir/hostname" -Value "ViCell" -NoNewline -Encoding ascii
Set-Content -Path "$tmpDir/readme"   -Value "Welcome to ViCell!" -NoNewline -Encoding ascii

# Signed operator policy. Without it the kernel takes the `Absent` branch, which is
# dev-permissive — every capability survives untouched and nothing exercises the
# policy layer. Since this is the image the integration suite boots, leaving it out
# means those tests can never catch a policy regression.
#
# sign-policy.py round-trip-decodes the blob before writing, so an entry outside the
# kernel's domain masks fails HERE rather than becoming PolicyState::Invalid →
# DenyAll on a booted device. It is signed with the DEV fleet key, which only
# verifies while the kernel carries the default `dev-policy-key` feature; an image
# with this blob built without that feature is Invalid → DenyAll for every cell
# outside vfs/shell/net.
$policy_bin = "$tmpDir/POLICY.BIN"
& $python "scripts/sign-policy.py" --out $policy_bin
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $policy_bin)) {
    Write-Host "FATAL: sign-policy.py failed — need 'pip install cryptography'." -ForegroundColor Red
    exit 1
}
# G2 kernel-shrink: VIFS1 carries ONLY what must resolve before/without VFS.
#   1. Bootstrap cells (loader::early::BOOTSTRAP_CELLS + init): the chain that
#      brings up the Block Cell + VFS with no block driver in the kernel.
#   2. Kernel-FD-only data: /doom1.wad — DOOM reads it through mlibc → kernel
#      Open/Read syscalls, which resolve against VIFS1 only (kernel/src/fs.rs).
#      Moving it out needs mlibc file I/O → VFS routing (tracked in TODO).
#   3. /bin/free: the focused standalone MemInfo gate deliberately uses the
#      shell's explicit `exec` builtin, whose File::open reads Kernel-FS/VIFS1
#      before SpawnFromElf; the P6 table is not visible on that path.
#   4. hotswap-demo-v1/v2: kernel-side hotswap (cell/hotswap.rs) loads the new
#      ELF via loader::spawn_from_path (VIFS1/P2 only — no VFS from kernel).
# Everything else lives in the disk cell-store (table_args → P2 table + P6 FAT)
# and is spawned via VFS + sys_spawn_from_elf (ostd sys_spawn_from_path does
# this automatically once service::VFS is registered).
$kfs_args = @(
    "kernel/src/embedded/kernel_fs.img",
    "$rel_dir/app-init",       "/bin/init",
    "$rel_dir/cellbox",      "/bin/cellbox",
    "$rel_dir/service-vfs",    "/bin/vfs",
    "$rel_dir/service-config", "/bin/config",
    "$tmpDir/hostname",        "/etc/hostname",
    "$tmpDir/readme",          "/readme.txt",
    # Root-level, 8.3-uppercase — kernel/src/policy.rs reads exactly /POLICY.BIN.
    # Anywhere else and the kernel reports "absent" and silently falls back to
    # dev-permissive, which is worse than no policy because the image looks
    # provisioned.
    $policy_bin,               "/POLICY.BIN"
)
if (Test-Path $platform_bin)   { $kfs_args += @($platform_bin,   "/bin/platform") }
if (Test-Path $virtio_blk_bin) { $kfs_args += @($virtio_blk_bin, "/bin/block") }
if ($doom_wad)  { $kfs_args += @($doom_wad, "/doom1.wad") }
# Document fixture for the Ocel browser lane (tests/integration/tests/ocel-browser.rs):
# a VIFS1 data file, not a cell. Keep in sync with scripts/gen-disk-ci.sh's kfs_args.
$ocel_fixture = Join-Path (Get-Location) "tests/fixtures/ocel-js-demo.html"
if (Test-Path $ocel_fixture) { $kfs_args += @($ocel_fixture, "/data/ocel-js-demo.html") }
$pdf_fixture = Join-Path (Get-Location) "tests/fixtures/ocel-pdf-demo.pdf"
if (Test-Path $pdf_fixture) { $kfs_args += @($pdf_fixture, "/data/ocel-pdf-demo.pdf") }
foreach ($extension in @("html", "css", "js")) {
    $web_fixture = Join-Path (Get-Location) "tests/fixtures/ocel-native-web.$extension"
    if (Test-Path $web_fixture) { $kfs_args += @($web_fixture, "/data/ocel-native-web.$extension") }
}
$static_fixture = Join-Path (Get-Location) "tests/fixtures/ocel-static-demo.html"
if (Test-Path $static_fixture) { $kfs_args += @($static_fixture, "/data/ocel-static-demo.html") }
if (Test-Path $ocel_bin) { $kfs_args += @($ocel_bin, "/bin/ocel") }
if ((Test-Path "$rel_dir/ocel-pdf") -and ($env:CELLOS_NO_OCEL_PDF -ne "1")) {
    $kfs_args += @("$rel_dir/ocel-pdf", "/bin/ocel-pdf")
}
# QuickJS engine cell: VIFS1-resident so `init`'s kernel-loader route can reach
# it without the VFS cell holding the whole ELF in its own heap.
if ((Test-Path "$rel_dir/ocel-quickjs") -and ($env:CELLOS_NO_OCEL_QUICKJS -ne "1")) {
    $kfs_args += @("$rel_dir/ocel-quickjs", "/bin/ocel-quickjs")
}
if (Test-Path $hotswap_demo_v1_bin) { $kfs_args += @($hotswap_demo_v1_bin, "/bin/hotswap-demo-v1") }
if (Test-Path $hotswap_demo_v2_bin) { $kfs_args += @($hotswap_demo_v2_bin, "/bin/hotswap-demo-v2") }
# The shell's foreground launch reads the boot ramdisk; the hotswap CLI must be
# there, next to the demos it drives (a cell-table-only copy fails with Io).
if (Test-Path $hotswap_bin) { $kfs_args += @($hotswap_bin, "/bin/hotswap") }
# B0 actor/supervisor witness: the supervisor carries SpawnCap, and the shell's
# ELF route deliberately refuses a non-empty ceiling to caller-supplied bytes
# (launch_profile::authorize). An authority-bearing cell therefore has to resolve
# through the kernel loader, i.e. live in VIFS1 — the same class as the hotswap
# demos above. The worker stays out of VIFS1: it is capability-free and the
# supervisor spawns it through VFS + SpawnFromElf, so it belongs in the disk
# cell-store with everything else.
if (Test-Path $backend_supervisor_bin) { $kfs_args += @($backend_supervisor_bin, "/bin/backend-supervisor") }
$kfs_args += @($free_bin, "/bin/free")
# bench + bench-probe: same kernel-spawn-bound class as the hotswap demos —
# bench re-spawns itself/its probe via sys_spawn_pinned, which resolves through
# the KERNEL loader (VIFS1/P2 only, no VFS), so the child spawns need VIFS1.
if ($bench_bin)                       { $kfs_args += @($bench_bin,       "/bin/bench") }
if (Test-Path "$rel_dir/bench-probe") { $kfs_args += @($bench_probe_bin, "/bin/bench-probe") }
# hypha + tool-spawn: the reviewed shell/hypha launch edges carry `spawn`, and
# `launch_profile::authorize` refuses a capability-bearing ELF route
# ("caller-owned bytes must not borrow authority"), so the shell's VFS+grant
# attempt is denied and the spawn falls back to the raw SpawnFromPath route —
# which resolves through the KERNEL loader. That loader reads VIFS1 and, for
# non-bootstrap paths, the block table; but `EarlyLoader::probe()` runs before
# any block driver exists on RV64 and is never retried, so the block table stays
# unprobed and VIFS1 is the only source that answers. Without these two rows
# `/bin/hypha` is denied on both routes ("command not found") and the app is
# unreachable from the console; `/bin/tool-spawn` is the same case one level
# down, on Hypha's own child edge.
if (Test-Path $hypha_core_bin)        { $kfs_args += @($hypha_core_bin,  "/bin/hypha") }
if (Test-Path $hypha_tool_spawn_bin)  { $kfs_args += @($hypha_tool_spawn_bin, "/bin/tool-spawn") }
# Hypha's llm-gateway child edge carries NET_CLIENT, so the ELF-route fallback refuses it.
if (Test-Path $hypha_llm_bin)         { $kfs_args += @($hypha_llm_bin,   "/bin/llm-gateway") }
# Shell foreground launches resolve only through the kernel loader (VIFS1/P2),
# so a disk-only program fails with "foreground preparation failed: Io". httpd's
# edge carries NET_LISTENER, so the ELF-route fallback refuses it and VIFS1 is its
# only source. Keep in sync with scripts/gen-disk-ci.sh.
if (Test-Path $shutdown_bin)        { $kfs_args += @($shutdown_bin,        "/bin/shutdown") }
if (Test-Path $posix_shim_test_bin) { $kfs_args += @($posix_shim_test_bin, "/bin/posix-shim-test") }
if (Test-Path $http_smoke_bin)      { $kfs_args += @($http_smoke_bin,      "/bin/http-smoke") }
if (Test-Path $nc_bin)              { $kfs_args += @($nc_bin,              "/bin/nc") }
if (Test-Path $curl_bin)            { $kfs_args += @($curl_bin,            "/bin/curl") }
if (Test-Path $wget_bin)            { $kfs_args += @($wget_bin,            "/bin/wget") }
if (Test-Path $mqtt_bin)            { $kfs_args += @($mqtt_bin,            "/bin/mqtt") }
if (Test-Path $httpd_bin)           { $kfs_args += @($httpd_bin,           "/bin/httpd") }
if (Test-Path $shell_bin)           { $kfs_args += @($shell_bin,           "/bin/cellbox-ssh") }
if (Test-Path $tier2_smoke_bin)     { $kfs_args += @($tier2_smoke_bin,     "/bin/tier2-smoke") }
if (Test-Path $tier2_exploit_bin)   { $kfs_args += @($tier2_exploit_bin,   "/bin/tier2-exploit") }
# `/bin/lua-net` is the same signed file as `/bin/lua` at a second path: its
# reviewed launch edge carries NET_CLIENT, while `/bin/lua` keeps no network right
# (D-N3; user decision 2026-11-10). Like httpd, the ELF-route fallback refuses a
# network edge, so VIFS1 is its only source.
if ($lua_bin)                       { $kfs_args += @($lua_bin,             "/bin/lua-net") }
# The shell's foreground launch resolves /bin/python only through the kernel loader.
if (Test-Path "$rel_dir/python")    { $kfs_args += @("$rel_dir/python",    "/bin/python") }
if ($include_capacity_probe -and (Test-Path $capacity_probe_bin)) {
    $kfs_args += @($capacity_probe_bin, "/bin/capacity-probe")
}
$table_args = @(
    "disk_v3.img",
    "/bin/vfs=$vfs_bin",
    "/bin/config=$config_bin",
    "/bin/cellbox=$shell_bin",
    "/bin/cellbox-ssh=$shell_bin"
)
if ($lua_bin)   { $table_args += "/bin/lua=$lua_bin" }
# Games moved off VIFS1 (G2 kernel-shrink) — spawn from the cell-store via VFS.
# DOOM's WAD stays in VIFS1 (/doom1.wad — kernel-FD read path); only the binary
# moves here.
if ($doom_bin)  { $table_args += "/bin/doom=$doom_bin" }
if (Test-Path $tetris_bin)     { $table_args += "/bin/tetris=$tetris_bin" }
if (Test-Path $tetris_c_bin)   { $table_args += "/bin/tetris-c=$tetris_c_bin" }
if (Test-Path $tetris_lua_bin) { $table_args += "/bin/tetris-lua=$tetris_lua_bin" }
if ($bench_bin)       { $table_args += "/bin/bench=$bench_bin" }
if (Test-Path "$rel_dir/bench-probe") { $table_args += "/bin/bench-probe=$bench_probe_bin" }
if ($include_capacity_probe -and (Test-Path $capacity_probe_bin)) {
    $table_args += "/bin/capacity-probe=$capacity_probe_bin"
}
if (Test-Path $input_bin) { $table_args += "/bin/input=$input_bin" }
if (Test-Path $net_bin)   { $table_args += "/bin/net=$net_bin" }
if (Test-Path $kms_bin) { $table_args += "/bin/kms=$kms_bin" }
if (Test-Path $net_broker_bin) { $table_args += "/bin/net-broker=$net_broker_bin" }
if (Test-Path $supervisor_bin) { $table_args += "/bin/supervisor=$supervisor_bin" }
if (Test-Path $platform_bin)   { $table_args += "/bin/platform=$platform_bin" }
if (Test-Path $nvme_bin)       { $table_args += "/bin/nvme=$nvme_bin" }
if (Test-Path $e1000_bin)      { $table_args += "/bin/e1000=$e1000_bin" }
if (Test-Path $virtio_net_bin) { $table_args += "/bin/virtio-net=$virtio_net_bin" }
if (Test-Path $virtio_blk_bin) { $table_args += "/bin/block=$virtio_blk_bin" }
if (Test-Path $virtio_gpu_bin) { $table_args += "/bin/virtio-gpu=$virtio_gpu_bin" }
if (Test-Path $comp_bin)        { $table_args += "/bin/compositor=$comp_bin" }
if (Test-Path $fb_console_bin)  { $table_args += "/bin/fb-console=$fb_console_bin" }
if (Test-Path $desktop_bin)     { $table_args += "/bin/desktop=$desktop_bin" }
if (Test-Path $ocel_bin)        { $table_args += "/bin/ocel=$ocel_bin" }
# The engine activator ships with the viewer, engines or not: a static-viewer image
# still answers "engine unavailable" through it.
if (Test-Path $ocel_bin)        { $table_args += "/bin/activator=$activator_bin" }
if ((Test-Path "$rel_dir/ocel-pdf") -and ($env:CELLOS_NO_OCEL_PDF -ne "1")) {
    $table_args += "/bin/ocel-pdf=$rel_dir/ocel-pdf"
}
# Optional engines are activated by /bin/activator only on demand. An image without
# QuickJS is a static viewer, not a statement-matcher fallback.
if ((Test-Path $ocel_quickjs_bin) -and ($env:CELLOS_NO_OCEL_QUICKJS -ne "1")) {
    $table_args += "/bin/ocel-quickjs=$ocel_quickjs_bin"
}
if (Test-Path $robot_demo_bin)  { $table_args += "/bin/robot-demo=$robot_demo_bin" }
if (Test-Path $dashboard_bin)   { $table_args += "/bin/robot-dashboard=$dashboard_bin" }
if (Test-Path $hypha_llm_bin)      { $table_args += "/bin/llm-gateway=$hypha_llm_bin" }
if (Test-Path $hypha_core_bin)     { $table_args += "/bin/hypha=$hypha_core_bin" }
if (Test-Path $hypha_tool_fs_bin)    { $table_args += "/bin/tool-fs=$hypha_tool_fs_bin" }
if (Test-Path $hypha_tool_sys_bin)   { $table_args += "/bin/tool-sys=$hypha_tool_sys_bin" }
if (Test-Path $hypha_tool_spawn_bin) { $table_args += "/bin/tool-spawn=$hypha_tool_spawn_bin" }
if (Test-Path $nc_bin)    { $table_args += "/bin/nc=$nc_bin" }
if (Test-Path $curl_bin)  { $table_args += "/bin/curl=$curl_bin" }
if (Test-Path $wget_bin)  { $table_args += "/bin/wget=$wget_bin" }
if (Test-Path $httpd_bin) { $table_args += "/bin/httpd=$httpd_bin" }
if (Test-Path $mqtt_bin)  { $table_args += "/bin/mqtt=$mqtt_bin" }
if (Test-Path $posix_shim_test_bin) { $table_args += "/bin/posix-shim-test=$posix_shim_test_bin" }
# Spec 24: the inference service resolves /bin/ai-model.gguf through the /bin overlay.
# The FAT cell-store keeps files at its root, so the basename IS the overlay name.
if (Test-Path $ai_bin)      { $table_args += "/bin/ai=$ai_bin" }
if (Test-Path $ai_test_bin) { $table_args += "/bin/ai-test=$ai_test_bin" }
if (Test-Path $ai_model)    { $table_args += "/bin/ai-model.gguf=$ai_model" }
if (Test-Path $input_test_bin)      { $table_args += "/bin/input-test=$input_test_bin" }
if (Test-Path $window_policy_probe_bin) { $table_args += "/bin/window-policy-probe=$window_policy_probe_bin" }
$table_args += "/bin/viui-demo=$viui_demo_bin"
if (Test-Path $https_demo_bin) { $table_args += "/bin/https-demo=$https_demo_bin" }
if (Test-Path $http_smoke_bin) { $table_args += "/bin/http-smoke=$http_smoke_bin" }
if (Test-Path $cfi_test_bin)   { $table_args += "/bin/cfi-test=$cfi_test_bin" }
if (Test-Path $wx_test_bin)    { $table_args += "/bin/wx-test=$wx_test_bin" }
if (Test-Path $vfs_test_bin)   { $table_args += "/bin/vfs-test=$vfs_test_bin" }
$table_args += "/bin/fixture-launcher=$fixture_launcher_bin"
if (Test-Path $hotswap_demo_v1_bin) { $table_args += "/bin/hotswap-demo-v1=$hotswap_demo_v1_bin" }
if (Test-Path $hotswap_demo_v2_bin) { $table_args += "/bin/hotswap-demo-v2=$hotswap_demo_v2_bin" }
if (Test-Path $tier2_smoke_bin)   { $table_args += "/bin/tier2-smoke=$tier2_smoke_bin" }
if (Test-Path $tier2_exploit_bin) { $table_args += "/bin/tier2-exploit=$tier2_exploit_bin" }
if (Test-Path $backend_supervisor_bin) { $table_args += "/bin/backend-supervisor=$backend_supervisor_bin" }
if (Test-Path $backend_worker_bin)     { $table_args += "/bin/backend-worker=$backend_worker_bin" }
# Zig cells (Tier 1b) — added when CELLOS_ZIG_CELLS=1 and build-zig-cells.ps1 succeeds
foreach ($kv in $zig_elfs.GetEnumerator()) {
    $table_args += "/bin/$($kv.Key)=$($kv.Value)"
}
if (Test-Path $ls_bin)   { $table_args += "/bin/ls=$ls_bin" }
if (Test-Path $cat_bin)  { $table_args += "/bin/cat=$cat_bin" }
if (Test-Path $echo_bin) { $table_args += "/bin/echo=$echo_bin" }
if (Test-Path $ps_bin)   { $table_args += "/bin/ps=$ps_bin" }
if (Test-Path $kill_bin) { $table_args += "/bin/kill=$kill_bin" }
if (Test-Path $shutdown_bin) { $table_args += "/bin/shutdown=$shutdown_bin" }
if (Test-Path $free_bin) { $table_args += "/bin/free=$free_bin" }
if (Test-Path $hotswap_bin) { $table_args += "/bin/hotswap=$hotswap_bin" }
# Boot plan for the full RV64 image the boot suite and its sibling lanes run on:
# - input: the input service, which delivers every keystroke to the shell and apps.
# - ui: virtio-gpu + compositor (+ kms, fb-console, desktop). The GPU, compositor,
#   window-policy and Lipos lanes need them, and with a compositor registered
#   cellbox runs its graphical-image shell, where `cmd &` launches in the background.
# - ai: /bin/config + /bin/ai, used by ai-test and the http-infer/hypha-local-ai lanes and
#   supervised by init_gives_up_after_a_crash_storm.
$init_features = if ($env:CELLOS_INIT_FEATURES) { $env:CELLOS_INIT_FEATURES } else { 'input,ui,ai' }
$configArgs = @('--config-features', $init_features, '--config-output-dir', "$embedded/boot-config")
foreach ($entry in $table_args) {
    if ($entry -match '=') { $configArgs += @('--config-artifact', $entry) }
}
& $python "$tools_dir/mkfat32.py" @configArgs @kfs_args 2>&1
if ($LASTEXITCODE -ne 0) {
    Write-Host "FATAL: mkfat32.py failed — kernel_fs.img is invalid." -ForegroundColor Red
    exit 1
}
# Assert the layout instead of trusting the exit code. mkfat32 exits 0 for images
# whose destination paths were mangled (Git Bash rewrote /bin/... once, producing a
# well-formed FAT with a root directory literally named "C:"), and a missing
# /POLICY.BIN degrades silently to the dev-permissive branch.
$kfs_layout = & $python "$tools_dir/inspect_fat.py" "kernel/src/embedded/kernel_fs.img" 2>&1
if (($kfs_layout | Select-String -Quiet -SimpleMatch 'SFN POLICY.BIN') -eq $false -or
    ($kfs_layout | Select-String -Quiet -SimpleMatch "LFN 'vfs'") -eq $false) {
    Write-Host "FATAL: kernel_fs.img lacks /POLICY.BIN or /bin/vfs." -ForegroundColor Red
    $kfs_layout | Write-Host
    exit 1
}
Remove-Item -Recurse -Force $tmpDir
$kfs_mb = [Math]::Round((Get-Item "kernel/src/embedded/kernel_fs.img").Length/1MB,1)
Write-Host "  kernel_fs.img: ${kfs_mb} MB"

# 3b. Rebuild the kernel binary (embeds the new kernel_fs.img via include_bytes!).
#     Must be done before creating disk_v3.img so the test runner picks up the latest kernel.
Write-Host "Rebuilding kernel (embedding updated kernel_fs.img)..."
$env:RUSTFLAGS = "-C relocation-model=pic"
# Name the pair written above explicitly: without the override build.rs embeds
# whatever in-tree fallback it finds, so the kernel is not a function of this run.
$env:EMBEDDED_OVERRIDE = $embedded
$kernOut = & cargo build --release -p cellos-kernel `
    --target riscv64gc-unknown-none-elf `
    -Z build-std=core,alloc 2>&1
$kernCode = $LASTEXITCODE                     # capture BEFORE the pipe (see Build-Cargo)
$kernOut | Select-Object -Last 3
Remove-Item Env:/RUSTFLAGS
Remove-Item Env:/EMBEDDED_OVERRIDE
if ($kernCode -ne 0) {
    Write-Host "FATAL: kernel rebuild failed — disk would ship a stale kernel with an old kernel_fs.img." -ForegroundColor Red
    exit 1
}

# 3c. Create a blank disk image for VirtIO block — MBR layout (Milestone 2.5 P03).
#     P1 FAT32 @2048+524288 · P2 cell-table @526336+73664 · P3 snapshot @600000 · P4/P5 CellosFS
#     Must match tools/write-mbr.py and kernel/src/loader/disk_layout.rs.
& $python "scripts/generate-boot-config.py" --preserve-persistent "disk_v3.img" `
    --output-dir "$embedded/boot-config"
if ($LASTEXITCODE -ne 0) { throw "Cannot preserve operator boot configuration" }
Write-Host "Creating blank disk image (disk_v3.img, MBR, ~577 MB)..."
# Grown for the P6 FAT cell-store (G2 loader redesign): base LBA 1_062_144 +
# 65_536 sectors = 1_127_680. Written non-sparsely below, so the array is large
# but transient. P1-P4 in the MBR; P5/P6 are constant-addressed (see abi::disk).
$disk_sectors = 1127680
$diskSize = $disk_sectors * 512
$blankImg = New-Object byte[] $diskSize
[System.IO.File]::WriteAllBytes("disk_v3.img", $blankImg)
Write-Host "  Blank image created ($disk_sectors sectors)."

# 3c. Write the MBR partition table at LBA 0.
& $python "$tools_dir/write-mbr.py" "disk_v3.img" 2>&1
if ($LASTEXITCODE -ne 0) { throw "MBR write failed" }

# 3d. Format an empty FAT32 filesystem inside P1 (base LBA 2048).
#     65525+ data clusters at 8 sec/clus satisfy the FAT32 minimum.
Write-Host "Formatting FAT32 partition P1 (LBA 2048 + 524288 sectors)..."
& $python "$tools_dir/mkfat32_inplace.py" --config-dir "$embedded/boot-config" "disk_v3.img" 524288 2048 2>&1
if ($LASTEXITCODE -ne 0) { throw "FAT32 format failed - disk_v3.img may be corrupt" }

# 4. Append cell bootstrap table (for kernel early loader).
# Only include the cells that the kernel early loader needs: VFS, config, shell.
# Optionally include lua and bench when built.
Write-Host "Appending cell bootstrap table..."
& $python "$tools_dir/write-cell-table.py" @table_args
if ($LASTEXITCODE -ne 0) {
    Write-Host "FATAL: write-cell-table.py failed — disk_v3.img bootstrap table is invalid." -ForegroundColor Red
    exit 1
}

# ── P6: FAT cell-store (G2 loader redesign) ───────────────────────────────────
# Build a standalone FAT16 volume holding every cell ELF at the FAT ROOT (by
# basename), then write it into disk_v3.img at PART_CELLSTORE_BASE_LBA. The VFS
# `/bin` BinOverlay reads this after a VIFS1 miss, so non-bootstrap cells stay
# reachable once the raw P2 table + kernel block reader are retired (phases
# 05-06). Reuses $table_args (source of truth for the cell set) — VIFS1 wins in
# the overlay for cells present in both, so the superset is harmless.
$CELLSTORE_BASE_LBA = 1062144   # MUST match abi::disk::PART_CELLSTORE_BASE_LBA
$CELLSTORE_SECTORS  = 65536     # MUST match abi::disk::PART_CELLSTORE_SECTORS (32 MB)
Write-Host "Building FAT cell-store (P6 @ LBA $CELLSTORE_BASE_LBA)..."
$cellstore_args = @("cell_store.img")
foreach ($entry in $table_args) {
    if ($entry -notmatch '=') { continue }      # skip the leading "disk_v3.img" target arg
    $kv       = $entry -split '=', 2            # "/bin/<name>=<srcpath>"
    $basename = $kv[0] -replace '^/bin/', ''    # "<name>" — FAT root, matches FatBackend("/bin") strip
    $cellstore_args += @($kv[1], "/$basename")
}
& $python "$tools_dir/mkfat32.py" --sectors $CELLSTORE_SECTORS @cellstore_args
if ($LASTEXITCODE -ne 0) {
    Write-Host "FATAL: mkfat32.py failed — cell_store.img is invalid." -ForegroundColor Red
    exit 1
}
$storeBytes = [System.IO.File]::ReadAllBytes("cell_store.img")
if ($storeBytes.Length -gt ($CELLSTORE_SECTORS * 512)) {
    Write-Host "FATAL: cell_store.img ($([Math]::Round($storeBytes.Length/1MB,1)) MB) exceeds the $([int]($CELLSTORE_SECTORS/2048)) MB P6 window — grow PART_CELLSTORE_SECTORS + \$disk_sectors." -ForegroundColor Red
    exit 1
}
$dfs = [System.IO.File]::Open((Resolve-Path "disk_v3.img"), 'Open', 'Write')
$dfs.Seek([long]$CELLSTORE_BASE_LBA * 512, 'Begin') | Out-Null
$dfs.Write($storeBytes, 0, $storeBytes.Length)
$dfs.Close()
Remove-Item -Force "cell_store.img"
Write-Host "  cell-store written: $([Math]::Round($storeBytes.Length/1MB,1)) MB at LBA $CELLSTORE_BASE_LBA"

# Explicit offline blank-only native provisioning; host triple overrides the cell target.
$hostTriple = (& rustc -vV | Select-String '^host: (.+)$').Matches.Groups[1].Value
if (-not $hostTriple) { throw "Cannot determine Rust host target" }
$nativeReceipts = "disk_v3.img.cellosfs-receipts.$([guid]::NewGuid().ToString('N'))"
New-Item -ItemType Directory -Path $nativeReceipts | Out-Null
$savedRustflags = $env:RUSTFLAGS
$savedEncodedRustflags = $env:CARGO_ENCODED_RUSTFLAGS
try {
    Remove-Item Env:RUSTFLAGS -ErrorAction SilentlyContinue
    Remove-Item Env:CARGO_ENCODED_RUSTFLAGS -ErrorAction SilentlyContinue
    foreach ($base in @(800000, 931072)) {
        & cargo run --quiet --locked --manifest-path "$tools_dir/cellos-fs-provision/Cargo.toml" --target $hostTriple -- `
            --image "disk_v3.img" --base $base --sectors 131072 --intent fresh-blank `
            --receipt "$nativeReceipts/$base.json"
        if ($LASTEXITCODE -ne 0) { throw "CellosFS provisioning refused; image must not be published" }
    }
    foreach ($base in @(800000, 931072)) {
        & cargo run --quiet --locked --manifest-path "$tools_dir/cellos-fs-provision/Cargo.toml" --target $hostTriple -- `
            --image "disk_v3.img" --base $base --sectors 131072 --intent verify-existing `
            --receipt "$nativeReceipts/$base-final.json"
        if ($LASTEXITCODE -ne 0) { throw "CellosFS final verification refused" }
    }
} finally {
    $env:RUSTFLAGS = $savedRustflags
    $env:CARGO_ENCODED_RUSTFLAGS = $savedEncodedRustflags
}
Write-Host "CellosFS final image receipts: $nativeReceipts"

if ($script:FailedOptional.Count -gt 0) {
    Write-Host ""
    Write-Host "⚠ WARNING: $($script:FailedOptional.Count) optional cell(s) FAILED to build: $($script:FailedOptional -join ', ')" -ForegroundColor Yellow
    Write-Host "  Failed optional cells were omitted; no stale artifact was packaged." -ForegroundColor Yellow
}
Write-Host "Done. disk_v3.img is ready."
Write-Host ""
Write-Host "To run benchmarks: boot QEMU and run '/bin/bench' from the shell."
