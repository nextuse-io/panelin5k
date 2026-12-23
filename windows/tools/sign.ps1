# SPDX-License-Identifier: GPL-3.0-only
# Signs files with signtool (Authenticode, SHA-256, with a timestamp so the signature outlives the certificate).
# No certificate is kept in the repository: the script takes one from the Windows certificate store (by thumbprint) or
# from a PFX file, both named by environment variables or parameters.
#
#   .\sign.ps1 -Path a.exe, b.dll                 sign these files
#   .\sign.ps1                                    sign the programs of a release build: windows\target\release\*.exe
#   .\sign.ps1 -Path x.exe -Verify:$false         do not run `signtool verify` afterwards
#
# Certificate (one of):
#   P5K_SIGN_THUMBPRINT   SHA-1 thumbprint of a code-signing certificate in Cert:\CurrentUser\My or Cert:\LocalMachine\My
#   P5K_SIGN_PFX          path of a .pfx file, with its password in P5K_SIGN_PFX_PASSWORD
# Timestamp server: P5K_SIGN_TIMESTAMP (default http://timestamp.digicert.com).
#
# The order for a release: sign Panelin5K.exe, Panelin5KService.exe, panelin5k-send.exe (and any DLL), then build the setup
# with them inside (build-setup.ps1 does both with -Sign), then sign Panelin5K-Setup.exe. A driver package is signed through
# Microsoft's attestation process, not with this script (see BUILDING.md).
param(
    [string[]]$Path,
    [string]$Thumbprint = $env:P5K_SIGN_THUMBPRINT,
    [string]$Pfx = $env:P5K_SIGN_PFX,
    [string]$PfxPassword = $env:P5K_SIGN_PFX_PASSWORD,
    [string]$TimestampUrl = $(if ($env:P5K_SIGN_TIMESTAMP) { $env:P5K_SIGN_TIMESTAMP } else { 'http://timestamp.digicert.com' }),
    [bool]$Verify = $true
)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path

if (-not $Path) { $Path = Get-ChildItem (Join-Path $here '..\target\release') -Filter *.exe -File | ForEach-Object FullName }
if (-not $Path) { throw 'nothing to sign: pass -Path, or build a release first (cargo build --release)' }
if (-not $Thumbprint -and -not $Pfx) { throw 'no certificate: set P5K_SIGN_THUMBPRINT (a certificate in the store) or P5K_SIGN_PFX (and P5K_SIGN_PFX_PASSWORD)' }

$kits = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
$signtool = Get-ChildItem $kits -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue | Where-Object { $_.FullName -match '\\x64\\' } | Sort-Object FullName | Select-Object -Last 1
if (-not $signtool) { throw 'signtool.exe not found: install the Windows SDK (winget install Microsoft.WindowsSDK.10.0.26100)' }

$common = @('sign', '/fd', 'SHA256', '/td', 'SHA256', '/tr', $TimestampUrl)
if ($Thumbprint) {
    $common += @('/sha1', $Thumbprint)
    # a machine-store certificate needs /sm
    if (-not (Test-Path "Cert:\CurrentUser\My\$Thumbprint") -and (Test-Path "Cert:\LocalMachine\My\$Thumbprint")) { $common += '/sm' }
} else {
    $common += @('/f', $Pfx)
    if ($PfxPassword) { $common += @('/p', $PfxPassword) }
}

foreach ($f in $Path) {
    if (-not (Test-Path $f)) { throw "no such file: $f" }
    Write-Host "signing $f"
    & $signtool.FullName @common $f
    if ($LASTEXITCODE) { throw "signtool failed for $f (exit $LASTEXITCODE)" }
    if ($Verify) {
        & $signtool.FullName verify /pa $f | Out-Null
        if ($LASTEXITCODE) { Write-Warning "signed, but 'signtool verify /pa' does not trust the chain of $f (normal for a self-made test certificate)" }
    }
}
