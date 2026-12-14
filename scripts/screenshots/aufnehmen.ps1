<#
Nimmt alle Screenshots für die README neu auf (Ablauf wie in docs\ABLAUF.md, "Screenshots neu aufnehmen").
Voraussetzung: zwei gebaute Exe-Dateien, die aktuelle (RMS_VERSION=<Version>) und eine ältere für das Update-Bild
(--config scripts\screenshots\v070.conf.json, daneben eine leere uninstall.exe). Das Update-Bild fragt GitHub nach der neuesten Version.

  .\scripts\screenshots\aufnehmen.ps1 -Exe <neu.exe> -OldExe <alt.exe> -Arbeit <leerer Wegwerfordner>

Das Skript sichert Einstellungen, Mod-Listen und Spiel-Logs des Nutzers, schreibt Beispieldaten (nur auf G:, per subst auf einen
Wegwerfordner), legt Beispiel-Anmeldeinformationen an und stellt in finally alles wieder her. Es steuert die Maus: währenddessen
nichts anfassen. Die fertigen Bilder landen in .github\screenshots.
#>
param(
  [Parameter(Mandatory)][string]$Exe,
  [Parameter(Mandatory)][string]$OldExe,
  [Parameter(Mandatory)][string]$Arbeit
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$dest = Join-Path $root '.github\screenshots'
$localData = Join-Path $env:LOCALAPPDATA 'ReforgerModSync'
$roamData = Join-Path $env:APPDATA 'ReforgerModSync'
$T = '5a3e0c1b9d7f40000000000000000001'
$C = '5a3e0c1b9d7f40000000000000000003'

if (Get-Process -Name 'ReforgerSyncLaunch', 'ArmaReforgerSteam' -ErrorAction SilentlyContinue) { throw 'Die App oder das Spiel läuft noch, bitte zuerst beenden.' }
if (Test-Path 'G:\') { throw 'Laufwerk G: ist belegt.' }
if (Test-Path $Arbeit) { if (Get-ChildItem $Arbeit -Force | Select-Object -First 1) { throw 'Arbeitsordner muss leer sein.' } }
New-Item -ItemType Directory -Force $Arbeit | Out-Null
$backup = Join-Path $Arbeit 'sicherung'
$shotdata = Join-Path $Arbeit 'g-laufwerk'
$raw = Join-Path $Arbeit 'roh'
New-Item -ItemType Directory -Force $backup, $shotdata, $raw | Out-Null

function Get-TreeHash([string]$path) {
  if (-not (Test-Path $path)) { return 'fehlt' }
  $files = Get-ChildItem $path -Recurse -File -Force | Sort-Object FullName
  $text = ($files | ForEach-Object { '{0}|{1}' -f $_.FullName.Substring($path.Length), (Get-FileHash $_.FullName -Algorithm SHA256).Hash }) -join "`n"
  return "{0} Dateien, {1}" -f $files.Count, [BitConverter]::ToString([Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes($text)))
}
$parts = @(
  @{ Name = 'settings'; Path = Join-Path $roamData 'settings.json' },
  @{ Name = 'modlists'; Path = Join-Path $localData 'modlists' },
  @{ Name = 'clientlogs'; Path = Join-Path $localData 'clientlogs' }
)
$before = @{}
foreach ($p in $parts) {
  $before[$p.Name] = Get-TreeHash $p.Path
  if (Test-Path $p.Path) { Copy-Item $p.Path (Join-Path $backup $p.Name) -Recurse -Force }
}
Write-Host 'Gesichert:'; $before.GetEnumerator() | ForEach-Object { Write-Host "  $($_.Key): $($_.Value)" }

$fake = Join-Path $Arbeit 'ArmaReforgerSteam.exe'
Copy-Item (Join-Path $env:SystemRoot 'System32\PING.EXE') $fake
$importFile = Join-Path $PSScriptRoot 'armm-import-sample.json'
$sampleLogFolders = '20261204-190512-114', '20261204-203047-562', '20261204-214533-208'

try {
  subst G: $shotdata
  New-Item -ItemType Directory -Force (Join-Path $localData 'modlists'), $roamData | Out-Null
  python (Join-Path $PSScriptRoot 'sample.py')
  # Die echten Spielsitzungen des Nutzers (gesichert) aus dem Weg, damit der Assistent nur die Beispiele zeigt
  if (Test-Path (Join-Path $localData 'clientlogs')) { Remove-Item -LiteralPath (Join-Path $localData 'clientlogs') -Recurse -Force }
  python (Join-Path $PSScriptRoot 'sample_logs.py')
  cmdkey /generic:"ReforgerModSync:Server:arma.example.de:2001:$T" /user:beispiel /pass:beispiel | Out-Null
  cmdkey /generic:"ReforgerModSync:Armm:$C" /user:beispiel /pass:beispiel | Out-Null

  & (Join-Path $PSScriptRoot 'shots.ps1') -Exe $Exe -OldExe $OldExe -OutDir $raw -FakeGame $fake -ImportFile $importFile

  # Ganze Fenster übernehmen, Ausschnitte für "beitreten" und "update"
  foreach ($pair in @(
      @('uebersicht.png', 'uebersicht.png'), @('grundeinstellungen.png', 'grundeinstellungen.png'),
      @('logs-1-sitzungen.png', 'logs-sitzungen.png'), @('logs-2-datenschutz.png', 'logs-datenschutz.png'),
      @('logs-3-zusammenfassung.png', 'logs-zusammenfassung.png'), @('armm-import.png', 'armm-import.png'),
      @('einstellungen.png', 'einstellungen.png'), @('armm-einstellungen.png', 'armm-einstellungen.png'))) {
    Copy-Item (Join-Path $raw $pair[0]) (Join-Path $dest $pair[1]) -Force
  }
  function Save-Crop([string]$src, [string]$dst, [int]$x, [int]$y, [int]$w, [int]$h) {
    $img = [System.Drawing.Bitmap]::FromFile($src)
    try {
      $crop = $img.Clone((New-Object System.Drawing.Rectangle $x, $y, $w, $h), $img.PixelFormat)
      $crop.Save($dst, [System.Drawing.Imaging.ImageFormat]::Png); $crop.Dispose()
    } finally { $img.Dispose() }
  }
  # Ausschnitte: oberer Teil mit Hinweis "Arma läuft" (820x236) und unterer Teil der Seitenleiste (260x392)
  Save-Crop (Join-Path $raw 'beitreten-full.png') (Join-Path $dest 'beitreten.png') 260 60 820 236
  $upd = [System.Drawing.Image]::FromFile((Join-Path $raw 'update-full.png')); $uh = $upd.Height; $upd.Dispose()
  Save-Crop (Join-Path $raw 'update-full.png') (Join-Path $dest 'update.png') 0 ($uh - 392) 260 392
}
finally {
  Get-Process -Name 'ReforgerSyncLaunch', 'ArmaReforgerSteam' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
  Start-Sleep -Seconds 1
  cmdkey /delete:"ReforgerModSync:Server:arma.example.de:2001:$T" | Out-Null
  cmdkey /delete:"ReforgerModSync:Armm:$C" | Out-Null
  # Beispiel-Sitzungen entfernen, Daten des Nutzers zurückkopieren
  foreach ($f in $sampleLogFolders) { Remove-Item -LiteralPath (Join-Path $localData "clientlogs\$f") -Recurse -Force -ErrorAction SilentlyContinue }
  foreach ($p in $parts) {
    $saved = Join-Path $backup $p.Name
    if ($p.Name -eq 'settings') {
      if (Test-Path $saved) { Copy-Item $saved $p.Path -Force } else { Remove-Item -LiteralPath $p.Path -Force -ErrorAction SilentlyContinue }
    } else {
      if (Test-Path -LiteralPath $p.Path) { Remove-Item -LiteralPath $p.Path -Recurse -Force }
      if (Test-Path $saved) { Copy-Item $saved $p.Path -Recurse -Force }
    }
  }
  subst G: /D
  Write-Host 'Wiederhergestellt, Prüfung:'
  foreach ($p in $parts) {
    $now = Get-TreeHash $p.Path
    $ok = if ($now -eq $before[$p.Name]) { 'gleich' } else { "ABWEICHEND (vorher: $($before[$p.Name]), jetzt: $now)" }
    Write-Host "  $($p.Name): $ok"
  }
}
