param(
    [switch]$BuildOnly,
    [switch]$NoBuild,
    [switch]$Uefi,
    [string]$Memory = "256M",
    [string]$SerialLog = "",
    [string]$QemuPath = "C:\Program Files\qemu\qemu-system-x86_64.exe"
)

$ErrorActionPreference = "Stop"

$RepoRoot = Split-Path -Parent $PSScriptRoot
$KernelDir = Join-Path $RepoRoot "kernel"
$BootBuilderDir = Join-Path $RepoRoot "system\boot"
$IsoDir = Join-Path $RepoRoot "deploy\iso"
$KernelBin = Join-Path $KernelDir "target\x86_64-unknown-none\release\cognyx-kernel"
$BiosImg = Join-Path $IsoDir "cognyx-os-bios.img"
$UefiImg = Join-Path $IsoDir "cognyx-os-uefi.img"
$DataImg = Join-Path $IsoDir "cognyx-data.img"

New-Item -ItemType Directory -Force -Path $IsoDir | Out-Null

# Ensure 4 MiB persistent data disk image exists for CognyxFS (/home)
if (-not (Test-Path $DataImg)) {
    Write-Host "[DISK] Creating 4 MiB persistent data disk image: $DataImg" -ForegroundColor Cyan
    $fs = [System.IO.File]::Create($DataImg)
    $fs.SetLength(4 * 1024 * 1024)
    $fs.Close()
}

if (-not $NoBuild) {
    Write-Host "[1/2] Building Cognyx OS v0.4.0 bare-metal kernel (x86_64-unknown-none)..." -ForegroundColor Cyan
    Push-Location $KernelDir
    try {
        cargo build --release
        if ($LASTEXITCODE -ne 0) { throw "Kernel build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }

    Write-Host "[2/2] Building BIOS and UEFI bootable disk images..." -ForegroundColor Cyan
    Push-Location $BootBuilderDir
    try {
        cargo run --release -- $KernelBin $IsoDir
        if ($LASTEXITCODE -ne 0) { throw "Boot image build failed with exit code $LASTEXITCODE" }
    } finally {
        Pop-Location
    }
}

if ($BuildOnly) {
    Write-Host "Build complete:" -ForegroundColor Green
    Write-Host "  BIOS image : $BiosImg"
    Write-Host "  UEFI image : $UefiImg"
    Write-Host "  Data disk  : $DataImg"
    exit 0
}

if (-not (Test-Path $QemuPath)) {
    throw "QEMU not found at '$QemuPath'. Pass -QemuPath to specify its location."
}

$QemuArgs = @("-m", $Memory)

if ($Uefi) {
    $Ovmf = Join-Path (Split-Path $QemuPath) "share\edk2-x86_64-code.fd"
    if (-not (Test-Path $Ovmf)) {
        throw "UEFI firmware not found at '$Ovmf'."
    }
    $QemuArgs += @("-drive", "if=pflash,format=raw,readonly=on,file=$Ovmf")
    $QemuArgs += @("-drive", "format=raw,file=$UefiImg,index=0,media=disk")
} else {
    $QemuArgs += @("-drive", "format=raw,file=$BiosImg,index=0,media=disk")
}

# Attach Intel 82540EM (e1000) NIC with QEMU user-mode networking (10.0.2.15/24, gw 10.0.2.2)
$QemuArgs += @("-netdev", "user,id=net0", "-device", "e1000,netdev=net0")

# Attach persistent CognyxFS data disk on Primary Slave (ATA0 Slave, index=1)
$QemuArgs += @("-drive", "format=raw,file=$DataImg,index=1,media=disk")

if ($SerialLog -ne "") {
    $QemuArgs += @("-serial", "file:$SerialLog")
} else {
    $QemuArgs += @("-serial", "stdio")
}

$ModeLabel = if ($Uefi) { "UEFI" } else { "BIOS" }
Write-Host "Launching Cognyx OS v0.4.0 in QEMU ($ModeLabel, RAM=$Memory, DataDisk=cognyx-data.img)..." -ForegroundColor Green
& $QemuPath @QemuArgs
