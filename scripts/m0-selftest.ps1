<#
.SYNOPSIS
  End-to-end check without the game: starts `vicetunes --test-pattern`, runs
  `phone-viewer --selftest` against it, then stops the app. Exit code 0 = pass.
.PARAMETER Release
  Use target\release (default) or pass -Release:$false for target\debug.
.PARAMETER TargetDir
  Cargo target directory to take the binaries from. Default: <repo>\target, or $env:CARGO_TARGET_DIR
  if that is set. Use this when target\release\vicetunes.exe is busy (a running app locks it).
.PARAMETER Instance
  Object-name suffix, so the check never touches a running app or runner.
#>
param([bool]$Release = $true, [string]$Instance = "m0selftest", [string]$TargetDir = "")

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
if (-not $TargetDir) { $TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" } }
$dir = Join-Path $TargetDir ($(if ($Release) { "release" } else { "debug" }))
$app = Join-Path $dir "vicetunes.exe"
$viewer = Join-Path $dir "phone-viewer.exe"
foreach ($f in @($app, $viewer)) { if (-not (Test-Path $f)) { throw "missing $f; run cargo build first" } }

$log = Join-Path $env:TEMP "vicetunes-$Instance-selftest.log"
Remove-Item $log -ErrorAction SilentlyContinue
# --duration makes the app exit gracefully on its own even if this script dies.
$p = Start-Process -FilePath $app -ArgumentList @("--test-pattern", "--instance", $Instance, "--log-file", $log, "--duration", "90") -PassThru -WindowStyle Hidden
try {
    & $viewer --selftest --instance $Instance --app-log $log --timeout 15
    $code = $LASTEXITCODE
} finally {
    if (-not $p.HasExited) { Stop-Process -Id $p.Id -Force }
}
exit $code
