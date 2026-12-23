# SPDX-License-Identifier: GPL-3.0-only
# Installs the Panelin5K virtual display driver for DEVELOPMENT: signs the package with a self-made test certificate,
# trusts that certificate and installs the package with pnputil.
#
# THIS CHANGES SYSTEM SECURITY SETTINGS (adds a trusted root and publisher certificate; with -TestSigning also
# turns on Windows test-signing mode, which needs a reboot and shows a watermark). Run it only on a development PC,
# from an elevated PowerShell. Release builds are signed with a real certificate (attestation signing) instead.
#
#   .\install-driver.ps1                 sign + trust + install (Secure Boot off or test signing already on)
#   .\install-driver.ps1 -TestSigning    additionally: bcdedit /set testsigning on (reboot afterwards)
#   .\install-driver.ps1 -Remove         remove the package again
param([string]$Arch = 'x64', [switch]$TestSigning, [switch]$Remove)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$pkg = Join-Path $here "out\$Arch\Panelin5KIdd"
if (-not ((whoami /groups) -match 'S-1-16-12288')) { throw 'run from an elevated PowerShell (high integrity)' }

if ($Remove) {
    # pnputil prints "Published Name: oemNN.inf" on the line above "Original Name: panelin5kidd.inf".
    $found = @(pnputil /enum-drivers | Select-String -Context 1, 0 'Panelin5KIdd.inf')
    if (-not $found) { Write-Host 'driver package not installed'; return }
    foreach ($m in $found) {
        $oem = ($m.Context.PreContext[0] -replace '.*:\s*', '').Trim()
        if ($oem -notmatch '^oem\d+\.inf$') { throw "unexpected pnputil output: $($m.Context.PreContext[0])" }
        pnputil /delete-driver $oem /uninstall /force
    }
    return
}

$kits = 'C:\Program Files (x86)\Windows Kits\10'
$sdk = (Get-ChildItem "$kits\bin" -Directory | Where-Object { $_.Name -like '10.*' } | Sort-Object Name | Select-Object -Last 1).Name
$signtool = "$kits\bin\$sdk\x64\signtool.exe"

$cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object Subject -eq 'CN=Panelin5K Test Driver' | Select-Object -First 1
if (-not $cert) {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=Panelin5K Test Driver' -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(3)
}
$cer = Join-Path $pkg 'Panelin5KTest.cer'
Export-Certificate -Cert $cert -FilePath $cer | Out-Null
Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\Root | Out-Null
Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\TrustedPublisher | Out-Null

& $signtool sign /v /fd SHA256 /sha1 $cert.Thumbprint "$pkg\Panelin5KIdd.dll" "$pkg\panelin5kidd.cat"
if ($LASTEXITCODE) { throw 'signtool failed' }

if ($TestSigning) { bcdedit /set testsigning on; Write-Host 'Test signing is on: reboot before using the driver.' }
pnputil /add-driver "$pkg\Panelin5KIdd.inf" /install

