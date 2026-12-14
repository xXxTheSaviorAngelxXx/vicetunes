<#
.SYNOPSIS
  Builds the release zip locally: dist\ViceTunes-v<version>.zip and dist\SHA256SUMS.txt.
  Nothing is published or pushed.
.DESCRIPTION
  1. Builds vicetunes.exe, Install-ViceTunes.exe (window and console twin) and the sidecar plugin in release mode with the
     static C runtime and with the build machine's folder and user names remapped out of the
     binaries.
  2. Stages the files exactly as the plan lays them out (see docs/install.md).
  3. Refuses to continue if the staged files include anything that must not ship: debug symbols,
     runner or game files, tokens, a Spotify Client ID, this machine's user name or repository
     path, or a plugin that depends on more than kernel32/user32.
  4. Writes the zip (fixed time stamps, sorted entries), extracts it again and runs the same checks
     on the extracted copy, then writes the SHA-256 file.
.PARAMETER OutDir
  Where the zip goes. Default: <repo>\dist.
.PARAMETER TargetDir
  Cargo target directory for the release build. Default: <repo>\target\package (or below
  $env:CARGO_TARGET_DIR), kept apart from the normal build because the flags differ.
.PARAMETER SkipBuild
  Reuse the binaries already in TargetDir (for re-running the checks).
#>
param([string]$OutDir = "", [string]$TargetDir = "", [switch]$SkipBuild)

$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot "package-checks.ps1")
if (-not $OutDir) { $OutDir = Join-Path $root "dist" }
if (-not $TargetDir) {
    $base = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root "target" }
    $TargetDir = Join-Path $base "package"
}

function Fail([string]$msg) { Write-Host "PACKAGE FAILED: $msg" -ForegroundColor Red; exit 1 }
function Step([string]$msg) { Write-Host "== $msg" }

# ---- versions ----------------------------------------------------------------------------------
$rootToml = Get-Content -Raw (Join-Path $root "Cargo.toml")
if ($rootToml -notmatch '(?ms)\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') { Fail "no workspace version in Cargo.toml" }
$version = $Matches[1]
$sidecarToml = Get-Content -Raw (Join-Path $root "crates\sidecar\Cargo.toml")
if ($sidecarToml -notmatch '(?m)^version\s*=\s*"([^"]+)"') { Fail "no version in crates\sidecar\Cargo.toml" }
if ($Matches[1] -ne $version) { Fail "crates\sidecar\Cargo.toml says version $($Matches[1]) but the workspace says $version; keep them equal" }
$zipName = "ViceTunes-v$version.zip"
Step "ViceTunes $version"

# ---- build -------------------------------------------------------------------------------------
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE ".cargo" }
$flags = @("-C", "target-feature=+crt-static",
    "--remap-path-prefix=$root=.",
    "--remap-path-prefix=$cargoHome=.cargo",
    "--remap-path-prefix=$env:USERPROFILE=~",
    "-C", 'link-arg=/PDBALTPATH:%_PDB%')
# RUSTFLAGS replaces .cargo\config.toml's flags, so crt-static is repeated above on purpose.
$env:RUSTFLAGS = ($flags | ForEach-Object { if ($_ -match '\s') { "`"$_`"" } else { $_ } }) -join " "
$env:CARGO_ENCODED_RUSTFLAGS = $null
# C code built by crates (aws-lc-sys) records its source path in __FILE__; trim it.
function Get-ShortPath([string]$p) { try { (New-Object -ComObject Scripting.FileSystemObject).GetFolder($p).ShortPath } catch { $p } }
$trim = @($cargoHome, $root, (Get-ShortPath $cargoHome), (Get-ShortPath $root)) | Select-Object -Unique
$env:CFLAGS = ($trim | ForEach-Object { "/d1trimfile:$_\" }) -join " "
$rel = Join-Path $TargetDir "release"
$sidecarTarget = Join-Path $TargetDir "sidecar"
if (-not $SkipBuild) {
    Push-Location $root
    try {
        Step "cargo build --release (vicetunes)"
        $env:CARGO_TARGET_DIR = $TargetDir
        $ErrorActionPreference = "Continue"
        & cargo build --release --locked -p vicetunes
        if ($LASTEXITCODE -ne 0) { Fail "cargo build failed" }
        # A separate build on purpose: the installer window uses the winit backend of Slint, and
        # building both in one command would give vicetunes.exe that backend as well.
        Step "cargo build --release (installer)"
        & cargo build --release --locked -p vicetunes-installer
        if ($LASTEXITCODE -ne 0) { Fail "installer build failed" }
        Step "cargo build --release (sidecar)"
        & cargo build --release --locked --manifest-path (Join-Path $root "crates\sidecar\Cargo.toml") --target-dir $sidecarTarget
        if ($LASTEXITCODE -ne 0) { Fail "sidecar build failed" }
        Step "third-party licence list"
        $tp = Join-Path $TargetDir "THIRD-PARTY.txt"
        & cargo run -q --release --locked -p third-party-licenses -- --out $tp --root vicetunes --root vicetunes-installer
        if ($LASTEXITCODE -ne 0) { Fail "licence list failed" }
        $ErrorActionPreference = "Stop"
    } finally { Pop-Location }
}
$srcApp = Join-Path $rel "vicetunes.exe"
$srcInstaller = Join-Path $rel "Install-ViceTunes.exe"
$srcInstallerConsole = Join-Path $rel "Install-ViceTunes-Console.exe"
$srcSidecar = Join-Path $sidecarTarget "release\vicetunes_sidecar.dll"
$srcThirdParty = Join-Path $TargetDir "THIRD-PARTY.txt"
foreach ($f in @($srcApp, $srcInstaller, $srcInstallerConsole, $srcSidecar, $srcThirdParty)) { if (-not (Test-Path $f)) { Fail "missing build output $f" } }

# ---- stage -------------------------------------------------------------------------------------
$stage = Join-Path $TargetDir "stage"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force (Join-Path $stage "app\LICENSES") | Out-Null
Copy-Item $srcInstaller (Join-Path $stage "Install-ViceTunes.exe")
Copy-Item $srcInstallerConsole (Join-Path $stage "Install-ViceTunes-Console.exe")
Copy-Item $srcSidecar (Join-Path $stage "ViceTunes.asi")
Copy-Item $srcSidecar (Join-Path $stage "ViceTunes.dll")
Copy-Item $srcApp (Join-Path $stage "app\vicetunes.exe")
Copy-Item (Join-Path $root "packaging\README FIRST.txt") $stage
Get-ChildItem (Join-Path $root "packaging\LICENSES") -File | Copy-Item -Destination (Join-Path $stage "app\LICENSES")
Copy-Item $srcThirdParty (Join-Path $stage "app\LICENSES\THIRD-PARTY.txt")

# ---- what must never be in there ---------------------------------------------------------------
function Get-Secrets {
    $secrets = New-Object System.Collections.Generic.List[string]
    $labels = New-Object System.Collections.Generic.List[string]
    # The Client ID in this machine's own ViceTunes settings (never printed).
    $cfg = Join-Path $env:APPDATA "ViceTunes\config.toml"
    if (Test-Path $cfg) {
        $m = [regex]::Match((Get-Content -Raw $cfg), '(?im)^\s*client_id\s*=\s*"([0-9a-f]{32})"')
        if ($m.Success) { $secrets.Add($m.Groups[1].Value); $labels.Add("this machine's Spotify Client ID") }
    }
    foreach ($pair in @(@($env:USERNAME, "the build machine's Windows user name"),
            @($root, "the repository path of the build machine"),
            @($env:USERPROFILE, "the user profile path of the build machine"),
            @($cargoHome, "the cargo folder of the build machine"))) {
        if ($pair[0] -and $pair[0].Length -ge 4) { $secrets.Add($pair[0]); $labels.Add($pair[1]) }
    }
    , @($secrets.ToArray(), $labels.ToArray())
}
$sec = Get-Secrets
Step "checking the staged files"
$problems = Test-ReleaseContents -Root $stage -Secrets $sec[0] -SecretLabels $sec[1]
if ($problems.Count) {
    $problems | ForEach-Object { Write-Host "  - $_" -ForegroundColor Red }
    Fail "the release would contain things that must not ship ($($problems.Count) problem(s)); no zip was written"
}

# ---- zip ---------------------------------------------------------------------------------------
New-Item -ItemType Directory -Force $OutDir | Out-Null
$zipPath = Join-Path $OutDir $zipName
Remove-Item -Force $zipPath -ErrorAction SilentlyContinue
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$stamp = [DateTimeOffset]::new(2026, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
$stageFull = (Resolve-Path $stage).Path.TrimEnd('\')
$entries = Get-ChildItem -LiteralPath $stageFull -Recurse -File |
    ForEach-Object { [pscustomobject]@{ Name = $_.FullName.Substring($stageFull.Length + 1).Replace('\', '/'); Path = $_.FullName } } |
    Sort-Object Name
$fs = [IO.File]::Open($zipPath, [IO.FileMode]::CreateNew)
try {
    $zip = New-Object IO.Compression.ZipArchive($fs, [IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($e in $entries) {
            $entry = $zip.CreateEntry($e.Name, [IO.Compression.CompressionLevel]::Optimal)
            $entry.LastWriteTime = $stamp
            $in = [IO.File]::OpenRead($e.Path)
            $out = $entry.Open()
            try { $in.CopyTo($out) } finally { $out.Dispose(); $in.Dispose() }
        }
    } finally { $zip.Dispose() }
} finally { $fs.Dispose() }

# ---- check the zip itself ----------------------------------------------------------------------
Step "checking the finished zip"
$verify = Join-Path $TargetDir "verify"
if (Test-Path $verify) { Remove-Item -Recurse -Force $verify }
[IO.Compression.ZipFile]::ExtractToDirectory($zipPath, $verify)
$problems = Test-ReleaseContents -Root $verify -Secrets $sec[0] -SecretLabels $sec[1]
if ($problems.Count) {
    Remove-Item -Force $zipPath
    $problems | ForEach-Object { Write-Host "  - $_" -ForegroundColor Red }
    Fail "the finished zip failed the checks; it was deleted"
}
# Every entry must be a plain forward-slash path.
$zr = [IO.Compression.ZipFile]::OpenRead($zipPath)
try { $names = @($zr.Entries | ForEach-Object { $_.FullName }) } finally { $zr.Dispose() }
if ($names | Where-Object { $_ -match '\\' -or $_.StartsWith('/') -or $_ -match '\.\.' }) { Remove-Item -Force $zipPath; Fail "the zip has a bad entry name" }
Remove-Item -Recurse -Force $verify

# ---- hashes ------------------------------------------------------------------------------------
$hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
$sumsPath = Join-Path $OutDir "SHA256SUMS.txt"
[IO.File]::WriteAllText($sumsPath, "$hash *$zipName`n", (New-Object Text.UTF8Encoding($false)))

Write-Host ""
Write-Host "Wrote $zipPath ($([Math]::Round((Get-Item $zipPath).Length / 1MB, 2)) MB)"
Write-Host "Wrote $sumsPath"
Write-Host "SHA-256  $hash"
Write-Host "Contents:"
foreach ($e in $entries) { Write-Host ("  {0,10:N0}  {1}" -f (Get-Item $e.Path).Length, $e.Name) }
Write-Host "Nothing was uploaded or published."
