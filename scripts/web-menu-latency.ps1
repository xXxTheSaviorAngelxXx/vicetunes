# Measures how fast ViceTunes follows the game's pause menu, end to end, against a fake player page
# whose play button really starts and stops a (very quiet) tone. Needs an interactive Windows session
# with audio output and a release build (cargo build --release -p vicetunes). No account, no game.
#
#   powershell -ExecutionPolicy Bypass -File scripts\web-menu-latency.ps1 [-HoldMs 1500,12000] [-Slow raf]
#
# Time zero is the moment this script writes host_flags bit 4 (0x10) into the input mapping, like the
# runner does. "audio" is the peak meter of the Windows audio session that belongs to the browser
# process tree (the same device the user hears; the output device's own buffer, a few ms to a few tens
# of ms, comes on top). The app's debug log is printed with the same clock so each stage shows.
#
#   -Slow raf    the fake page starts its tone one animation frame after the click (needs a visible page)
#   -Slow t100   ... 100 ms after the click
#   -Slow t0     ... in the next timer task
#   (default)    ... inside the click
param(
    [string]$HoldMs = "1500,12000",
    [int]$Cycles = 3,
    [string]$Slow = '',
    [string]$Mode = '',
    [string]$Exe = '',
    [switch]$Quiet
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $root 'target\release\vicetunes.exe' }
$instance = "menulat$PID"
$oldHome = $env:VICETUNES_HOME
$oldLog = $env:RUST_LOG
$dir = Join-Path $env:TEMP ("ViceTunesLatency-" + [guid]::NewGuid())
$site = Join-Path $dir 'site'
New-Item -ItemType Directory $site | Out-Null

Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

public static class AudioProbe
{
    [ComImport, Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")] class MMDeviceEnumeratorCom { }
    [ComImport, Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IMMDeviceEnumerator
    {
        int EnumAudioEndpoints(int dataFlow, int stateMask, out IntPtr devices);
        int GetDefaultAudioEndpoint(int dataFlow, int role, out IMMDevice device);
    }
    [ComImport, Guid("D666063F-1587-4E43-81F1-B948E807363F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IMMDevice
    {
        int Activate(ref Guid iid, int clsCtx, IntPtr activationParams, [MarshalAs(UnmanagedType.IUnknown)] out object iface);
    }
    [ComImport, Guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IAudioSessionManager2
    {
        int GetAudioSessionControl(IntPtr a, int b, out IntPtr c);
        int GetSimpleAudioVolume(IntPtr a, int b, out IntPtr c);
        int GetSessionEnumerator(out IAudioSessionEnumerator e);
    }
    [ComImport, Guid("E2F5BB11-0570-40CA-ACDD-3AA01277DEE8"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IAudioSessionEnumerator
    {
        int GetCount(out int n);
        int GetSession(int i, out IAudioSessionControl2 s);
    }
    [ComImport, Guid("BFB7FF88-7239-4FC9-8FA2-07C950BE9C6D"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IAudioSessionControl2
    {
        int GetState(out int state);
        int GetDisplayName([MarshalAs(UnmanagedType.LPWStr)] out string n);
        int SetDisplayName([MarshalAs(UnmanagedType.LPWStr)] string v, ref Guid ctx);
        int GetIconPath([MarshalAs(UnmanagedType.LPWStr)] out string p);
        int SetIconPath([MarshalAs(UnmanagedType.LPWStr)] string p, ref Guid ctx);
        int GetGroupingParam(out Guid g);
        int SetGroupingParam(ref Guid g, ref Guid ctx);
        int RegisterAudioSessionNotification(IntPtr n);
        int UnregisterAudioSessionNotification(IntPtr n);
        int GetSessionIdentifier([MarshalAs(UnmanagedType.LPWStr)] out string s);
        int GetSessionInstanceIdentifier([MarshalAs(UnmanagedType.LPWStr)] out string s);
        int GetProcessId(out uint pid);
        int IsSystemSoundsSession();
        int SetDuckingPreference([MarshalAs(UnmanagedType.Bool)] bool optOut);
    }
    [ComImport, Guid("C02216F6-8C67-4B5B-9D00-D008E73E0064"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
    interface IAudioMeterInformation
    {
        int GetPeakValue(out float peak);
    }

    [DllImport("kernel32.dll")] static extern void GetSystemTimePreciseAsFileTime(out long ft);

    static HashSet<uint> pids = new HashSet<uint>();
    static long wall0Ft; static long ts0;
    static Sampler cur;

    public static void Init()
    {
        GetSystemTimePreciseAsFileTime(out wall0Ft);
        ts0 = Stopwatch.GetTimestamp();
    }
    public static long Now() { return Stopwatch.GetTimestamp(); }
    public static string Wall(long ts)
    {
        long ft = wall0Ft + (long)((ts - ts0) * 10000000.0 / Stopwatch.Frequency);
        return DateTime.FromFileTime(ft).ToString("HH:mm:ss.fff");
    }
    public static double Ms(long from, long to) { return (to - from) * 1000.0 / Stopwatch.Frequency; }
    public static void SetPids(uint[] p) { pids = new HashSet<uint>(p); }

    // The Windows audio calls can block for a long time while the browser tears a stream down, so they
    // run on a thread of their own that is abandoned and replaced when it stops answering.
    class Sampler
    {
        public volatile float Peak;
        public long Stamp;
        public volatile bool Stop;
        public HashSet<uint> Pids;
        public void Run()
        {
            var meters = new List<IAudioMeterInformation>();
            long lastRefresh = 0;
            while (!Stop)
            {
                long t = Stopwatch.GetTimestamp();
                if (meters.Count == 0 || (t - lastRefresh) * 1000.0 / Stopwatch.Frequency > 25)
                {
                    meters = Refresh(Pids); lastRefresh = t;
                }
                float m = 0;
                for (int i = 0; i < meters.Count; i++)
                {
                    try { float p; meters[i].GetPeakValue(out p); if (p > m) m = p; }
                    catch (Exception) { meters.Clear(); break; }
                }
                Peak = m;
                Interlocked.Exchange(ref Stamp, t);
                Thread.SpinWait(300);
            }
        }
    }

    static List<IAudioMeterInformation> Refresh(HashSet<uint> want)
    {
        var meters = new List<IAudioMeterInformation>();
        try
        {
            var en = (IMMDeviceEnumerator)new MMDeviceEnumeratorCom();
            IMMDevice dev; en.GetDefaultAudioEndpoint(0, 1, out dev);
            Guid iid = new Guid("77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F");
            object o; dev.Activate(ref iid, 23, IntPtr.Zero, out o);
            var mgr = (IAudioSessionManager2)o;
            IAudioSessionEnumerator se; mgr.GetSessionEnumerator(out se);
            int n; se.GetCount(out n);
            for (int i = 0; i < n; i++)
            {
                IAudioSessionControl2 c; se.GetSession(i, out c);
                uint pid; c.GetProcessId(out pid);
                if (want.Contains(pid)) meters.Add((IAudioMeterInformation)c);
            }
        }
        catch (Exception) { }
        return meters;
    }

    public static int Restarts = 0;
    static void Ensure()
    {
        if (cur != null && (Stopwatch.GetTimestamp() - Interlocked.Read(ref cur.Stamp)) * 1000.0 / Stopwatch.Frequency < 400) return;
        if (cur != null) { cur.Stop = true; Restarts++; }
        cur = new Sampler { Pids = pids, Stamp = Stopwatch.GetTimestamp() };
        var th = new Thread(cur.Run) { IsBackground = true };
        th.SetApartmentState(ApartmentState.MTA);
        th.Start();
        Thread.Sleep(30);
    }
    // Returns the sample time at which the audio changed to the wanted state and stayed there for
    // 40 ms, or 0 on timeout.
    public static long WaitFor(bool audible, float thr, int timeoutMs)
    {
        long start = Stopwatch.GetTimestamp();
        long first = 0;
        for (;;)
        {
            Ensure();
            long t = Stopwatch.GetTimestamp();
            if ((t - start) * 1000.0 / Stopwatch.Frequency > timeoutMs) return 0;
            long st = Interlocked.Read(ref cur.Stamp);
            bool a = cur.Peak > thr;
            if (a == audible)
            {
                if (first == 0) first = st;
                else if ((st - first) * 1000.0 / Stopwatch.Frequency > 40) return first;
            }
            else first = 0;
            Thread.SpinWait(300);
        }
    }
}
'@

function Get-Tree([int]$rootPid) {
    $all = Get-CimInstance Win32_Process | Select-Object ProcessId, ParentProcessId
    $ids = New-Object System.Collections.Generic.HashSet[int]
    [void]$ids.Add($rootPid)
    do {
        $before = $ids.Count
        foreach ($p in $all) { if ($ids.Contains([int]$p.ParentProcessId)) { [void]$ids.Add([int]$p.ProcessId) } }
    } while ($ids.Count -ne $before)
    , @($ids | ForEach-Object { [uint32]$_ })
}

$html = [IO.File]::ReadAllText((Join-Path $root 'tests\web-fixtures\player.html'))
$html += @'
<script>
// A tone that really starts and stops with the play button, after an optional delay.
const ctx = new AudioContext();
const tone = ctx.createOscillator();
const gain = ctx.createGain();
gain.gain.value = 0;
tone.connect(gain).connect(ctx.destination);
tone.start();
ctx.resume();
const pp = document.getElementById('pp');
const slow = new URLSearchParams(location.search).get('slow') || '';
const apply = () => { gain.gain.value = pp.getAttribute('aria-label') === 'Pause' ? 0.2 : 0; };
let first = true;
pp.addEventListener('click', () => {
  if (first) { first = false; apply(); return; }
  if (slow === 'raf') requestAnimationFrame(apply);
  else if (slow === 't100') setTimeout(apply, 100);
  else if (slow === 't0') setTimeout(apply, 0);
  else apply();
});
setTimeout(() => pp.click(), 3000);
</script>
'@
[IO.File]::WriteAllText("$site\player.html", $html)
$player = $null
try {
    $env:VICETUNES_HOME = $dir
    $env:RUST_LOG = 'info,vicetunes=debug'
    $url = 'https://vicetunes.test/player.html' + $(if ($Slow) { "?slow=$Slow" } else { '' })
    $arguments = "--instance $instance --web-data-dir `"$dir\profile`" --web-fixture `"$site`" --web-url $url --web-arg --autoplay-policy=no-user-gesture-required"
    if ($Mode) { $arguments += " --web-mode $Mode" }
    $player = Start-Process $Exe -ArgumentList $arguments -WindowStyle Hidden -PassThru -RedirectStandardOutput "$dir\app.log" -RedirectStandardError "$dir\err.log"
    Start-Sleep -Seconds 8   # page loaded, tone started by the fake page at 3 s
    $m = [IO.MemoryMappedFiles.MemoryMappedFile]::OpenExisting("Local\GTA6_VPhone_Input_$instance")
    $v = $m.CreateViewAccessor()
    [AudioProbe]::Init()
    [AudioProbe]::SetPids((Get-Tree $player.Id))
    $thr = 0.0005
    if (-not [AudioProbe]::WaitFor($true, $thr, 4000)) { throw "no audio from the fake page (no audio device or session?)" }
    "audio is running; probe ready. Time zero = bit write."
    $rows = @()
    foreach ($hold in ($HoldMs -split "," | ForEach-Object { [int]$_ })) {
        for ($c = 1; $c -le $Cycles; $c++) {
            $t0 = [AudioProbe]::Now()
            $v.Write(12, [uint32]16)
            $tSilent = [AudioProbe]::WaitFor($false, $thr, 6000)
            $holdEnd = $t0 + [long]($hold / 1000.0 * [Diagnostics.Stopwatch]::Frequency)
            while ([AudioProbe]::Now() -lt $holdEnd) { Start-Sleep -Milliseconds 5 }
            $t1 = [AudioProbe]::Now()
            $v.Write(12, [uint32]0)
            $tAudible = [AudioProbe]::WaitFor($true, $thr, 8000)
            $row = [pscustomobject]@{
                Hold   = $hold
                Cycle  = $c
                T0     = [AudioProbe]::Wall($t0)
                Pause  = if ($tSilent) { [math]::Round([AudioProbe]::Ms($t0, $tSilent)) } else { 'none' }
                T1     = [AudioProbe]::Wall($t1)
                Resume = if ($tAudible) { [math]::Round([AudioProbe]::Ms($t1, $tAudible)) } else { 'none' }
            }
            $rows += $row
            if (-not $Quiet) { "{0}: hold {1} ms #{2}: bit set {3} -> audio off after {4} ms; bit cleared {5} -> audio on after {6} ms" -f $Slow, $hold, $c, $row.T0, $row.Pause, $row.T1, $row.Resume }
            Start-Sleep -Milliseconds 2500
        }
    }
    $v.Dispose(); $m.Dispose()
    $rows | Format-Table -AutoSize | Out-String
    if (-not $Quiet) { 'App log (this clock; menu, audio and page lines):'; Get-Content "$dir\app.log" | Where-Object { $_ -match 'menu|audio|page command|page message: (np|ack)|np playing|Visible|render' } | Select-Object -Last 60 }
    "log folder: $dir"
} finally {
    $env:VICETUNES_HOME = $oldHome
    $env:RUST_LOG = $oldLog
    if ($player -and -not $player.HasExited) { Stop-Process -InputObject $player -Force }
}
