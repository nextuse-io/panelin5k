# SPDX-License-Identifier: GPL-3.0-only
# Driver diagnosis for DEVELOPMENT. Run from an elevated PowerShell:
#
#   powershell -ExecutionPolicy Bypass -File .\collect-crash.ps1            reinstall the driver, then test
#   powershell -ExecutionPolicy Bypass -File .\collect-crash.ps1 -NoInstall test the installed driver
#
# Steps: (re)install the built driver (install-driver.ps1), remove the old device node (resets Windows' restart
# limit after crashes), give the driver host's account (LOCAL SERVICE) a log folder C:\ProgramData\Panelin5K, turn
# on the UMDF event log and WER crash dumps for WUDFHost.exe, run the virtual display test, turn the dumps off again
# and collect everything into out\dumps: idd.log (the driver's own step log), events.txt (PnP and UMDF events),
# analysis.txt (debugger analysis, only if WUDFHost crashed).
param([int]$Secs = 20, [switch]$NoInstall)
$ErrorActionPreference = 'Stop'
if (-not ((whoami /groups) -match 'S-1-16-12288')) { throw 'run from an elevated PowerShell (high integrity)' }
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$dumps = Join-Path $here 'out\dumps'
New-Item -ItemType Directory -Force $dumps | Out-Null
Get-ChildItem $dumps -File | Remove-Item -Force

if (-not $NoInstall) { & (Join-Path $here 'install-driver.ps1') }
pnputil /remove-device 'SWD\PANELIN5K\PANELIN5K-TEST' | Out-Null

$logDir = 'C:\ProgramData\Panelin5K'
New-Item -ItemType Directory -Force $logDir | Out-Null
icacls $logDir /grant '*S-1-5-19:(OI)(CI)M' | Out-Null   # LOCAL SERVICE: the account WUDFHost runs as
Remove-Item -Force "$logDir\idd.log" -ErrorAction SilentlyContinue

wevtutil sl Microsoft-Windows-DriverFrameworks-UserMode/Operational /e:true
$started = Get-Date
$key = 'HKLM:\SOFTWARE\Microsoft\Windows\Windows Error Reporting\LocalDumps\WUDFHost.exe'
New-Item -Force $key | Out-Null
New-ItemProperty -Force $key -Name DumpFolder -Value $dumps -PropertyType ExpandString | Out-Null
New-ItemProperty -Force $key -Name DumpType -Value 2 -PropertyType DWord | Out-Null   # full dump
New-ItemProperty -Force $key -Name DumpCount -Value 3 -PropertyType DWord | Out-Null
try {
    & (Join-Path $here '..\core\target\release\panelin5k-send.exe') --virtual-display --secs $Secs
} finally {
    Remove-Item -Recurse -Force $key
}
Start-Sleep -Seconds 3   # WER writes dumps asynchronously

if (Test-Path "$logDir\idd.log") { Copy-Item "$logDir\idd.log" $dumps } else { 'driver wrote no log (DLL never loaded?)' | Out-File "$dumps\idd.log" }
$ev = @()
$ev += Get-WinEvent -FilterHashtable @{ LogName = 'Microsoft-Windows-Kernel-PnP/Configuration'; StartTime = $started } -ErrorAction SilentlyContinue | Where-Object Message -match 'PANELIN5K'
$ev += Get-WinEvent -FilterHashtable @{ LogName = 'Microsoft-Windows-DriverFrameworks-UserMode/Operational'; StartTime = $started } -ErrorAction SilentlyContinue
$ev += Get-WinEvent -FilterHashtable @{ LogName = 'Application'; StartTime = $started } -ErrorAction SilentlyContinue | Where-Object Message -match 'WUDFHost'
$ev | Sort-Object TimeCreated | Format-List TimeCreated, ProviderName, Id, Message | Out-File "$dumps\events.txt" -Encoding utf8 -Width 200
wevtutil sl Microsoft-Windows-DriverFrameworks-UserMode/Operational /e:false

$dmp = Get-ChildItem $dumps -Filter *.dmp | Sort-Object LastWriteTime | Select-Object -Last 1
if ($dmp) {
    $cdb = 'C:\Program Files (x86)\Windows Kits\10\Debuggers\x64\cdb.exe'
    $sym = "$here\out\x64\Panelin5KIdd;srv*$env:LOCALAPPDATA\p5k-symcache*https://msdl.microsoft.com/download/symbols"
    Write-Host "WUDFHost crashed; analysing $($dmp.Name) (downloads Windows symbols the first time, can take a few minutes)..."
    & $cdb -z $dmp.FullName -y $sym -c '.ecxr; kn 40; lm; !analyze -v; q' | Out-File "$dumps\analysis.txt" -Encoding utf8
}
Write-Host "done: results in $dumps"
