param([string]$Exe)
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type @"
using System; using System.Runtime.InteropServices;
public static class M { [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h); [DllImport("user32.dll")] public static extern bool SetCursorPos(int x,int y); [DllImport("user32.dll")] public static extern void mouse_event(uint f,int x,int y,uint d,UIntPtr e);
 public static void Click(int x,int y){SetCursorPos(x,y);mouse_event(2,0,0,0,UIntPtr.Zero);mouse_event(4,0,0,0,UIntPtr.Zero);} }
"@
$p = Start-Process $Exe -PassThru
Start-Sleep -Seconds 5
$root = [Windows.Automation.AutomationElement]::FromHandle($p.MainWindowHandle)
$w = $root.Current.BoundingRectangle
function Find($name) { foreach ($el in $root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)) { if ($el.Current.Name -eq $name) { return $el } } }
$tab = Find 'Einstellungen'; $r = $tab.Current.BoundingRectangle; "Tab: $r"
[M]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
Start-Sleep -Milliseconds 800
[M]::Click([int]($r.X + $r.Width/2), [int]($r.Y + $r.Height/2)); Start-Sleep 1
Start-Sleep 2
$save = Find 'Speichern'
if (-not $save) { foreach ($el in $root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)) { if ($el.Current.ControlType.ProgrammaticName -match 'Button') { 'Button: ' + $el.Current.Name + ' ' + $el.Current.BoundingRectangle } } }
$s = $save.Current.BoundingRectangle
"Fenster oben=$($w.Y) hoehe=$($w.Height) ; Speichern unten=$($s.Y + $s.Height) ; Abstand ab Fensteroben bis Speichern-Unterkante=$($s.Y + $s.Height - $w.Y)"
foreach ($el in $root.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)) {
  $o = $null
  if ($el.TryGetCurrentPattern([Windows.Automation.ScrollPattern]::Pattern, [ref]$o)) { "Scroll: name='$($el.Current.Name)' vertikal scrollbar=$($o.Current.VerticallyScrollable) rect=$($el.Current.BoundingRectangle)" }
}
Stop-Process -Id $p.Id -Force
