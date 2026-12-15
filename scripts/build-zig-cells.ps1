# build-zig-cells.ps1 — Build all Zig cells for Cellos.
#
# Discovers Zig cells in cells/tests/ and builds each one. Outputs
# "cell:<name>=<elf-path>" lines on stdout for gen_disk.ps1 to consume.
#
# Usage (called from gen_disk.ps1):
#   $zig_output = & pwsh scripts/build-zig-cells.ps1
#
# Direct use:
#   pwsh scripts/build-zig-cells.ps1 [-Arch riscv64|aarch64] [-Optimize ReleaseSmall]

param(
    [string]$Arch     = "riscv64",
    [string]$Optimize = "ReleaseSmall"
)

$RepoRoot = Split-Path -Parent $PSScriptRoot

# Guard: Zig cells are opt-in. cellos-sign's tier gate refuses them (a Tier-1
# binary that is no `cells/` Cargo crate cannot be attributed), so building them
# whenever zig happened to be in PATH made gen_disk.ps1 fail as a whole.
if ($env:CELLOS_ZIG_CELLS -ne "1") {
    Write-Host "Skipping Zig cells (set CELLOS_ZIG_CELLS=1 to build them; cellos-sign does not attribute them yet)."
    exit 0
}
if (-not (Get-Command zig -ErrorAction SilentlyContinue)) {
    Write-Host "Skipping Zig cells (zig not in PATH — install Zig 0.13+ to enable Tier 1b Zig)."
    exit 0
}

$zigVersion = (zig version 2>&1)
Write-Host "Zig: $zigVersion"

# Canonical list of Zig cells (add new cells here).
$cells = @(
    (Join-Path "cells" "tests" "zig-hello"),
    (Join-Path "cells" "tests" "zig-mlibc-smoke")
)

$target = "${Arch}-freestanding-none"
# Level B links the prebuilt mlibc (build.zig: third_party/mlibc/build[-aarch64]).
$mlibcDir = if ($Arch -eq "aarch64") { "build-aarch64" } else { "build" }
$mlibcLib = Join-Path $RepoRoot "third_party" "mlibc" $mlibcDir "libc.a"

foreach ($cell in $cells) {
    $cellPath = Join-Path $RepoRoot $cell
    if (-not (Test-Path (Join-Path $cellPath "build.zig"))) { continue }

    $name = Split-Path $cellPath -Leaf
    if ($name -eq "zig-mlibc-smoke" -and -not (Test-Path $mlibcLib)) {
        Write-Host "Skipping Zig cell ${name}: no prebuilt mlibc at $mlibcLib."
        continue
    }
    Write-Host "Building Zig cell: $name (target=$target, optimize=$Optimize)..."

    Push-Location $cellPath
    zig build "-Dtarget=$target" "-Doptimize=$Optimize" 2>&1 | Select-Object -Last 5
    $buildOk = ($LASTEXITCODE -eq 0)
    Pop-Location

    if ($buildOk) {
        $elf = Join-Path $cellPath "zig-out" "bin" $name
        if (Test-Path $elf) {
            Write-Output "cell:$name=$elf"
        } else {
            Write-Warning "Zig cell ${name}: build succeeded but ELF not found at $elf"
        }
    } else {
        Write-Warning "Zig cell ${name}: build failed (see output above)."
    }
}
