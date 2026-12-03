param([string]$Path = "shot.png", [string]$Process = "nvpanel")
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WinCap {
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
  public static readonly IntPtr TOPMOST = new IntPtr(-1);
  public static readonly IntPtr NOTOPMOST = new IntPtr(-2);
  public struct RECT { public int Left, Top, Right, Bottom; }
}
"@
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$p = Get-Process $Process -ErrorAction Stop | Select-Object -First 1
$h = $p.MainWindowHandle

# Other windows (including always-on-top ones) sit over the app on this
# desktop, so pin ours above them for the duration of the capture.
[WinCap]::SetWindowPos($h, [WinCap]::TOPMOST, 0, 0, 0, 0, 0x0003) | Out-Null
Start-Sleep -Milliseconds 400

# DWMWA_EXTENDED_FRAME_BOUNDS = 9: the visible frame, without the drop shadow.
$r = New-Object WinCap+RECT
$ok = [WinCap]::DwmGetWindowAttribute($h, 9, [ref]$r, 16)
if ($ok -ne 0 -or ($r.Right - $r.Left) -le 0) {
    [WinCap]::GetWindowRect($h, [ref]$r) | Out-Null
}

$width = $r.Right - $r.Left
$height = $r.Bottom - $r.Top
$bmp = New-Object System.Drawing.Bitmap($width, $height)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($r.Left, $r.Top, 0, 0, (New-Object System.Drawing.Size($width, $height)))
$bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose()
$bmp.Dispose()

[WinCap]::SetWindowPos($h, [WinCap]::NOTOPMOST, 0, 0, 0, 0, 0x0003) | Out-Null
Write-Output "captured ${width}x${height} at $($r.Left),$($r.Top) -> $Path"
