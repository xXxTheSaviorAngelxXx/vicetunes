# Run in an interactive Windows session with audio output after cargo build --release -p vicetunes.
# The fake player uses a very quiet oscillator to exercise WebView2's local audio flag.
# Uses only a temporary fixture page and fresh profiles. No account or game is needed.
#
# Cases (each is its own app run; the script plays the runner and writes host_flags bit 4 itself):
#   cycles   pause and resume, short and longer, the pause bit already set at start
#   quick    the menu opened, closed and opened again within 60 ms steps
#   manual   the user paused the music before the menu: it must stay paused afterwards
#   ad       an advertisement is playing: nothing is paused or resumed
#   remote   the page says "playing" but makes no sound here (music on another device): untouched
#   remotestrip   the page shows "Playing on Laptop" and plays (no sound here): never paused or resumed
# For the time each step takes, see scripts\web-menu-latency.ps1.
param([string]$Exe = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $root 'target\release\vicetunes.exe' }
$oldHome = $env:VICETUNES_HOME
$oldLog = $env:RUST_LOG

function Run-Case([string]$name, [string]$query, [bool]$audio, [int]$manualPauseMs, [object[]]$steps, [string]$expect, [string]$lastNp) {
    $instance = "menutest$PID$name"
    $dir = Join-Path $env:TEMP ("ViceTunesMenu-" + [guid]::NewGuid())
    $site = Join-Path $dir 'site'
    New-Item -ItemType Directory $site | Out-Null
    $html = [IO.File]::ReadAllText((Join-Path $root 'tests\web-fixtures\player.html'))
    $tone = if ($audio) { @'
const ctx = new AudioContext();
const tone = ctx.createOscillator();
const gain = ctx.createGain();
gain.gain.value = 0.001;
tone.connect(gain).connect(ctx.destination);
tone.start();
ctx.resume();
'@ } else { '' }
    $manual = if ($manualPauseMs -gt 0) { "setTimeout(() => document.getElementById('pp').click(), $manualPauseMs);" } else { '' }
    $html += "<script>`n$tone`nsetTimeout(() => document.getElementById('pp').click(), 5000);`n$manual`n</script>`n"
    [IO.File]::WriteAllText("$site\player.html", $html)
    $total = ($steps | ForEach-Object { $_[1] } | Measure-Object -Sum).Sum
    $player = $null
    try {
        $env:VICETUNES_HOME = $dir
        $env:RUST_LOG = 'info,vicetunes=debug'
        $arguments = "--instance $instance --duration $([int](($total / 1000) + 7)) --web-data-dir `"$dir\profile`" --web-fixture `"$site`" --web-url https://vicetunes.test/player.html$query --web-arg --autoplay-policy=no-user-gesture-required"
        $player = Start-Process $Exe -ArgumentList $arguments -WindowStyle Hidden -PassThru -RedirectStandardOutput "$dir\app.log" -RedirectStandardError "$dir\err.log"
        Start-Sleep -Seconds 3
        $m = [IO.MemoryMappedFiles.MemoryMappedFile]::OpenExisting("Local\GTA6_VPhone_Input_$instance")
        $v = $m.CreateViewAccessor()
        try {
            foreach ($s in $steps) {
                $v.Write(12, [uint32]$s[0])
                "$(Get-Date -Format HH:mm:ss.fff) [$name] flags=$($s[0])"
                Start-Sleep -Milliseconds $s[1]
            }
        } finally { $v.Dispose(); $m.Dispose() }
        if (!$player.WaitForExit(($total + 12000))) { throw "[$name] player timed out" }
        $lines = Get-Content "$dir\app.log"
        $events = foreach ($line in $lines) {
            if ($line -match 'game menu paused=(true|false)') { "edge-$($Matches[1])" }
            if ($line -match 'menu paused=(true|false): page playback changed') { "page-$($Matches[1])" }
        }
        $got = $events -join ' '
        $nps = @($lines | Where-Object { $_ -match ' np playing=' })
        $last = if ($nps.Count) { $nps[-1] } else { '' }
        $okEvents = ($got -eq $expect)
        $okLast = (-not $lastNp) -or ($last -match [regex]::Escape($lastNp))
        if ($player.ExitCode -or -not $okEvents -or -not $okLast) {
            $lines | Where-Object { $_ -match 'menu|audio|np playing' } | Select-Object -Last 40
            throw "[$name] unexpected result. events: '$got' (wanted '$expect'); last np: '$last' (wanted '$lastNp'); logs in $dir"
        }
        "[$name] ok: $got"
    } finally {
        $env:VICETUNES_HOME = $oldHome
        $env:RUST_LOG = $oldLog
        if ($player -and !$player.HasExited) { Stop-Process -InputObject $player -Force }
    }
}

$cycle = 'edge-true page-true edge-false page-false'
# The page starts playing at 5 s; the script starts writing at 3 s.
Run-Case 'cycles' '' $true 0 @(@(16, 500), @(0, 5500), @(16, 1600), @(0, 2100), @(16, 100), @(0, 1000)) "edge-true edge-false $cycle $cycle" 'playing=true'
Run-Case 'quick' '' $true 0 @(@(0, 2500), @(16, 60), @(0, 60), @(16, 1500), @(0, 1500)) "$cycle $cycle" 'playing=true'
Run-Case 'manual' '' $true 9000 @(@(0, 7500), @(16, 1500), @(0, 1500)) 'edge-true edge-false' 'playing=false'
Run-Case 'ad' '?ad=1' $true 0 @(@(0, 3000), @(16, 1500), @(0, 1500)) 'edge-true edge-false' 'playing=true'
Run-Case 'remote' '' $false 0 @(@(0, 3000), @(16, 1800), @(0, 1500)) 'edge-true edge-false' 'playing=true'
Run-Case 'remotestrip' '?remote=Laptop' $false 0 @(@(0, 3000), @(16, 1800), @(0, 1500)) 'edge-true edge-false' 'playing=true remote=true'
'Hidden playback menu test passed'
