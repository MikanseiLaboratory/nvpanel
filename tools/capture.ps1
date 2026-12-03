param([string]$Path = "shot.png", [string]$Process = "nvpanel")
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class WinCap {
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  public static readonly IntPtr TOPMOST = new IntPtr(-1);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int attr, out RECT r, int size);
  public struct RECT { public int Left, Top, Right, Bottom; }
}
"@
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$p = Get-Process $Process -ErrorAction Stop | Select-Object -First 1
[WinCap]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 500

# Other windows steal the foreground here, so pin ours on top while capturing.`r`n[WinCap]::SetWindowPos($p.MainWindowHandle, [WinCap]::TOPMOST, 0, 0, 0, 0, 0x0003) | Out-Null`r`nStart-Sleep -Milliseconds 250`r`n`r`n# DWMWA_EXTENDED_FRAME_BOUNDS = 9: the visible frame, without the drop shadow.
$r = New-Object WinCap+RECT
$ok = [WinCap]::DwmGetWindowAttribute($p.MainWindowHandle, 9, [ref]$r, 16)
if ($ok -ne 0 -or ($r.Right - $r.Left) -le 0) {
    [WinCap]::GetWindowRect($p.MainWindowHandle, [ref]$r) | Out-Null
}

$width = $r.Right - $r.Left
$height = $r.Bottom - $r.Top
$bmp = New-Object System.Drawing.Bitmap($width, $height)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($r.Left, $r.Top, 0, 0, (New-Object System.Drawing.Size($width, $height)))
$bmp.Save($Path, [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose()
$bmp.Dispose()
Write-Output "captured ${width}x${height} at $($r.Left),$($r.Top) -> $Path"


