# build-aarch64-cells.ps1 — Build aarch64 cells and create kernel_fs.img for aarch64
#
# Parallel to build-x86_64-cells.ps1. Builds the bootstrap cells for
# aarch64-unknown-none-softfloat and packages them into
# kernel/src/embedded-aarch64/kernel_fs.img (the VirtIO-virt RAM ramdisk the
# aarch64 kernel loads cells from). Also refreshes the separately-embedded init.
#
# Run from the Cellos root directory.

param(
    [switch]$BoardRpi3,
    [switch]$StorageTest,
    # Opt-in AI lane (Spec 24): path to a GGUF checkpoint. Adds /bin/ai, /bin/ai-test and
    # /bin/ai-model.gguf to the image so a board image can serve inference and self-test it from
    # the shell. Off by default -- a 26 MB checkpoint has no business in every aarch64 image.
    [string]$AiModel = '',
    # Build the AI cells but pack no checkpoint: the board then reads one from `/mnt/sd` (its own
    # FAT partition, i.e. the card's boot volume) instead of carrying it inside the kernel image.
    # A 43.6 MB image panics the RPi3 kernel at compositor setup, while the same cells with the
    # checkpoint on the card boot and serve it (`/mnt/sd/ai-model.gguf`).
    [switch]$AiCells
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$pythonArgs = @()
$python = if ($IsWindows -and (Get-Command py -ErrorAction SilentlyContinue)) {
    $pythonArgs = @('-3')
    'py'
} elseif (Get-Command python3 -ErrorAction SilentlyContinue) {
    'python3'
} elseif (Get-Command python -ErrorAction SilentlyContinue) {
    'python'
} else {
    throw 'Python 3 is required to build the embedded image'
}

# Mirror `cells/services/ai/src/main.rs`'s `ENGINE_LIMIT` (29 MiB with `large-arena`, inside the
# Cell's 32 MiB VA slot): a checkpoint above it cannot be resident, so refuse it here rather than
# shipping an image whose AI service truthfully refuses every request.
$aiModelLimitBytes = 29MB
if ($AiModel -and $AiCells) { throw 'AiModel and AiCells are mutually exclusive' }
if ($AiModel) {
    if (-not (Test-Path -LiteralPath $AiModel)) {
        throw "AiModel not found: $AiModel"
    }
    $aiModelSize = (Get-Item -LiteralPath $AiModel).Length
    if ($aiModelSize -gt $aiModelLimitBytes) {
        throw ("AiModel is {0:N1} MB, above the {1:N0} MB the Cell's arena can hold" -f ($aiModelSize / 1MB), ($aiModelLimitBytes / 1MB))
    }
    Write-Host ("[aarch64] AI lane enabled: {0} ({1:N1} MB)" -f $AiModel, ($aiModelSize / 1MB))
}

$target   = "aarch64-unknown-none-softfloat"
$buildDir = Join-Path 'target' $target 'release'
$rpi3TargetDir = Join-Path 'target' 'rpi3-cells'
$rpi3BuildDir = Join-Path $rpi3TargetDir $target 'release'
$embeddedDir = if ($BoardRpi3) {
    Join-Path 'target' 'rpi3-embedded'
} else {
    Join-Path 'kernel' 'src' 'embedded-aarch64'
}

function Assert-CellBuild([string]$Name, [int]$ExitCode) {
    if ($ExitCode -eq 0) { return }
    if ($BoardRpi3) {
        throw "$Name build failed (exit $ExitCode); refusing to package stale artifacts"
    }
    Write-Warning "$Name build failed (exit $ExitCode)"
}
# pic: kernel/cell self-relocation. +bti,+paca,+pacg: BTI landing pads + PAC
# return-address signing (must match the kernel's aarch64 codegen features).
$rustflags = "-C relocation-model=pic -C target-feature=+bti,+paca,+pacg"

# littlefs /data backend (service-vfs default feature): the littlefs C core is
# cross-compiled with plain clang — no bare-metal gcc needed. clang lacks libc
# headers for *-none targets, so third_party/freestanding-include supplies the
# declarations (implementations come from compiler_builtins + the POSIX shim).
# bindgen needs its OWN --target override: the Rust triple's "softfloat"
# component is not a valid clang triple.
$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..')).ProviderPath
if (-not $env:CC_aarch64_unknown_none_softfloat) {
    $env:CC_aarch64_unknown_none_softfloat = if ($IsLinux) {
        'clang'
    } else {
        'C:\Program Files\LLVM\bin\clang.exe'
    }
}
if (-not $env:CFLAGS_aarch64_unknown_none_softfloat) {
    $freestandingInclude = Join-Path $repoRoot 'third_party' 'freestanding-include'
    $env:CFLAGS_aarch64_unknown_none_softfloat =
        "--target=aarch64-unknown-none-elf -ffreestanding -mgeneral-regs-only -DLFS_NO_INTRINSICS -I$freestandingInclude"
}
if (-not $env:BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_none_softfloat) {
    $env:BINDGEN_EXTRA_CLANG_ARGS_aarch64_unknown_none_softfloat = if ($IsLinux) {
        '--target=aarch64-linux-gnu --sysroot=/usr/aarch64-linux-gnu'
    } else {
        "--target=aarch64-unknown-none-elf -I$repoRoot\third_party\freestanding-include"
    }
}
if (-not $env:LIBCLANG_PATH) {
    $vsLlvm = "C:/Program Files (x86)/Microsoft Visual Studio/2022/BuildTools/VC/Tools/Llvm/x64/bin"
    if (Test-Path "$vsLlvm/libclang.dll") { $env:LIBCLANG_PATH = $vsLlvm }
}

Write-Host "=== Building aarch64 cells (release) ==="
$previousRustflags = $env:RUSTFLAGS
try {
$env:RUSTFLAGS = $rustflags

Write-Host "Building cellbox..."
cargo build --release -p app-cellbox --target $target 2>&1 | Select-Object -Last 8
Assert-CellBuild 'cellbox' $LASTEXITCODE

Write-Host "Building service-vfs (littlefs /data via clang cross-compile)..."
cargo build --release -p service-vfs --target $target 2>&1 | Select-Object -Last 8
Assert-CellBuild 'service-vfs' $LASTEXITCODE

Write-Host "Building service-config..."
cargo build --release -p service-config --target $target 2>&1 | Select-Object -Last 8
Assert-CellBuild 'service-config' $LASTEXITCODE

Write-Host "Building app-sys-tools (ls/cat/echo/ps/kill)..."
cargo build --release -p app-sys-tools --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'app-sys-tools' $LASTEXITCODE

Write-Host "Building service-input (UART EV_ASCII relay consumer)..."
if ($BoardRpi3) {
    $rpi3Input = Join-Path $rpi3BuildDir 'service-input'
    Remove-Item -LiteralPath $rpi3Input -Force -ErrorAction SilentlyContinue
    cargo build --release -p service-input --features board-rpi3 --no-default-features --target $target `
        --target-dir $rpi3TargetDir 2>&1 | Select-Object -Last 5
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $rpi3Input)) {
        throw 'RPi3 service-input build failed; refusing to package a stale artifact'
    }
} else {
    cargo build --release -p service-input --target $target 2>&1 | Select-Object -Last 5
    Assert-CellBuild 'service-input' $LASTEXITCODE
}

Write-Host "Building input-test (aarch64_uart_input_delivery gate)..."
cargo build --release -p input-test --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'input-test' $LASTEXITCODE

if ($StorageTest) {
    if (-not $BoardRpi3) { throw 'StorageTest requires BoardRpi3' }
    Write-Host "Building vfs-test (RPi3 physical storage gate)..."
    cargo build --release -p app-vfs-test --features rpi3-storage-test --target $target `
        --target-dir $rpi3TargetDir 2>&1 | Select-Object -Last 5
    Assert-CellBuild 'app-vfs-test' $LASTEXITCODE
}

Write-Host "Building periph-demo (aarch64_periph_demo_gpio gate)..."
cargo build --release -p periph-demo --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'periph-demo' $LASTEXITCODE

Write-Host "Building sensor-demo (RPi3 BCM BSC/GPIO gate)..."
cargo build --release -p sensor-demo --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'sensor-demo' $LASTEXITCODE

Write-Host "Building spi-demo (RPi3 BCM SPI0 gate)..."
cargo build --release -p spi-demo --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'spi-demo' $LASTEXITCODE

Write-Host "Building driver-virtio-net (VirtIO NIC driver)..."
cargo build --release -p driver-virtio-net --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'driver-virtio-net' $LASTEXITCODE
Write-Host "Building driver-virtio-blk (VirtIO block driver)..."
cargo build --release -p driver-virtio-blk --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'driver-virtio-blk' $LASTEXITCODE
Write-Host "Building service-net (network stack)..."
cargo build --release -p service-net --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'service-net' $LASTEXITCODE

Write-Host "Building service-httpd (Mini-Server Web Cell)..."
cargo build --release -p service-httpd --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'service-httpd' $LASTEXITCODE
Write-Host "Building tier2 test cells..."
cargo build --release -p tier2-smoke --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'tier2-smoke' $LASTEXITCODE
cargo build --release -p tier2-exploit --target $target 2>&1 | Select-Object -Last 5
Assert-CellBuild 'tier2-exploit' $LASTEXITCODE
if ($BoardRpi3) {
    Write-Host "Building DWC2 host and isolated LAN9514 front-end..."
    cargo build --release -p driver-dwc2-usb --bin driver-dwc2-usb --bin driver-lan9514 --target $target 2>&1 | Select-Object -Last 5
    Assert-CellBuild 'driver-dwc2-usb/driver-lan9514' $LASTEXITCODE

    # Browser stack: desktop shell + native Ocel viewer + its Tier 2 JS engine service,
    # plus the engine activator that starts the engine on demand (OCEL_ACTIVATOR).
    # The viewer and engine talk to the compositor over ViSurface IPC, so they are
    # board-agnostic aarch64 cells (no RPi3-specific device model needed).
    Write-Host "Building desktop + ocel + ocel-js + activator (browser stack)..."
    # These are members of the graphical-stack workspace (gui/Cargo.toml).
    cargo build --release --manifest-path gui/Cargo.toml --target-dir target -p desktop -p ocel -p ocel-js -p service-activator --target $target 2>&1 | Select-Object -Last 5
    Assert-CellBuild 'desktop/ocel/ocel-js/service-activator' $LASTEXITCODE
}
if ($AiModel -or $AiCells) {
    # The inference service needs `large-arena` for a checkpoint this side of 8 MiB, and the oracle
    # cell is the same binary the QEMU gates run.
    Write-Host "Building service-ai (Spec 24 inference service, large arena)..."
    cargo build --release -p service-ai --features large-arena --target $target 2>&1 | Select-Object -Last 5
    Assert-CellBuild 'service-ai' $LASTEXITCODE

    Write-Host "Building ai-test (Spec 24 oracle cell)..."
    cargo build --release -p ai-test --target $target 2>&1 | Select-Object -Last 5
    Assert-CellBuild 'ai-test' $LASTEXITCODE

    if (-not $BoardRpi3) {
        # Launches /bin/ai-test from the boot plan (init no longer does); RPi3
        # images never auto-ran the boot test fixtures.
        Write-Host "Building fixture-launcher..."
        cargo build --release -p fixture-launcher --target $target 2>&1 | Select-Object -Last 5
        Assert-CellBuild 'fixture-launcher' $LASTEXITCODE
    }
}

Write-Host "Building app-init..."
if ($BoardRpi3) {
    foreach ($artifact in @('app-init', 'driver-bcm-display', 'service-compositor', 'fb-console')) {
        Remove-Item -LiteralPath (Join-Path $rpi3BuildDir $artifact) -Force -ErrorAction SilentlyContinue
    }
    cargo build --release -p app-init -p driver-bcm-display `
        --features app-init/board-rpi3 --target $target --target-dir $rpi3TargetDir `
        2>&1 | Select-Object -Last 8
    $displayBuildExitCode = $LASTEXITCODE
    # The compositor and fb-console are members of the graphical-stack workspace.
    cargo build --release --manifest-path gui/Cargo.toml -p service-compositor -p fb-console `
        --target $target --target-dir $rpi3TargetDir 2>&1 | Select-Object -Last 8
    if ($LASTEXITCODE -ne 0) { $displayBuildExitCode = $LASTEXITCODE }
    foreach ($artifact in @('app-init', 'driver-bcm-display', 'service-compositor', 'fb-console')) {
        if ($displayBuildExitCode -ne 0 -or -not (Test-Path -LiteralPath (Join-Path $rpi3BuildDir $artifact))) {
            throw "RPi3 $artifact build failed; refusing to package a stale artifact"
        }
    }
} else {
    cargo build --release -p app-init --target $target 2>&1 | Select-Object -Last 5
    Assert-CellBuild 'app-init' $LASTEXITCODE
}
} finally {
    $env:RUSTFLAGS = $previousRustflags
}

$initSrc = if ($BoardRpi3) {
    Join-Path $rpi3BuildDir 'app-init'
} else {
    Join-Path $buildDir 'app-init'
}
# QEMU-virt VirtIO driver cells are NOT packaged for board-rpi3: BCM2837 has no
# VirtIO MMIO window, so /bin/block and /bin/virtio-net can only fault there
# (data abort at 0x0A000000). RPi3 storage is the in-kernel Arasan SDHCI path and
# its NIC is the LAN9514 reached through /bin/dwc2-usb.
$cells = @(
    @{ Bin = "cellbox";      Dst = "/bin/cellbox"       },
    @{ Bin = "service-vfs";    Dst = "/bin/vfs"         },
    @{ Bin = "service-config"; Dst = "/bin/config"      },
    @{ Bin = "service-input";  Dst = "/bin/input"       },
    @{ Bin = "input-test";     Dst = "/bin/input-test"  },
    @{ Bin = "periph-demo";    Dst = "/bin/periph-demo" },
    @{ Bin = "sensor-demo";    Dst = "/bin/sensor-demo" },
    @{ Bin = "spi-demo";       Dst = "/bin/spi-demo"    },
    @{ Bin = "ls";             Dst = "/bin/ls"          },
    @{ Bin = "cat";            Dst = "/bin/cat"         },
    @{ Bin = "echo";           Dst = "/bin/echo"        },
    @{ Bin = "ps";             Dst = "/bin/ps"          },
    @{ Bin = "kill";           Dst = "/bin/kill"        },
    @{ Bin = "shutdown";           Dst = "/bin/shutdown"        },
    @{ Bin = "service-net";    Dst = "/bin/net"         },
    @{ Bin = "service-httpd";  Dst = "/bin/httpd"       },
    @{ Bin = "tier2-smoke";    Dst = "/bin/tier2-smoke"   },
    @{ Bin = "tier2-exploit";  Dst = "/bin/tier2-exploit" }
)
if (-not $BoardRpi3) {
    $cells += @(
        @{ Bin = "driver-virtio-net"; Dst = "/bin/virtio-net" },
        @{ Bin = "driver-virtio-blk"; Dst = "/bin/block"         }
    )
}
if ($BoardRpi3) {
    $cells += @(
        @{ Bin = "driver-dwc2-usb";    Dst = "/bin/dwc2-usb"    },
        @{ Bin = "driver-lan9514";     Dst = "/bin/lan9514"     },
        @{ Bin = "driver-bcm-display"; Dst = "/bin/bcm-display" },
        @{ Bin = "service-compositor"; Dst = "/bin/compositor"  },
        @{ Bin = "fb-console";          Dst = "/bin/fb-console"  },
        @{ Bin = "desktop";             Dst = "/bin/desktop"     },
        @{ Bin = "ocel";                Dst = "/bin/ocel"        },
        @{ Bin = "ocel-js";             Dst = "/bin/ocel-js"     },
        @{ Bin = "service-activator";   Dst = "/bin/activator"   }
    )
}
if ($StorageTest) {
    $cells += @(@{ Bin = "vfs-test"; Dst = "/bin/vfs-test" })
}
if ($AiModel -or $AiCells) {
    $cells += @(
        @{ Bin = "service-ai"; Dst = "/bin/ai"      },
        @{ Bin = "ai-test";    Dst = "/bin/ai-test" }
    )
    if (-not $BoardRpi3) {
        $cells += @(@{ Bin = "fixture-launcher"; Dst = "/bin/fixture-launcher" })
    }
}

# Sign cell binaries with Ed25519 dev key (F1/F5 policy check)
$objcopyBin = if ($env:OBJCOPY) {
    $env:OBJCOPY
} elseif (Get-Command aarch64-linux-gnu-objcopy -ErrorAction SilentlyContinue) {
    "aarch64-linux-gnu-objcopy"
} elseif (Get-Command llvm-objcopy -ErrorAction SilentlyContinue) {
    "llvm-objcopy"
} else {
    "objcopy"
}

$cellsToSign = @()
foreach ($c in $cells) {
    $src = if ($BoardRpi3 -and $c.Bin -in @('service-input', 'driver-bcm-display', 'service-compositor', 'fb-console', 'vfs-test')) {
        Join-Path $rpi3BuildDir $c.Bin
    } else {
        Join-Path $buildDir $c.Bin
    }
    if (Test-Path $src) {
        $cellsToSign += $src
    }
}
if (Test-Path $initSrc) {
    $cellsToSign += $initSrc
}

if ($cellsToSign.Count -gt 0) {
    Write-Host "Signing AArch64 cell binaries ($($cellsToSign.Count) cells)..."
    & $python (Join-Path 'scripts' 'cellos-sign') --objcopy $objcopyBin --sign @cellsToSign
    if ($LASTEXITCODE -ne 0) {
        throw "cellos-sign failed on AArch64 cells"
    }
}

# Refresh the separately-embedded init ELF after signing
if (Test-Path $initSrc) {
    New-Item -ItemType Directory -Path $embeddedDir -Force | Out-Null
    Copy-Item $initSrc (Join-Path $embeddedDir 'init') -Force
    Write-Host "  Refreshed $embeddedDir\init"
}

$imagePath = Join-Path $embeddedDir 'kernel_fs.img'
$imgArgs = @($imagePath)
$found   = @()
foreach ($c in $cells) {
    $src = if ($BoardRpi3 -and $c.Bin -in @('service-input', 'driver-bcm-display', 'service-compositor', 'fb-console', 'vfs-test')) {
        Join-Path $rpi3BuildDir $c.Bin
    } else {
        Join-Path $buildDir $c.Bin
    }
    if (Test-Path $src) {
        $kb = [Math]::Round((Get-Item $src).Length / 1KB, 0)
        Write-Host "  Found: $($c.Bin) (${kb} KB) -> $($c.Dst)"
        # mkfat32.py takes space-separated <src> <dst> pairs, NOT src:dst.
        $imgArgs += @($src, $c.Dst)
        $found += $c.Bin
    } else {
        Write-Warning "  Not found: $src (will be absent from kernel_fs.img)"
    }
}

if ($AiModel -or $AiCells) {
    $aiRequired = @('service-ai', 'ai-test')
    if (-not $BoardRpi3) { $aiRequired += 'fixture-launcher' }
    foreach ($required in $aiRequired) {
        if ($required -notin $found) {
            throw "AI lane requested but $required is missing from the image inputs"
        }
    }
}
if ($AiModel) {
    # The checkpoint is data, not a built artifact, so it is added straight from its path.
    $imgArgs += @($AiModel, "/bin/ai-model.gguf")
}
if ($AiCells) {
    Write-Host '  AI cells packed without a checkpoint: the service will read /mnt/sd/ai-model.gguf'
}

foreach ($required in @('cellbox', 'service-vfs', 'service-config', 'service-input', 'periph-demo', 'sensor-demo', 'spi-demo')) {
    if ($required -notin $found) {
        throw "Required aarch64 cell missing from image inputs: $required"
    }
}
if ($BoardRpi3) {
    foreach ($required in @('driver-bcm-display', 'service-compositor', 'fb-console')) {
        if ($required -notin $found) {
            throw "Required RPi3 display cell missing from image inputs: $required"
        }
    }
}

# Signed operator policy. Without /POLICY.BIN the kernel takes the `Absent` branch,
# which is dev-permissive: the whole policy layer runs and changes nothing, and no
# test can tell the difference. sign-policy.py round-trip-decodes the blob before
# writing, so an entry outside the kernel's domain masks fails here rather than
# becoming PolicyState::Invalid → DenyAll on a booted device.
#
# The blob is signed with the DEV fleet key and only verifies while the kernel carries
# the default `dev-policy-key` feature.
# Repo-relative, not $env:TEMP — that variable is unset on Linux runners, where the
# path collapses to the filesystem root and the write is denied. Forward slashes so the
# same string works under PowerShell on both platforms.
$policyTmp = "target/ViCell_aarch64_POLICY.BIN"
New-Item -ItemType Directory -Force (Split-Path $policyTmp) | Out-Null
& $python @pythonArgs (Join-Path 'scripts' 'sign-policy.py') --out $policyTmp
if ($LASTEXITCODE -ne 0 -or -not (Test-Path $policyTmp)) {
    Write-Error "sign-policy.py failed — need 'pip install cryptography'."
    exit 1
}
# Root-level, 8.3-uppercase: kernel/src/policy.rs reads exactly /POLICY.BIN.
$imgArgs += @($policyTmp, "/POLICY.BIN")

Write-Host ""
Write-Host "=== Creating aarch64 kernel_fs.img ==="
# Cellbox opens its serial session through INPUT, so every image selects it.
$configFeatures = if ($BoardRpi3) { 'input,board-rpi3' } else { 'input' }
& $python @pythonArgs (Join-Path 'tools' 'mkfat32.py') "--config-features=$configFeatures" `
    --config-output-dir "$embeddedDir/boot-config" @imgArgs
if ($LASTEXITCODE -ne 0) {
    Write-Error "mkfat32.py failed (exit $LASTEXITCODE)"
    exit 1
}
Remove-Item $policyTmp -Force -ErrorAction SilentlyContinue
# Assert the layout instead of trusting the exit code: mkfat32 exits 0 for images
# whose destination paths were mangled, and a missing /POLICY.BIN degrades silently.
$layout = & $python @pythonArgs (Join-Path 'tools' 'inspect_fat.py') $imagePath 2>&1
$requiredMarkers = @('SFN POLICY.BIN', "LFN 'vfs'", "LFN 'input'", "LFN 'periph-demo'", "LFN 'sensor-demo'", "LFN 'spi-demo'")
if ($BoardRpi3) {
    $requiredMarkers += @("LFN 'bcm-display'", "LFN 'compositor'", "LFN 'fb-console'")
}
if ($StorageTest) {
    $requiredMarkers += @("LFN 'vfs-test'")
}
foreach ($requiredMarker in $requiredMarkers) {
    if (($layout | Select-String -Quiet -SimpleMatch $requiredMarker) -eq $false) {
        Write-Error "aarch64 kernel_fs.img missing required entry: $requiredMarker"
        $layout | Write-Host
        exit 1
    }
}
$kb = [Math]::Round((Get-Item $imagePath).Length / 1KB, 0)
Write-Host "  kernel_fs.img created: ${kb} KB"

Write-Host ""
Write-Host "Done. Rebuild the aarch64 kernel to embed the new cells:"
Write-Host "  `$env:RUSTFLAGS = '-C relocation-model=pic -C target-feature=+bti,+paca,+pacg'"
if ($BoardRpi3) {
    Write-Host "  `$env:EMBEDDED_OVERRIDE = 'target/rpi3-embedded'"
    Write-Host "  cargo build --release -p cellos-kernel --features board-rpi3 --target aarch64-unknown-none-softfloat"
    Write-Host "  `$env:EMBEDDED_OVERRIDE = `$null"
} else {
    Write-Host "  cargo build --release -p cellos-kernel --target aarch64-unknown-none-softfloat"
}
Write-Host "  `$env:RUSTFLAGS = `$null"
Write-Host "  .\run-arm-virt.ps1   (or the aarch64-boot integration suite)"
