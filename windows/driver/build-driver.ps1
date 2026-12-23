# SPDX-License-Identifier: GPL-3.0-only
# Builds the Panelin5K indirect display driver without the Visual Studio WDK integration: plain cl + link
# against the WDK headers/libs. Output: driver\out\<arch>\Panelin5KIdd\{Panelin5KIdd.dll,Panelin5KIdd.inf,.cat}
#
#   .\build-driver.ps1                 build x64 (unsigned package, catalog generated)
#   .\build-driver.ps1 -Test           also run the EDID unit test (needs no WDK)
#   .\build-driver.ps1 -Arch arm64     build for Windows on ARM
#
# Signing and installing are separate steps (install-driver.ps1): they change system security settings.
param(
    [ValidateSet('x64', 'arm64')][string]$Arch = 'x64',
    [string]$UmdfVersion = '2.31',     # oldest UMDF that still runs on every supported Windows 11
    [string]$IddCxVersion = '1.4',
    [switch]$Test
)
$ErrorActionPreference = 'Stop'
$here = Split-Path -Parent $MyInvocation.MyCommand.Path
$src = Join-Path $here 'idd'
$out = Join-Path $here "out\$Arch\Panelin5KIdd"
New-Item -ItemType Directory -Force $out | Out-Null

$kits = 'C:\Program Files (x86)\Windows Kits\10'
$sdk = (Get-ChildItem "$kits\Include" -Directory | Where-Object { Test-Path "$($_.FullName)\um\iddcx" } | Sort-Object Name | Select-Object -Last 1).Name
if (-not $sdk) { throw 'WDK (with IddCx) not found: winget install Microsoft.WindowsWDK.10.0.26100' }

$vcvars = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -property installationPath
$vcvarsall = Join-Path $vcvars 'VC\Auxiliary\Build\vcvarsall.bat'
$hostArch = if ($Arch -eq 'arm64') { 'x64_arm64' } else { 'x64' }

if ($Test) {
    cmd /c "`"$vcvarsall`" x64 >nul 2>nul && cd /d `"$src`" && cl /nologo /EHsc /W4 edid_test.cpp /Fe:`"$out\edid_test.exe`" /Fo:`"$out\\`" && `"$out\edid_test.exe`""
    if ($LASTEXITCODE) { throw 'edid test failed' }
}

$umdfMajor, $umdfMinor = $UmdfVersion.Split('.')
$iddMajor, $iddMinor = $IddCxVersion.Split('.')
$inc = @(
    "$kits\Include\$sdk\um", "$kits\Include\$sdk\shared", "$kits\Include\$sdk\ucrt",
    "$kits\Include\wdf\umdf\$UmdfVersion", "$kits\Include\$sdk\um\iddcx\$IddCxVersion"
) | ForEach-Object { "/I`"$_`"" }
$lib = @(
    "$kits\Lib\wdf\umdf\$Arch\$UmdfVersion", "$kits\Lib\$sdk\um\$Arch\iddcx\$IddCxVersion",
    "$kits\Lib\$sdk\um\$Arch", "$kits\Lib\$sdk\ucrt\$Arch"
) | ForEach-Object { "/LIBPATH:`"$_`"" }

$defs = "/DUMDF_VERSION_MAJOR=$umdfMajor /DUMDF_VERSION_MINOR=$umdfMinor /DIDDCX_VERSION_MAJOR=$iddMajor /DIDDCX_VERSION_MINOR=$iddMinor /D_WINDLL /DUNICODE /D_UNICODE /DWIN32_LEAN_AND_MEAN"
$cl = "cl /nologo /c /EHsc /W4 /WX- /O2 /MT /Zi /GS /guard:cf /std:c++17 /permissive- $defs $($inc -join ' ') Driver.cpp /Fo:`"$out\Driver.obj`" /Fd:`"$out\Driver.pdb`""
# No /ENTRY: the DLL keeps the CRT entry (_DllMainCRTStartup -> DllMain) so the static CRT and globals get initialised.
# The UMDF host finds FxDriverEntryUm by name: WdfDriverStubUm.lib exports it (/EXPORT directive), /INCLUDE pulls it in.
# (With /ENTRY:FxDriverEntryUm the loader called it as DllMain and WUDFHost failed fast, 0xc0000409, on every start.)
# /INCREMENTAL:NO: incremental linking pads the .kmdfclassbind$a/$b/$z pieces, and the stub's FxStubBindClasses then
# finds garbage between __KMDF_CLASS_BIND_START and _END and fails with STATUS_INVALID_PARAMETER (IddCx never binds).
$link = "link /nologo /DLL /INCREMENTAL:NO /MAP:`"$out\Panelin5KIdd.map`" /INCLUDE:FxDriverEntryUm /SUBSYSTEM:WINDOWS /OUT:`"$out\Panelin5KIdd.dll`" /PDB:`"$out\Panelin5KIdd.pdb`" /DEBUG /GUARD:CF /DYNAMICBASE /NXCOMPAT /DEF:Panelin5KIdd.def $($lib -join ' ') `"$out\Driver.obj`" iddcxstub.lib WdfDriverStubUm.lib avrt.lib d3d11.lib dxgi.lib ole32.lib advapi32.lib kernel32.lib libvcruntime.lib libucrt.lib ntdll.lib"
cmd /c "`"$vcvarsall`" $hostArch >nul 2>nul && cd /d `"$src`" && $cl && $link"
if ($LASTEXITCODE) { throw 'driver build failed' }

# Package: INF with architecture and version stamped, then a catalog.
Copy-Item "$src\Panelin5KIdd.inf" "$out\Panelin5KIdd.inf" -Force
$arch2 = if ($Arch -eq 'arm64') { 'arm64' } else { 'amd64' }
& "$kits\bin\$sdk\x64\stampinf.exe" -f "$out\Panelin5KIdd.inf" -a $arch2 -u "$UmdfVersion.0" -d '*' -v '*' | Out-Null
if ($LASTEXITCODE) { throw 'stampinf failed' }
$osTag = if ($Arch -eq 'arm64') { '10_CO_ARM64' } else { '10_X64' }
& "$kits\bin\$sdk\x86\Inf2Cat.exe" "/driver:$out" "/os:$osTag" /uselocaltime | Out-Null
if ($LASTEXITCODE) { Write-Warning 'Inf2Cat failed (catalog missing: the package can not be signed yet)' }
Write-Host "built: $out"




