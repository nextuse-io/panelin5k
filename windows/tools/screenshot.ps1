# SPDX-License-Identifier: GPL-3.0-only
# Saves a PNG of the primary screen (DPI aware) to the path given as the first argument; run it in the interactive
# session (pc.sh run ...). Optional 2nd to 5th arguments crop to x y w h (physical pixels).
param([string]$Out = "$PSScriptRoot\shot.png", [int]$X = -1, [int]$Y = -1, [int]$W = 0, [int]$H = 0)
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public class Dpi { [DllImport("user32.dll")] public static extern bool SetProcessDPIAware(); }'
[Dpi]::SetProcessDPIAware() | Out-Null
$b = [Windows.Forms.Screen]::PrimaryScreen.Bounds
if ($W -gt 0) { $b = New-Object System.Drawing.Rectangle $X, $Y, $W, $H }
$bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($b.Location, [System.Drawing.Point]::Empty, $b.Size)
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)
"saved $Out $($b.Width)x$($b.Height)"
