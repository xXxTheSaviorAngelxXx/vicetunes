# Measures a running `vicetunes.exe` in web mode: private working set of the whole process tree
# (vicetunes plus every WebView2 process below it), GPU memory of those processes and CPU.
#
#   powershell -ExecutionPolicy Bypass -File scripts\web-measure.ps1 -ProcessId <pid> [-Seconds 20] [-Interval 2] [-Label text] [-Timeline]
#
# -Timeline also prints one line per sample (seconds, private WS, private bytes, GPU, CPU).
# Uses the Windows performance counters "Process V2" and "GPU Process Memory" (no admin needed).
# CPU is the sum over the tree, in percent of ONE core (200 = two cores busy).
param(
    [Parameter(Mandatory = $true)][int]$ProcessId,
    [int]$Seconds = 20,
    [int]$Interval = 2,
    [string]$Label = "",
    [switch]$Timeline
)
$ErrorActionPreference = "Stop"

# A counter read fails when a process vanishes during the sample: try again a few times.
function Sample([string]$path) {
    for ($t = 0; $t -lt 5; $t++) {
        try { return (Get-Counter $path -ErrorAction Stop).CounterSamples } catch { Start-Sleep -Milliseconds 300 }
    }
    @()
}

function Get-Tree([int]$root) {
    $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId, Name, CreationDate
    $born = @{}
    foreach ($p in $all) { $born[[int]$p.ProcessId] = $p.CreationDate }
    $ids = New-Object System.Collections.Generic.HashSet[int]
    [void]$ids.Add($root)
    do {
        $before = $ids.Count
        foreach ($p in $all) {
            # A parent id can be reused by an unrelated process after the real parent ended: a child
            # is only counted when it started after its parent did.
            if ($ids.Contains([int]$p.ParentProcessId) -and $p.CreationDate -ge $born[[int]$p.ParentProcessId]) { [void]$ids.Add([int]$p.ProcessId) }
        }
    } while ($ids.Count -ne $before)
    , $ids
}

function Pid-Of([string]$name) { if ($name -match ':(\d+)$') { [int]$Matches[1] } else { -1 } }
function GpuPid-Of([string]$name) { if ($name -match '^pid_(\d+)_') { [int]$Matches[1] } else { -1 } }
function Sum($samples, $tree, $pidFn) {
    $sum = 0.0
    foreach ($x in $samples) { if ($tree.Contains((& $pidFn $x.InstanceName))) { $sum += $x.CookedValue } }
    $sum
}

$ws = @(); $pb = @(); $gpu = @(); $cpu = @(); $count = 0; $t0 = Get-Date
$deadline = (Get-Date).AddSeconds($Seconds)
do {
    $tree = Get-Tree $ProcessId
    $count = $tree.Count
    # A counter read that failed gives 0: drop that round instead of averaging it in.
    $w1 = Sum (Sample '\Process V2(*)\Working Set - Private') $tree ${function:Pid-Of}
    if ($w1 -le 0) { Start-Sleep -Milliseconds 500; continue }
    $ws += $w1
    $cpu += Sum (Sample '\Process V2(*)\% Processor Time') $tree ${function:Pid-Of}
    $p1 = Sum (Sample '\Process V2(*)\Private Bytes') $tree ${function:Pid-Of}
    if ($p1 -le 0) { $p1 = if ($pb.Count) { $pb[-1] } else { 0 } }
    $pb += $p1
    $gpu += (Sum (Sample '\GPU Process Memory(*)\Dedicated Usage') $tree ${function:GpuPid-Of}) +
            (Sum (Sample '\GPU Process Memory(*)\Shared Usage') $tree ${function:GpuPid-Of})
    if ($Timeline) {
        "{0,5:N0} s  procs {1}  WS {2,5:N0} MB  private bytes {3,5:N0} MB  GPU {4,4:N0} MB  CPU {5,5:N1}%" -f ((Get-Date) - $t0).TotalSeconds, $count, ($ws[-1] / 1MB), ($pb[-1] / 1MB), ($gpu[-1] / 1MB), $cpu[-1]
    }
    Start-Sleep -Seconds $Interval
} while ((Get-Date) -lt $deadline)
function Stat($a) { $m = $a | Measure-Object -Average -Maximum; @($m.Average, $m.Maximum) }
$w = Stat $ws; $gp = Stat $gpu; $cp = Stat $cpu; $pv = Stat $pb
"{0}: {1} processes | private WS avg {2:N0} MB max {3:N0} MB | private bytes avg {8:N0} MB max {9:N0} MB | GPU (dedicated+shared) avg {4:N0} MB max {5:N0} MB | CPU avg {6:N1}% max {7:N1}% (of one core)" -f `
    $Label, $count, ($w[0] / 1MB), ($w[1] / 1MB), ($gp[0] / 1MB), ($gp[1] / 1MB), $cp[0], $cp[1], ($pv[0] / 1MB), ($pv[1] / 1MB)
