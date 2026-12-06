# Builds Hayate-Setup-<version>.exe. Run from anywhere:  powershell -ExecutionPolicy Bypass -File installer\build.ps1
# Needs: Rust (MSVC), Inno Setup 6 (winget install JRSoftware.InnoSetup). Downloads the two prerequisites once.
param([string]$Version = "1.0.0")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$redist = Join-Path $PSScriptRoot "redist"
New-Item $redist -ItemType Directory -Force | Out-Null

Write-Host "== building host"
Push-Location "$root\server"; cargo build --release; if ($LASTEXITCODE) { throw "server build failed" }; Pop-Location
Push-Location "$root\ui";     cargo build --release; if ($LASTEXITCODE) { throw "ui build failed" };     Pop-Location

$vc = Join-Path $redist "vc_redist.x64.exe"
if (-not (Test-Path $vc)) {
    Write-Host "== downloading Visual C++ Redistributable"
    Invoke-WebRequest "https://aka.ms/vs/17/release/vc_redist.x64.exe" -OutFile $vc
}
$vg = Join-Path $redist "ViGEmBus_1.22.0_x64_x86_arm64.exe"
if (-not (Test-Path $vg)) {
    Write-Host "== downloading ViGEmBus 1.22.0"
    Invoke-WebRequest "https://github.com/nefarius/ViGEmBus/releases/download/v1.22.0/ViGEmBus_1.22.0_x64_x86_arm64.exe" -OutFile $vg
}
foreach ($f in $vc, $vg) {   # both are signed by their publishers: refuse anything else
    $sig = Get-AuthenticodeSignature $f
    if ($sig.Status -ne "Valid") { throw "$f has no valid signature ($($sig.Status)); delete it and run again" }
    Write-Host ("   {0}: signed by {1}" -f (Split-Path $f -Leaf), $sig.SignerCertificate.Subject)
}

$iscc = @("$env:ProgramFiles(x86)\Inno Setup 6\ISCC.exe", "$env:ProgramFiles\Inno Setup 6\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $iscc) { throw "Inno Setup 6 not found: winget install JRSoftware.InnoSetup" }
Write-Host "== compiling installer"
& $iscc "/DVersion=$Version" "$PSScriptRoot\hayate.iss"; if ($LASTEXITCODE) { throw "ISCC failed" }
Write-Host "`nDone: installer\Output\Hayate-Setup-$Version.exe"
