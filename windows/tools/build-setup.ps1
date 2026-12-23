# SPDX-License-Identifier: GPL-3.0-only
# Builds Panelin5K-Setup.exe: a release build of the app, the display service and the command-line sender, the files
# collected in one folder (the "payload", together with the driver package when there is one), and the setup with that
# folder embedded.
#
#   .\build-setup.ps1                               build everything, version = the crate version
#   .\build-setup.ps1 -Version 0.2.0                the product version (app, update check and setup all say 0.2.0)
#   .\build-setup.ps1 -DriverDir D:\pkg             the driver package (Panelin5KIdd.inf, .dll, .cat); default: windows\driver\out\x64\Panelin5KIdd
#   .\build-setup.ps1 -VddDir D:\vdd           also carry the Virtual Display Driver (MttVDD.inf, .dll, .cat and its LICENSE, from
#                                               https://github.com/VirtualDrivers/Virtual-Display-Driver), set up when our driver is not
#   .\build-setup.ps1 -Sign                         sign the programs before they go in, and the setup afterwards (tools\sign.ps1: P5K_SIGN_* variables)
#
# Output: windows\target\release\Panelin5K-Setup.exe (the payload folder is windows\target\setup-payload).
param(
    [string]$Version = '',
    [string]$DriverDir = '',
    [string]$VddDir = '',
    [switch]$Sign
)
$ErrorActionPreference = 'Stop'
function Invoke-Cargo {
    # cargo prints progress on stderr: do not let PowerShell treat that as an error
    $old = $ErrorActionPreference; $ErrorActionPreference = 'Continue'
    & cargo @args
    $code = $LASTEXITCODE; $ErrorActionPreference = $old
    if ($code) { throw "cargo $($args -join ' ') failed (exit $code)" }
}
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$ws = (Resolve-Path (Join-Path $here '..')).Path
$rel = Join-Path $ws 'target\release'
$payload = Join-Path $ws 'target\setup-payload'

if ($Version) { $env:P5K_VERSION = $Version }
Push-Location $ws
try {
    Remove-Item Env:P5K_PAYLOAD_DIR -ErrorAction SilentlyContinue
    Invoke-Cargo build --release --locked -p panelin5k-app -p panelin5k-service -p panelin5k-windows

    Remove-Item $payload -Recurse -Force -ErrorAction SilentlyContinue
    New-Item -ItemType Directory -Force $payload | Out-Null
    foreach ($n in 'Panelin5K.exe', 'Panelin5KService.exe', 'panelin5k-send.exe') { Copy-Item (Join-Path $rel $n) $payload }
    if ($Sign) { & (Join-Path $here 'sign.ps1') -Path (Get-ChildItem $payload -Filter *.exe | ForEach-Object FullName) }

    if (-not $DriverDir) { $DriverDir = Join-Path $ws 'driver\out\x64\Panelin5KIdd' }
    $pkg = 'Panelin5KIdd.inf', 'Panelin5KIdd.dll', 'panelin5kidd.cat'
    if ((Test-Path $DriverDir) -and (Test-Path (Join-Path $DriverDir 'Panelin5KIdd.inf'))) {
        New-Item -ItemType Directory -Force (Join-Path $payload 'driver') | Out-Null
        foreach ($n in $pkg) { Copy-Item (Join-Path $DriverDir $n) (Join-Path $payload 'driver') }
        Write-Host "driver package from $DriverDir"
    } else {
        Write-Warning "no driver package in $DriverDir (build it with driver\build-driver.ps1): the setup will install without the virtual display driver"
    }

    if ($VddDir) {
        New-Item -ItemType Directory -Force (Join-Path $payload 'vdd'), (Join-Path $payload 'licenses') | Out-Null
        foreach ($n in 'MttVDD.inf', 'MttVDD.dll', 'MttVDD.cat') { Copy-Item (Join-Path $VddDir $n) (Join-Path $payload 'vdd') }
        Copy-Item (Join-Path $VddDir 'LICENSE') (Join-Path $payload 'licenses\VirtualDisplayDriver-LICENSE.txt')
    }

    $env:P5K_PAYLOAD_DIR = $payload
    Invoke-Cargo build --release --locked -p panelin5k-setup
    $setup = Join-Path $rel 'Panelin5K-Setup.exe'
    if ($Sign) { & (Join-Path $here 'sign.ps1') -Path $setup }
    Write-Host "built $setup ($([math]::Round((Get-Item $setup).Length / 1MB, 1)) MB)"
} finally {
    Remove-Item Env:P5K_PAYLOAD_DIR -ErrorAction SilentlyContinue
    Pop-Location
}
