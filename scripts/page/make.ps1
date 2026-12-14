# Makes the pictures of the project page (docs\images) from scripts\page\*.html with headless Edge.
#   powershell -ExecutionPolicy Bypass -File scripts\page\make.ps1
# The phone screens in them are real renders of the app with made-up songs (vicetunes --ui-shots).
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$edge = @("${env:ProgramFiles(x86)}\Microsoft\Edge\Application\msedge.exe", "$env:ProgramFiles\Microsoft\Edge\Application\msedge.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
$prof = Join-Path $env:TEMP 'vicetunes-page'
foreach ($p in @(@('banner', 1280, 640), @('screens', 1280, 640), @('how', 1280, 400))) {
    $png = Join-Path $root "docs\images\$($p[0]).png"
    $url = 'file:///' + ((Join-Path $PSScriptRoot "$($p[0]).html") -replace '\\', '/')
    Start-Process $edge -Wait -NoNewWindow -RedirectStandardError "$env:TEMP\vicetunes-page.log" -ArgumentList "--headless=new --disable-gpu --hide-scrollbars --allow-file-access-from-files --force-device-scale-factor=1.5 --window-size=$($p[1]),$($p[2]) --user-data-dir=`"$prof`" --screenshot=`"$png`" `"$url`""
    "$($p[0]): $((Get-Item $png).Length) bytes"
}
