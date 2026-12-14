# Renders the six design/*.dc.html mockups with headless Edge (templates expanded by
# design-shim.js, fonts embedded from assets/fonts) and our own `vicetunes --ui-shots` output, and
# puts them side by side in target/ui-compare/: pair-<name>.png = design | ours | difference.
# Prints the mean absolute pixel difference per screen.
# Usage: scripts/ui-compare.ps1 [-Exe target/release/vicetunes.exe]
param([string]$Exe = "target/release/vicetunes.exe")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root "target\ui-compare"
$tmp = Join-Path $out "html"
New-Item -ItemType Directory -Force $tmp | Out-Null
$edge = "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
if (-not (Test-Path $edge)) { $edge = "C:\Program Files\Microsoft\Edge\Application\msedge.exe" }

function B64($f) { [Convert]::ToBase64String([IO.File]::ReadAllBytes((Join-Path $root "assets\fonts\$f"))) }
$shim = Get-Content (Join-Path $PSScriptRoot 'design-shim.js') -Raw -Encoding UTF8
$faces = @"
<style>
@font-face{font-family:'Inter';font-weight:400;src:url(data:font/ttf;base64,$(B64 'Inter-Regular.ttf'))}
@font-face{font-family:'Inter';font-weight:600;src:url(data:font/ttf;base64,$(B64 'Inter-SemiBold.ttf'))}
@font-face{font-family:'Space Grotesk';font-weight:700;src:url(data:font/ttf;base64,$(B64 'SpaceGrotesk-Bold.ttf'))}
</style>
<script>$shim</script>
"@

$map = [ordered]@{ "Main" = "main"; "Queue" = "queue"; "SearchRecent" = "search-recent"; "Search" = "search"; "Library" = "library"; "Devices" = "devices" }
foreach ($n in $map.Keys) {
    $src = Get-Content (Join-Path $root "design\$n.dc.html") -Raw -Encoding UTF8
    $src = $src.Replace('<script src="./support.js"></script>', $faces)
    $dst = Join-Path $tmp "$n.html"
    [IO.File]::WriteAllText($dst, $src, (New-Object Text.UTF8Encoding $false))
    $png = Join-Path $out "design-$($map[$n]).png"
    if (Test-Path $png) { Remove-Item $png }
    $edgeArgs = "--headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 --window-size=512,1024 --user-data-dir=`"$tmp\profile`" --screenshot=`"$png`" `"file:///$($dst -replace '\\','/')`""
    Start-Process -FilePath $edge -ArgumentList $edgeArgs -Wait -NoNewWindow -RedirectStandardError (Join-Path $tmp "edge.log")
}

& (Join-Path $root $Exe) --ui-shots (Join-Path $out "ours") | Out-Null

Add-Type -AssemblyName System.Drawing
foreach ($n in $map.Values) {
    $a = [Drawing.Bitmap]::FromFile((Join-Path $out "design-$n.png"))
    $b = [Drawing.Bitmap]::FromFile((Join-Path $out "ours\$n.png"))
    $w = 512; $h = 1024
    $pair = New-Object Drawing.Bitmap ($w * 3 + 20), $h
    $g = [Drawing.Graphics]::FromImage($pair)
    $g.Clear([Drawing.Color]::FromArgb(40, 40, 40))
    $g.DrawImage($a, 0, 0, $w, $h)
    $g.DrawImage($b, $w + 10, 0, $w, $h)
    $sum = 0.0
    $diff = New-Object Drawing.Bitmap $w, $h
    for ($y = 0; $y -lt $h; $y++) {
        for ($x = 0; $x -lt $w; $x++) {
            $p = $a.GetPixel($x, $y); $q = $b.GetPixel($x, $y)
            $d = [Math]::Abs($p.R - $q.R) + [Math]::Abs($p.G - $q.G) + [Math]::Abs($p.B - $q.B)
            $sum += $d / 3.0
            $v = [Math]::Min(255, $d * 2)
            $diff.SetPixel($x, $y, [Drawing.Color]::FromArgb($v, $v, $v))
        }
    }
    $g.DrawImage($diff, 2 * ($w + 10), 0, $w, $h)
    $pair.Save((Join-Path $out "pair-$n.png"), [Drawing.Imaging.ImageFormat]::Png)
    "{0,-14} mean abs diff {1:N2} / 255" -f $n, ($sum / ($w * $h))
    $a.Dispose(); $b.Dispose(); $diff.Dispose(); $pair.Dispose(); $g.Dispose()
}
Write-Host "pairs (design | ours | difference) are in $out"
