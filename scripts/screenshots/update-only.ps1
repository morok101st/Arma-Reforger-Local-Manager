param([string]$Exe, [string]$OldExe, [string]$OutDir, [string]$FakeGame, [string]$ImportFile)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing, System.Windows.Forms
Add-Type @"
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class Shot {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out RECT r);
  [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref POINT p);
  [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint f);
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
  [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
  [DllImport("user32.dll")] static extern void mouse_event(uint f, int x, int y, uint d, UIntPtr e);
  public static void ClickAt(int x, int y) { SetCursorPos(x, y); mouse_event(2, 0, 0, 0, UIntPtr.Zero); mouse_event(4, 0, 0, 0, UIntPtr.Zero); SetCursorPos(x + 400, y + 600); }
  public static void Save(IntPtr h, string path) {
    RECT w; GetWindowRect(h, out w);
    RECT c; GetClientRect(h, out c);
    POINT p = new POINT(); ClientToScreen(h, ref p);
    using (var full = new Bitmap(w.R - w.L, w.B - w.T)) {
      using (var g = Graphics.FromImage(full)) { IntPtr dc = g.GetHdc(); PrintWindow(h, dc, 2); g.ReleaseHdc(dc); }
      var area = new Rectangle(p.X - w.L, p.Y - w.T, c.R, c.B);
      using (var client = full.Clone(area, full.PixelFormat)) client.Save(path, System.Drawing.Imaging.ImageFormat.Png);
    }
  }
}
"@ -ReferencedAssemblies System.Drawing

function Find([System.Windows.Automation.AutomationElement]$root, [string]$name, [int]$seconds = 5, [switch]$Prefix) {
  for ($i = 0; $i -lt $seconds * 4; $i++) {
    $all = $root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
    foreach ($el in $all) {
      $n = $el.Current.Name
      if (($Prefix -and $n -and $n.StartsWith($name)) -or (-not $Prefix -and $n -eq $name)) { return $el }
    }
    Start-Sleep -Milliseconds 250
  }
  throw "Element '$name' nicht gefunden"
}
function Click($hwnd, $el) {
  # Zuerst die Fenster-Schnittstelle (UI Automation) nutzen: das klappt auch, wenn ein anderes Fenster davor liegt.
  $pattern = $null
  if ($el.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$pattern)) {
    $pattern.Invoke()
    Start-Sleep -Milliseconds 900
    return
  }
  $r = $el.Current.BoundingRectangle
  (New-Object -ComObject WScript.Shell).AppActivate([int](Get-Process | Where-Object { $_.MainWindowHandle -eq $hwnd } | Select-Object -First 1).Id) | Out-Null
  [Shot]::SetForegroundWindow($hwnd) | Out-Null
  Start-Sleep -Milliseconds 200
  [Shot]::ClickAt([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2))
  Start-Sleep -Milliseconds 900
}
function Open-App([string]$exe) {
  $proc = Start-Process $exe -PassThru
  $deadline = (Get-Date).AddSeconds(20)
  do { Start-Sleep -Milliseconds 300; $proc.Refresh() } while ($proc.MainWindowHandle -eq 0 -and (Get-Date) -lt $deadline)
  Start-Sleep -Seconds 3
  return $proc
}
function Out([string]$name) { Join-Path $OutDir $name }

$proc = Open-App $OldExe
try {
  $hwnd = $proc.MainWindowHandle
  $root = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
  Find $root ("Version 0.7.1 ist verf" + [char]0xFC + "gbar.") 30 | Out-Null
  [Shot]::SetForegroundWindow($hwnd) | Out-Null
  Start-Sleep -Milliseconds 500
  [Shot]::Save($hwnd, (Out 'update-full.png'))
}
finally { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
