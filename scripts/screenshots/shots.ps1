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

$proc = Open-App $Exe
try {
  $hwnd = $proc.MainWindowHandle
  $root = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
  [Shot]::SetForegroundWindow($hwnd) | Out-Null
  Start-Sleep -Milliseconds 500
  [Shot]::Save($hwnd, (Out 'uebersicht.png'))

  # Grundeinstellungen
  Click $hwnd (Find $root 'Grundeinstellungen')
  Start-Sleep -Milliseconds 500
  [Shot]::Save($hwnd, (Out 'grundeinstellungen.png'))
  Click $hwnd (Find $root 'Abbrechen')

  # Assistent fuer die Logs
  Click $hwnd (Find $root 'Spiel-Logs exportieren')
  Start-Sleep -Milliseconds 800
  Click $hwnd (Find $root '04.12.2026 20:30' 5 -Prefix)
  Click $hwnd (Find $root '04.12.2026 19:05' 5 -Prefix)
  [Shot]::Save($hwnd, (Out 'logs-1-sitzungen.png'))
  Click $hwnd (Find $root 'Weiter')
  Start-Sleep -Milliseconds 1500
  [Shot]::Save($hwnd, (Out 'logs-2-datenschutz.png'))
  Click $hwnd (Find $root 'Weiter')
  $edit = $root.FindFirst([Windows.Automation.TreeScope]::Descendants, (New-Object Windows.Automation.PropertyCondition([Windows.Automation.AutomationElement]::ControlTypeProperty, [Windows.Automation.ControlType]::Edit)))
  Click $hwnd $edit
  [System.Windows.Forms.SendKeys]::SendWait('Das Spiel haengt beim Beitritt zum Event-Server nach dem Laden der Mods.')
  Start-Sleep -Milliseconds 500
  Click $hwnd (Find $root 'Weiter')
  Start-Sleep -Milliseconds 500
  [Shot]::Save($hwnd, (Out 'logs-3-zusammenfassung.png'))
  Click $hwnd (Find $root 'Abbrechen')

  # ARMM-Import: Vorschau
  Click $hwnd (Find $root ('Aus ARMM importieren'))
  $desktop = [Windows.Automation.AutomationElement]::RootElement
  $title = "ARMM-Importdatei w$([char]0xE4)hlen"
  $dialog = $null
  for ($i = 0; $i -lt 40 -and -not $dialog; $i++) {
    $dialog = $desktop.FindFirst([Windows.Automation.TreeScope]::Descendants, (New-Object Windows.Automation.PropertyCondition([Windows.Automation.AutomationElement]::NameProperty, $title)))
    if (-not $dialog) { Start-Sleep -Milliseconds 250 }
  }
  if (-not $dialog) { throw 'Dateidialog nicht gefunden' }
  # Der Dateidialog hat beim Oeffnen den Fokus im Feld "Dateiname".
  [Shot]::SetForegroundWindow([IntPtr]$dialog.Current.NativeWindowHandle) | Out-Null
  Start-Sleep -Milliseconds 800
  [System.Windows.Forms.SendKeys]::SendWait($ImportFile)
  Start-Sleep -Milliseconds 400
  [System.Windows.Forms.SendKeys]::SendWait('{ENTER}')
  Start-Sleep -Seconds 2
  [Shot]::Save($hwnd, (Out 'armm-import.png'))
  Click $hwnd (Find $root 'Abbrechen')

  Click $hwnd (Find $root 'Einstellungen')
  Click $hwnd (Find $root 'Spielserver')
  [Shot]::Save($hwnd, (Out 'einstellungen.png'))
  Click $hwnd (Find $root 'Community Server' -Prefix)
  Start-Sleep -Milliseconds 500
  [Shot]::Save($hwnd, (Out 'armm-einstellungen.png'))
}
finally { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
Start-Sleep -Seconds 1

# Laufendes Spiel vortaeuschen: ein harmloser Prozess mit dem Namen des Spielclients.
$game = Start-Process $FakeGame -ArgumentList '-n','120','127.0.0.1' -WindowStyle Hidden -PassThru
try {
  $proc = Open-App $Exe
  try {
    $hwnd = $proc.MainWindowHandle
    $root = [Windows.Automation.AutomationElement]::FromHandle($hwnd)
    Find $root ("Arma Reforger l" + [char]0xE4 + "uft") 15 | Out-Null
    [Shot]::SetForegroundWindow($hwnd) | Out-Null
    Start-Sleep -Milliseconds 500
    [Shot]::Save($hwnd, (Out 'beitreten-full.png'))
  }
  finally { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
}
finally { Stop-Process -Id $game.Id -Force -ErrorAction SilentlyContinue }
Start-Sleep -Seconds 1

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
