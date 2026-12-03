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
public class Clicker3 {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, IntPtr pid);
  [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint attach, uint attachTo, bool on);
  [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
  [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, int a, out RECT r, int s);
  public struct RECT { public int Left, Top, Right, Bottom; }
  public static readonly IntPtr TOPMOST = new IntPtr(-1);
  public static readonly IntPtr NOTOPMOST = new IntPtr(-2);
  public const uint NOMOVE_NOSIZE = 0x0001 | 0x0002;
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
$h = $p.MainWindowHandle
# Other windows steal the foreground here, so pin ours on top for the click.
[Clicker3]::SetWindowPos($h, [Clicker3]::TOPMOST, 0, 0, 0, 0, [Clicker3]::NOMOVE_NOSIZE) | Out-Null
Start-Sleep -Milliseconds 300
[Clicker3]::ShowWindow($h, 6) | Out-Null
Start-Sleep -Milliseconds 150
[Clicker3]::ShowWindow($h, 9) | Out-Null
# A background process cannot usually take the foreground, so attach to the
# current foreground thread for the duration of the call.
$fg = [Clicker3]::GetForegroundWindow()
$fgThread = [Clicker3]::GetWindowThreadProcessId($fg, [IntPtr]::Zero)
$me = [Clicker3]::GetCurrentThreadId()
if ($fgThread -ne 0 -and $fgThread -ne $me) {
    [Clicker3]::AttachThreadInput($me, $fgThread, $true) | Out-Null
    [Clicker3]::SetForegroundWindow($h) | Out-Null
    [Clicker3]::AttachThreadInput($me, $fgThread, $false) | Out-Null
} else {
    [Clicker3]::SetForegroundWindow($h) | Out-Null
}
Start-Sleep -Milliseconds 400

if ($X -ge 0 -and $Y -ge 0) {
    [Clicker3]::Click($X, $Y)
    Write-Output "clicked absolute $X,$Y"
} else {
    $r = [Clicker3]::Bounds($h)
    $x = $r.Left + $DX
    $y = $r.Top + $DY
    [Clicker3]::Click($x, $y)
    Start-Sleep -Milliseconds 250
    [Clicker3]::Click($x, $y)
    Write-Output "clicked window-relative $DX,$DY -> $x,$y (window $($r.Left),$($r.Top))"
}
Start-Sleep -Milliseconds 300
[Clicker3]::SetWindowPos($h, [Clicker3]::NOTOPMOST, 0, 0, 0, 0, [Clicker3]::NOMOVE_NOSIZE) | Out-Null

