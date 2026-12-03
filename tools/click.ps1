param(
    [int]$DX = 0,
    [int]$DY = 0,
    [int]$X = -1,
    [int]$Y = -1,
    [string]$Process = "nvpanel"
)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Clicker2 {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int s);
  public struct RECT { public int Left, Top, Right, Bottom; }
  public static void Click(int x, int y) {
    SetCursorPos(x, y);
    System.Threading.Thread.Sleep(60);
    mouse_event(0x0002, 0, 0, 0, IntPtr.Zero);
    mouse_event(0x0004, 0, 0, 0, IntPtr.Zero);
  }
  public static RECT Bounds(IntPtr h) { RECT r; if (DwmGetWindowAttribute(h, 9, out r, 16) != 0) GetWindowRect(h, out r); return r; }
}
"@
$p = Get-Process $Process -ErrorAction Stop | Select-Object -First 1
# Raise the window first so the click cannot land on whatever was on top.
[Clicker2]::ShowWindow($p.MainWindowHandle, 6) | Out-Null
Start-Sleep -Milliseconds 150
[Clicker2]::ShowWindow($p.MainWindowHandle, 9) | Out-Null
[Clicker2]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 500

if ($X -ge 0 -and $Y -ge 0) {
    [Clicker2]::Click($X, $Y)
    Write-Output "clicked absolute $X,$Y"
} else {
    $r = [Clicker2]::Bounds($p.MainWindowHandle)
    $x = $r.Left + $DX
    $y = $r.Top + $DY
    [Clicker2]::Click($x, $y)
    Write-Output "clicked window-relative $DX,$DY -> $x,$y (window $($r.Left),$($r.Top))"
}
