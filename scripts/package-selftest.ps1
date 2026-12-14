<#
.SYNOPSIS
  Proves that the release checks in package-checks.ps1 refuse what they must refuse. Builds a small
  fake release in a temp folder, adds one bad thing at a time, and expects a failure each time.
  Exit code 0 = all checks behave. Needs no build and touches nothing outside $env:TEMP.
#>
$ErrorActionPreference = "Stop"
. (Join-Path $PSScriptRoot "package-checks.ps1")
$root = Join-Path ([IO.Path]::GetTempPath()) ("vt-package-selftest-" + [Guid]::NewGuid().ToString("N"))
$failures = 0

function New-FakeRelease([string]$dir) {
    New-Item -ItemType Directory -Force (Join-Path $dir "app\LICENSES") | Out-Null
    # A tiny but valid PE file that imports only KERNEL32.dll is built by hand below.
    $pe = New-FakePe @('KERNEL32.dll')
    [IO.File]::WriteAllBytes((Join-Path $dir "ViceTunes.asi"), $pe)
    [IO.File]::WriteAllBytes((Join-Path $dir "ViceTunes.dll"), $pe)
    $installer = New-FakePe @('KERNEL32.dll', 'USER32.dll', 'api-ms-win-core-synch-l1-2-0.dll')
    [IO.File]::WriteAllBytes((Join-Path $dir "Install-ViceTunes.exe"), $installer)
    [IO.File]::WriteAllBytes((Join-Path $dir "Install-ViceTunes-Console.exe"), $installer)
    [IO.File]::WriteAllBytes((Join-Path $dir "app\vicetunes.exe"), [byte[]](1..64))
    Set-Content (Join-Path $dir "README FIRST.txt") "read me"
    foreach ($n in $script:AllowedLicenses) { Set-Content (Join-Path $dir "app\LICENSES\$n") "licence" }
}

function New-FakePe([string[]]$imports) {
    # One section at file offset 0x200 / RVA 0x1000 holding the import descriptors and names.
    $b = New-Object byte[] 0x600
    $b[0] = 0x4D; $b[1] = 0x5A
    [BitConverter]::GetBytes([int]0x80).CopyTo($b, 0x3C)
    $pe = 0x80
    $b[$pe] = 0x50; $b[$pe + 1] = 0x45
    [BitConverter]::GetBytes([uint16]1).CopyTo($b, $pe + 6)        # sections
    [BitConverter]::GetBytes([uint16]240).CopyTo($b, $pe + 20)     # optional header size
    $opt = $pe + 24
    [BitConverter]::GetBytes([uint16]0x20B).CopyTo($b, $opt)
    [BitConverter]::GetBytes([uint32]0x1000).CopyTo($b, $opt + 112 + 8)   # import directory RVA
    $sec = $opt + 240
    [BitConverter]::GetBytes([uint32]0x400).CopyTo($b, $sec + 8)      # virtual size
    [BitConverter]::GetBytes([uint32]0x1000).CopyTo($b, $sec + 12)    # RVA
    [BitConverter]::GetBytes([uint32]0x400).CopyTo($b, $sec + 16)     # raw size
    [BitConverter]::GetBytes([uint32]0x200).CopyTo($b, $sec + 20)     # raw pointer
    $desc = 0x200
    $nameAt = 0x200 + 20 * ($imports.Count + 1)
    foreach ($n in $imports) {
        $rva = 0x1000 + ($nameAt - 0x200)
        [BitConverter]::GetBytes([uint32]$rva).CopyTo($b, $desc + 12)
        [Text.Encoding]::ASCII.GetBytes($n).CopyTo($b, $nameAt)
        $nameAt += $n.Length + 1
        $desc += 20
    }
    , $b
}

function Expect([string]$what, [scriptblock]$mutate, [string]$expectPattern, [string[]]$secrets = @(), [string[]]$labels = @()) {
    $dir = Join-Path $root ([Guid]::NewGuid().ToString("N"))
    New-FakeRelease $dir
    & $mutate $dir
    $problems = Test-ReleaseContents -Root $dir -Secrets $secrets -SecretLabels $labels
    $joined = ($problems -join "`n")
    if ($expectPattern -eq "") {
        if ($problems.Count) { Write-Host "FAIL  $what : expected no problems, got: $joined"; $script:failures++ } else { Write-Host "ok    $what" }
    } elseif ($joined -match $expectPattern) {
        Write-Host "ok    $what"
    } else {
        Write-Host "FAIL  $what : expected a problem matching '$expectPattern', got: $(if ($joined) { $joined } else { '(none)' })"; $script:failures++
    }
    foreach ($s in $secrets) { if ($s -and $joined.Contains($s)) { Write-Host "FAIL  $what : a secret was printed in a message"; $script:failures++ } }
}

try {
    Expect "a clean release passes" { param($d) } ""
    Expect "a .pdb file" { param($d) Set-Content "$d\app\vicetunes.pdb" "x" } "forbidden file.*vicetunes\.pdb"
    Expect "an .exp file" { param($d) Set-Content "$d\vicetunes_sidecar.exp" "x" } "forbidden file"
    Expect "vodka.exe" { param($d) Set-Content "$d\vodka.exe" "x" } "forbidden file.*vodka\.exe"
    Expect "larp.exe" { param($d) Set-Content "$d\app\larp.exe" "x" } "forbidden file"
    Expect "SDL3.dll" { param($d) Set-Content "$d\SDL3.dll" "x" } "forbidden file"
    Expect "an rpf archive" { param($d) Set-Content "$d\x.rpf" "x" } "forbidden file"
    Expect "tokens.bin" { param($d) Set-Content "$d\app\tokens.bin" "x" } "forbidden file"
    Expect "librespot credentials" { param($d) Set-Content "$d\app\librespot-creds.bin" "x" } "forbidden file"
    Expect "a config.toml" { param($d) Set-Content "$d\app\config.toml" "x" } "forbidden file"
    Expect "a .env file" { param($d) Set-Content "$d\.env" "x" } "forbidden file"
    Expect "a log file" { param($d) Set-Content "$d\shim.log" "x" } "forbidden file"
    Expect "an unknown extra file" { param($d) Set-Content "$d\notes.txt" "x" } "not on the release list"
    Expect "a missing plugin" { param($d) Remove-Item "$d\ViceTunes.dll" } "missing from the release: ViceTunes.dll"
    Expect "a missing licence" { param($d) Remove-Item "$d\app\LICENSES\MPL-2.0.txt" } "missing from the release: app/LICENSES/MPL-2.0.txt"
    Expect "asi and dll that differ" { param($d) [IO.File]::WriteAllBytes("$d\ViceTunes.dll", (New-FakePe @('KERNEL32.dll', 'USER32.dll'))) } "not identical"
    Expect "a plugin that imports ntdll" {
        param($d) $p = New-FakePe @('KERNEL32.dll', 'ntdll.dll'); [IO.File]::WriteAllBytes("$d\ViceTunes.asi", $p); [IO.File]::WriteAllBytes("$d\ViceTunes.dll", $p)
    } "imports more than kernel32/user32: NTDLL\.DLL"
    Expect "a plugin that imports a runtime DLL" {
        param($d) $p = New-FakePe @('KERNEL32.dll', 'VCRUNTIME140.dll'); [IO.File]::WriteAllBytes("$d\ViceTunes.asi", $p); [IO.File]::WriteAllBytes("$d\ViceTunes.dll", $p)
    } "VCRUNTIME140"
    Expect "a missing console installer" { param($d) Remove-Item "$d\Install-ViceTunes-Console.exe" } "missing from the release: Install-ViceTunes-Console.exe"
    Expect "an installer that imports the network stack" {
        param($d) $p = New-FakePe @('KERNEL32.dll', 'WININET.dll'); [IO.File]::WriteAllBytes("$d\Install-ViceTunes.exe", $p)
    } "Install-ViceTunes\.exe imports DLLs that are not on the list: WININET\.DLL"
    Expect "a console installer that imports a runtime DLL" {
        param($d) $p = New-FakePe @('KERNEL32.dll', 'VCRUNTIME140.dll'); [IO.File]::WriteAllBytes("$d\Install-ViceTunes-Console.exe", $p)
    } "Install-ViceTunes-Console\.exe imports DLLs that are not on the list: VCRUNTIME140"
    Expect "an installer that grew too big" {
        param($d) $p = (New-FakePe @('KERNEL32.dll')) + (New-Object byte[] (21MB)); [IO.File]::WriteAllBytes("$d\Install-ViceTunes.exe", $p)
    } "Install-ViceTunes\.exe is bigger than expected"
    Expect "an installer that is not a program" { param($d) [IO.File]::WriteAllBytes("$d\Install-ViceTunes.exe", [byte[]](1..64)) } "cannot read the imports of Install-ViceTunes\.exe"
    Expect "a Client ID assignment in text" { param($d) Set-Content "$d\README FIRST.txt" 'client_id = "0123456789abcdef0123456789abcdef"' } "Client ID assignment"
    Expect "a Client ID assignment inside a binary" {
        param($d) [IO.File]::WriteAllBytes("$d\app\vicetunes.exe", [byte[]](1..40) + [Text.Encoding]::ASCII.GetBytes('client_id: 0123456789abcdef0123456789abcdef') + [byte[]](1..40))
    } "app/vicetunes\.exe contains a Spotify Client ID assignment"
    Expect "the local Client ID as a bare string" {
        param($d) Set-Content "$d\app\LICENSES\README.txt" 'abc 1f2e3d4c5b6a79881f2e3d4c5b6a7988 def'
    } "contains this machine's Spotify Client ID" @('1f2e3d4c5b6a79881f2e3d4c5b6a7988') @("this machine's Spotify Client ID")
    Expect "the local Client ID in wide characters" {
        param($d) [IO.File]::WriteAllBytes("$d\Install-ViceTunes.exe", [Text.Encoding]::Unicode.GetBytes('x 1F2E3D4C5B6A79881F2E3D4C5B6A7988 y'))
    } "this machine's Spotify Client ID \(wide text\)" @('1f2e3d4c5b6a79881f2e3d4c5b6a7988') @("this machine's Spotify Client ID")
    Expect "the build user's name" { param($d) Set-Content "$d\app\LICENSES\README.txt" 'built in C:\Users\Zebediah Quux\src' } "Windows user name" @('Zebediah Quux') @("the build machine's Windows user name")
    Expect "a private key" { param($d) Set-Content "$d\README FIRST.txt" '-----BEGIN RSA PRIVATE KEY-----' } "private key"
    Expect "a GitHub token" { param($d) Set-Content "$d\README FIRST.txt" ('ghp_' + ('A' * 36)) } "GitHub token"
} finally {
    Remove-Item -Recurse -Force $root -ErrorAction SilentlyContinue
}
if ($failures) { Write-Host "$failures check(s) misbehaved"; exit 1 }
Write-Host "all release checks behave"
