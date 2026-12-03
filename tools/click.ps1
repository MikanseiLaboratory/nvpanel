param([int]$X, [int]$Y, [string]$Process = "nvpanel")
Add-Type @"
using System;
using System.Runtime.InteropServices;
public class Clicker {
  [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, IntPtr e);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  public static void Click(int x, int y) {
    SetCursorPos(x, y);
    System.Threading.Thread.Sleep(60);
    mouse_event(0x0002, 0, 0, 0, IntPtr.Zero);
    mouse_event(0x0004, 0, 0, 0, IntPtr.Zero);
  }
}
"@
$p = Get-Process $Process -ErrorAction Stop | Select-Object -First 1
# Raise the window first: another app may cover the click target.
[Clicker]::ShowWindow($p.MainWindowHandle, 6) | Out-Null
Start-Sleep -Milliseconds 150
[Clicker]::ShowWindow($p.MainWindowHandle, 9) | Out-Null
[Clicker]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 500

[Clicker]::Click($X, $Y)
Start-Sleep -Milliseconds 400
Write-Output "clicked $X,$Y"
