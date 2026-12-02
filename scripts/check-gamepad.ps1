<#
.SYNOPSIS
    Live check of the gamepad control (chord, shortcuts, menu focus) with a scripted pad: needs an unlocked desktop.
.DESCRIPTION
    NEEDS AN UNLOCKED, HANDS-OFF DESKTOP (it checks which window has the foreground). No key or mouse input is
    synthesised: phoxium is started with --gamepad-script, a scripted pad that replays button states by time, so no
    real pad is needed and the real one is not read. Do not use the desktop while it runs.

    Steps:
      1. Starts scripts\poll-foreground.ps1, then pixel-demo (the source, put in the foreground), then phoxium
         with an empty settings folder (APPDATA of the child process) and the script:
           1.5 s hold the chord (L3+R3) for 0.5 s and let go       -> the settings menu opens
           3.5 s Start                                             -> the menu closes
           5 s   chord + D-pad right, left, up, down, then A       -> next preset, previous preset, A/B bypass,
                                                                      stats overlay, snapshot
           13 s  chord + Start                                     -> phoxium quits
      2. The console must show, in order: settings menu, settings menu, next preset, previous preset, A/B bypass,
         overlay, snapshot, quit, and phoxium must exit by itself.
      3. The foreground: with the menu open phoxium.exe must have the foreground (the pad is not an input event
         for Windows: this checks the fallback of ui\menu.rs set_foreground), and pixel-demo must get it back when
         the menu closes.
    The snapshot step saves a PNG in the Pictures\Phoxium folder: the script deletes the file it made.
    Prints PASS (exit 0) or FAIL (exit 1). Every process it started is stopped at the end.
.EXAMPLE
    .\scripts\check-gamepad.ps1 -Bin .\target\debug
#>
param(
    [Parameter(Mandatory = $true)][string]$Bin,
    [string]$OutDir = (Join-Path $env:TEMP 'phoxium-check-gamepad')
)

$ErrorActionPreference = 'Stop'
$Bin = (Resolve-Path $Bin).Path
$root = Split-Path -Parent $PSScriptRoot
New-Item -ItemType Directory -Force $OutDir | Out-Null
$appdata = Join-Path $OutDir 'appdata'
if (Test-Path $appdata) { Remove-Item -Recurse -Force $appdata }
New-Item -ItemType Directory -Force $appdata | Out-Null
$out = Join-Path $OutDir 'stdout.txt'
$err = Join-Path $OutDir 'stderr.txt'
$fg = Join-Path $OutDir 'foreground.csv'
$pictures = Join-Path ([Environment]::GetFolderPath('MyPictures')) 'Phoxium'
$before = if (Test-Path $pictures) { @(Get-ChildItem $pictures -Filter *.png | ForEach-Object Name) } else { @() }

$script = '1500=L3+R3;2000=;3500=START;3800=;' +
    '5000=L3+R3;5400=L3+R3+RIGHT;5800=L3+R3;6200=;' +
    '6600=L3+R3;7000=L3+R3+LEFT;7400=L3+R3;7800=;' +
    '8200=L3+R3;8600=L3+R3+UP;9000=L3+R3;9400=;' +
    '9800=L3+R3;10200=L3+R3+DOWN;10600=L3+R3;11000=;' +
    '11400=L3+R3;11800=L3+R3+A;12200=L3+R3;12600=;' +
    '13000=L3+R3;13400=L3+R3+START'

Add-Type -Name W -Namespace PadCheck -MemberDefinition '[DllImport("user32.dll")] public static extern bool SetForegroundWindow(System.IntPtr h);'
$demo = Start-Process -PassThru -FilePath (Join-Path $Bin 'pixel-demo.exe')
$poll = $null
$exited = $false
try {
    Start-Sleep -Seconds 2
    [PadCheck.W]::SetForegroundWindow($demo.MainWindowHandle) | Out-Null
    Start-Sleep -Milliseconds 500
    $poll = Start-Process -PassThru -WindowStyle Hidden -FilePath powershell -ArgumentList '-NoProfile', '-File',
        (Join-Path $root 'scripts\poll-foreground.ps1'), '-OutFile', $fg, '-SourceTitle', 'pixel-demo',
        '-DurationSeconds', '22', '-IntervalMs', '50'
    Start-Sleep -Milliseconds 800
    $env:APPDATA = $appdata
    $p = Start-Process -PassThru -NoNewWindow -FilePath (Join-Path $Bin 'phoxium.exe') -ArgumentList `
        '--window', 'pixel-demo', '--exit-after', '25', '--gamepad-script', $script `
        -RedirectStandardOutput $out -RedirectStandardError $err
    $exited = $p.WaitForExit(20000)
    if (-not $exited) { Stop-Process -Id $p.Id -Force }
    Start-Sleep -Seconds 1
} finally {
    Stop-Process -Id $demo.Id -Force -ErrorAction SilentlyContinue
    if ($poll) { Stop-Process -Id $poll.Id -Force -ErrorAction SilentlyContinue }
}

$failures = @()
if (-not $exited) { $failures += 'phoxium did not quit by itself on chord + Start (within 20 s)' }
$lines = @(Get-Content $out | Where-Object { $_ -like 'gamepad: *' -and $_ -ne 'gamepad: scripted' } | ForEach-Object { $_.Substring(9) })
$want = @('settings menu', 'settings menu', 'next preset', 'previous preset', 'A/B bypass', 'overlay', 'snapshot', 'quit')
if (($lines -join '|') -ne ($want -join '|')) {
    $failures += "console actions: [$($lines -join ', ')], wanted [$($want -join ', ')]"
}
# The foreground: phoxium.exe in it while the menu was open, then pixel-demo again.
$rows = @(Import-Csv $fg)
$exes = @($rows | ForEach-Object { $_.exe })
$first = [Array]::IndexOf($exes, 'phoxium.exe')
if ($first -lt 0) {
    $failures += "the menu never took the foreground (rows: $($exes -join ', '))"
} elseif (-not ($exes[($first + 1)..($exes.Count - 1)] -contains 'pixel-demo.exe')) {
    $failures += 'the foreground did not go back to pixel-demo when the menu closed'
}
# The snapshot file the run made.
if (Test-Path $pictures) {
    Get-ChildItem $pictures -Filter *.png | Where-Object { $before -notcontains $_.Name } | Remove-Item -Force
}

'--- console (gamepad lines) ---'
$lines
'--- foreground (exe column) ---'
$exes -join ' > '
if ($failures.Count -eq 0) { 'PASS'; exit 0 }
$failures | ForEach-Object { "FAIL: $_" }
exit 1
