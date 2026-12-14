<#
.SYNOPSIS
  Adds our build of Vodka to a finished release zip, in the folder "Vodka 0.7.2 with ViceTunes", and
  writes SHA256SUMS.txt again. Run scripts\package.ps1 first. Nothing is uploaded.
.PARAMETER RunnerExe
  The built vodka.exe.
.PARAMETER RunnerSource
  The Vodka source folder it was built from (for the licence files).
#>
param([Parameter(Mandatory)][string]$Zip, [Parameter(Mandatory)][string]$RunnerExe,
    [Parameter(Mandatory)][string]$RunnerSource, [string]$Folder = "Vodka 0.7.2 with ViceTunes")
$ErrorActionPreference = "Stop"
$root = Split-Path -Parent $PSScriptRoot
. (Join-Path $PSScriptRoot "package-checks.ps1")
$latin = ConvertTo-LatinText ([IO.File]::ReadAllBytes($RunnerExe))
foreach ($private in @($env:USERNAME, $env:USERPROFILE)) {
    if (Find-NeedleHits $latin $private) { throw "vodka.exe contains a private name or path of this PC" }
}
$files = [ordered]@{
    "vodka.exe"         = $RunnerExe
    "READ ME.txt"       = Join-Path $root "packaging\vodka\READ ME.txt"
    "LICENSE.txt"       = Join-Path $RunnerSource "LICENSE"
    "LICENSE-radio.txt" = Join-Path $RunnerSource "third-party\c4k3ss-spotify-radio\COPYING"
    "LICENSE-Inter.txt" = Join-Path $RunnerSource "crates\larp-gpu\assets\phone-label\OFL-Inter.txt"
}
Add-Type -AssemblyName System.IO.Compression, System.IO.Compression.FileSystem
$Zip = (Resolve-Path $Zip).Path
$archive = [IO.Compression.ZipFile]::Open($Zip, [IO.Compression.ZipArchiveMode]::Update)
try {
    foreach ($name in $files.Keys) {
        $at = "$Folder/$name"
        $old = $archive.GetEntry($at); if ($old) { $old.Delete() }
        [void][IO.Compression.ZipFileExtensions]::CreateEntryFromFile($archive, $files[$name], $at, [IO.Compression.CompressionLevel]::Optimal)
    }
} finally { $archive.Dispose() }
$hash = (Get-FileHash -LiteralPath $Zip -Algorithm SHA256).Hash.ToLowerInvariant()
[IO.File]::WriteAllText((Join-Path (Split-Path $Zip) "SHA256SUMS.txt"), "$hash *$(Split-Path $Zip -Leaf)`n", (New-Object Text.UTF8Encoding($false)))
Write-Host "Added '$Folder'. SHA-256 $hash"
