# Run in an interactive Windows session with audio output after cargo build --release -p vicetunes.
# The fake player uses a very quiet oscillator to exercise WebView2's local audio flag.
# Uses only a temporary fixture page and fresh profiles. No account, no game and no runner are needed:
# the script plays the runner and writes host_flags itself (bit 4 pause menu, bit 5 radio tuned,
# bit 8 radio pick) and reads the app's header words (app_flags bit 3, heartbeat at byte 44).
#
# Cases (each is its own app run):
#   tunein    the station is tuned while the music is paused: it starts; leaving the car pauses it
#   already   the music already plays when the station is tuned: untouched, also when leaving
#   pick      the player picks another station while it plays: it pauses and stays paused
#   manual    the player pauses by hand while tuned: leaving the car does nothing, it stays paused
#   ad        an advertisement plays: tuning and picking touch nothing
#   remote    the page says "playing" but makes no sound here: nothing is touched
#   remotestrip   the page shows "Playing on Laptop" while the laptop plays: station, pick, link bit and
#                 now-playing mapping all leave it alone (it is not ours)
#   remotepaused  the laptop has the playback but it is paused: tuning in does not press play there
#   remotemenu    the pause menu opens and closes while the laptop plays: nothing is paused or resumed
#   menu      the pause menu opens and closes while tuned: the music resumes once
#   link      heartbeat moves, app_flags bit 3 follows the audible music, and clears on a pause
param([string]$Exe = '')
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $root 'target\release\vicetunes.exe' }
$oldHome = $env:VICETUNES_HOME
$oldLog = $env:RUST_LOG

$TUNED = 32
$PICKED = 256
$MENU = 16

function Run-Case([string]$name, [string]$query, [bool]$audio, [int]$autoPlayMs, [int]$manualPauseMs, [object[]]$steps, [string]$expect, [string]$lastNp, [bool]$checkLink = $false, [string]$npCheck = '', [bool]$silentLink = $false) {
    $instance = "radiotest$PID$name"
    $dir = Join-Path $env:TEMP ("ViceTunesRadio-" + [guid]::NewGuid())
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
    $auto = if ($autoPlayMs -gt 0) { "setTimeout(() => document.getElementById('pp').click(), $autoPlayMs);" } else { '' }
    $manual = if ($manualPauseMs -gt 0) { "setTimeout(() => document.getElementById('pp').click(), $manualPauseMs);" } else { '' }
    $html += "<script>`n$tone`n$auto`n$manual`n</script>`n"
    [IO.File]::WriteAllText("$site\player.html", $html)
    $total = ($steps | ForEach-Object { $_[1] } | Measure-Object -Sum).Sum
    $player = $null
    $linkNote = ''
    try {
        $env:VICETUNES_HOME = $dir
        $env:RUST_LOG = 'info,vicetunes=debug'
        $arguments = "--instance $instance --duration $([int](($total / 1000) + 7)) --web-data-dir `"$dir\profile`" --web-fixture `"$site`" --web-url https://vicetunes.test/player.html$query --web-arg --autoplay-policy=no-user-gesture-required"
        $player = Start-Process $Exe -ArgumentList $arguments -WindowStyle Hidden -PassThru -RedirectStandardOutput "$dir\app.log" -RedirectStandardError "$dir\err.log"
        Start-Sleep -Seconds 3
        $m = [IO.MemoryMappedFiles.MemoryMappedFile]::OpenExisting("Local\GTA6_VPhone_Input_$instance")
        $v = $m.CreateViewAccessor()
        $fm = [IO.MemoryMappedFiles.MemoryMappedFile]::OpenExisting("Local\GTA6_VPhone_FB_$instance")
        $fv = $fm.CreateViewAccessor()
        $nm = [IO.MemoryMappedFiles.MemoryMappedFile]::OpenExisting("Local\GTA6_VPhone_NowPlaying_$instance")
        $nv = $nm.CreateViewAccessor()
        $npSeen = ''
        try {
            $sawPlaying = $false
            $sawStopped = $false
            $beats = @{}
            foreach ($s in $steps) {
                $v.Write(12, [uint32]$s[0])
                "$(Get-Date -Format HH:mm:ss.fff) [$name] flags=$($s[0])"
                $until = [DateTime]::UtcNow.AddMilliseconds($s[1])
                while ([DateTime]::UtcNow -lt $until) {
                    $beats[$fv.ReadUInt32(44)] = 1
                    $trackFlag = ($nv.ReadUInt32(16) -band 2) -ne 0
                    $bytes = New-Object byte[] 9
                    [void]$nv.ReadArray(64, $bytes, 0, 9)
                    $text = [Text.Encoding]::ASCII.GetString($bytes).TrimEnd([char]0)
                    if ($trackFlag -and $text -ne '') { $npSeen = $text }
                    if ($fv.ReadUInt32(32) -band 8) { $sawPlaying = $true } elseif ($sawPlaying) { $sawStopped = $true }
                    Start-Sleep -Milliseconds 40
                }
            }
            if ($npCheck -eq 'song' -and $npSeen -ne 'Test Song') { throw "[$name] now-playing mapping shows '$npSeen', wanted Test Song" }
            if ($npCheck -eq 'none' -and $npSeen -ne '') { throw "[$name] now-playing mapping shows '$npSeen' for an advertisement" }
            if ($silentLink -and $sawPlaying) { throw "[$name] app_flags bit 3 was set for music that plays on another device" }
            $linkNote = "beats=$($beats.Count) playing-bit-seen=$sawPlaying cleared-after=$sawStopped"
            if ($checkLink -and ($beats.Count -lt 5 -or -not $sawPlaying -or -not $sawStopped -or $beats.ContainsKey([uint32]0))) {
                throw "[$name] link words wrong: $linkNote"
            }
        } finally { $v.Dispose(); $m.Dispose(); $fv.Dispose(); $fm.Dispose(); $nv.Dispose(); $nm.Dispose() }
        if (!$player.WaitForExit(($total + 12000))) { throw "[$name] player timed out" }
        $lines = Get-Content "$dir\app.log"
        $events = foreach ($line in $lines) {
            if ($line -match 'radio: tuned=(true|false) picked=(true|false) -> (\w+)') {
                if ($Matches[3] -ne 'Nothing') { "$($Matches[3])" }
            }
            if ($line -match 'game menu paused=(true|false)') { "menu-$($Matches[1])" }
        }
        $got = $events -join ' '
        $nps = @($lines | Where-Object { $_ -match ' np playing=' })
        $last = if ($nps.Count) { $nps[-1] } else { '' }
        $okEvents = ($got -eq $expect)
        $okLast = (-not $lastNp) -or ($last -match [regex]::Escape($lastNp))
        if ($player.ExitCode -or -not $okEvents -or -not $okLast) {
            $lines | Where-Object { $_ -match 'radio|menu|audio|np playing' } | Select-Object -Last 40
            throw "[$name] unexpected result. events: '$got' (wanted '$expect'); last np: '$last' (wanted '$lastNp'); logs in $dir"
        }
        "[$name] ok: $got $linkNote"
    } finally {
        $env:VICETUNES_HOME = $oldHome
        $env:RUST_LOG = $oldLog
        if ($player -and !$player.HasExited) { Stop-Process -InputObject $player -Force }
    }
}

# Arguments: name, query, audio, autoPlayMs (page presses play), manualPauseMs (page presses again),
# steps (flags, wait ms), events wanted (only actions), last np line must contain.
# The tone makes WebView2 report local audio from the start, so the app has "played here".
Run-Case 'tunein' '' $true 0 0 @(@(0, 1500), @($TUNED, 3000), @(0, 3000)) 'Play Pause' 'playing=false'
Run-Case 'already' '' $true 4000 0 @(@(0, 2500), @($TUNED, 3000), @(0, 2500)) '' 'playing=true'
Run-Case 'pick' '' $true 4000 0 @(@(0, 2500), @($TUNED, 2500), @(($TUNED + $PICKED), 3000), @($PICKED, 2000), @(0, 1500)) 'Pause' 'playing=false'
Run-Case 'manual' '' $true 0 9000 @(@(0, 1500), @($TUNED, 3000), @($TUNED, 5500), @(0, 2500)) 'Play' 'playing=false'
Run-Case 'ad' '?ad=1' $true 4000 0 @(@(0, 2500), @($TUNED, 2500), @(($TUNED + $PICKED), 2500), @(0, 1500)) '' 'playing=true' $false 'none'
Run-Case 'remote' '' $false 4000 0 @(@(0, 2500), @($TUNED, 2500), @(($TUNED + $PICKED), 2500), @(0, 1500)) '' 'playing=true'
Run-Case 'remotestrip' '?remote=Laptop' $false 4000 0 @(@(0, 2500), @($TUNED, 2500), @(($TUNED + $PICKED), 2500), @(0, 1500)) '' 'playing=true remote=true' $false 'none' $true
Run-Case 'remotepaused' '?remote=Laptop' $true 0 0 @(@(0, 1500), @($TUNED, 3000), @(0, 2500)) '' 'playing=false remote=true' $false 'none' $true
Run-Case 'remotemenu' '?remote=Laptop' $false 2000 0 @(@(0, 3000), @($MENU, 2500), @(0, 2500)) 'menu-true menu-false' 'playing=true remote=true' $false 'none' $true
Run-Case 'menu' '' $true 0 0 @(@(0, 1500), @($TUNED, 3000), @(($TUNED + $MENU), 2500), @($TUNED, 3500), @(0, 2500)) 'Play menu-true menu-false Pause' 'playing=false'
Run-Case 'link' '' $true 0 0 @(@(0, 1500), @($TUNED, 4000), @(0, 4000)) 'Play Pause' 'playing=false' $true 'song'
'Radio station test passed'
