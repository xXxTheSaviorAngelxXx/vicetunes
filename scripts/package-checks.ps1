<#
.SYNOPSIS
  The release-zip safety checks, used by package.ps1 and exercised by package-selftest.ps1.
  Dot-source this file; it defines functions only and touches nothing.
#>

# Exactly these paths (relative to the zip root, forward slashes) may be in a release.
$script:AllowedFiles = @(
    'Install-ViceTunes.exe', 'Install-ViceTunes-Console.exe', 'ViceTunes.asi', 'ViceTunes.dll', 'README FIRST.txt',
    'app/vicetunes.exe'
)
# The installer (a window, plus the same program as a console twin) may use only these system DLLs,
# all part of Windows itself: the window system, COM for the folder picker, and the C runtime stubs.
# api-ms-win-* are the Windows API sets. Anything else (a network library, a crypto DLL, a runtime
# that is not installed everywhere) fails the release.
$script:InstallerAllowedImports = @(
    'KERNEL32.DLL', 'USER32.DLL', 'ADVAPI32.DLL', 'SHELL32.DLL', 'OLE32.DLL', 'OLEAUT32.DLL', 'COMBASE.DLL',
    'GDI32.DLL', 'COMCTL32.DLL', 'SHLWAPI.DLL', 'DWMAPI.DLL', 'DWRITE.DLL', 'IMM32.DLL', 'UXTHEME.DLL',
    'NTDLL.DLL', 'BCRYPTPRIMITIVES.DLL'
)
# The installer is a small program; a jump in size means something unexpected got in.
$script:InstallerMaxBytes = 20MB
$script:InstallerConsoleMaxBytes = 4MB
$script:AllowedLicenses = @(
    'README.txt', 'ViceTunes-LICENSE.txt', 'ViceTunes-protocol-MIT.txt', 'MPL-2.0.txt', 'Slint-NOTICE.txt', 'Slint-Royalty-free-2.0.md',
    'Fonts-OFL-Inter.txt', 'Fonts-OFL-SpaceGrotesk.txt', 'THIRD-PARTY.txt'
)

# Names that must never ship, whatever the folder: debug symbols and build leftovers, game and
# runner files, and credentials.
$script:ForbiddenNames = @(
    '\.(pdb|exp|lib|obj|ilk|rlib|rmeta|d|ipdb|iobj)$',
    '^(vodka|larp|larpcity|gimzzy|cnf|victory|darner|vicehook|vise)[^/]*\.(exe|dll|asi)$',
    '^game_?[^/]*\.exe$', '^gta[^/]*\.(exe|dll)$', '\.rpf$',
    '^(sdl3|d3d12|dxgi|dxcompiler|dxil|nvngx[^/]*|amd_fidelityfx[^/]*|dlss[^/]*|xess[^/]*|libxess[^/]*|agility)\.dll$',
    '^(tokens\.bin|librespot-creds[^/]*|credentials[^/]*|id_rsa[^/]*|\.env|\.env\..*)$',
    '\.(pem|key|pfx|p12|kdbx|token|secret)$',
    '(^|/)config\.toml$', '(^|/)(webplayer-profile|librespot)(/|$)', '(^|/)\.git', '\.log$'
)

# Text that must not appear inside any shipped file.
$script:ForbiddenText = @(
    @{ Name = 'a Spotify Client ID assignment'; Pattern = '(?i)client[_ -]?id["'' :=\]]{1,6}[0-9a-f]{32}\b' },
    @{ Name = 'a client secret'; Pattern = '(?i)client[_ -]?secret["'' :=\]]{1,6}[0-9a-z]{20,}' },
    @{ Name = 'a private key'; Pattern = '-----BEGIN [A-Z ]*PRIVATE KEY-----' },
    @{ Name = 'a GitHub token'; Pattern = '\b(ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,}' },
    @{ Name = 'an access key'; Pattern = '\bAKIA[0-9A-Z]{16}\b' }
)

function ConvertTo-LatinText([byte[]]$bytes) {
    [Text.Encoding]::GetEncoding(28591).GetString($bytes)
}

function Find-NeedleHits([string]$latin, [string]$needle) {
    # The needle as UTF-8/ASCII and as UTF-16LE (how Windows binaries store wide strings).
    $enc = [Text.Encoding]::GetEncoding(28591)
    $ascii = $enc.GetString([Text.Encoding]::UTF8.GetBytes($needle))
    $wide = $enc.GetString([Text.Encoding]::Unicode.GetBytes($needle))
    $hits = @()
    if ($latin.IndexOf($ascii, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $hits += 'text' }
    if ($latin.IndexOf($wide, [StringComparison]::OrdinalIgnoreCase) -ge 0) { $hits += 'wide text' }
    $hits
}

function Get-PeImports([string]$path) {
    # Names of the DLLs a PE file imports (normal and delay-load), without a Windows SDK.
    $b = [IO.File]::ReadAllBytes($path)
    if ($b.Length -lt 0x40 -or $b[0] -ne 0x4D -or $b[1] -ne 0x5A) { throw "$path is not a PE file" }
    $pe = [BitConverter]::ToInt32($b, 0x3C)
    $nsec = [BitConverter]::ToUInt16($b, $pe + 6)
    $optSize = [BitConverter]::ToUInt16($b, $pe + 20)
    $opt = $pe + 24
    if ([BitConverter]::ToUInt16($b, $opt) -ne 0x20B) { throw "$path is not a 64-bit PE file" }
    $secs = @()
    for ($i = 0; $i -lt $nsec; $i++) {
        $s = $opt + $optSize + 40 * $i
        $secs += , @([BitConverter]::ToUInt32($b, $s + 12), [BitConverter]::ToUInt32($b, $s + 8), [BitConverter]::ToUInt32($b, $s + 16), [BitConverter]::ToUInt32($b, $s + 20))
    }
    function ToOffset([uint32]$rva) {
        foreach ($s in $secs) {
            $size = [Math]::Max($s[1], $s[2])
            if ($rva -ge $s[0] -and $rva -lt $s[0] + $size) { return [int]($rva - $s[0] + $s[3]) }
        }
        throw "bad RVA $rva"
    }
    function CString([int]$off) {
        $e = $off
        while ($b[$e] -ne 0) { $e++ }
        [Text.Encoding]::ASCII.GetString($b, $off, $e - $off)
    }
    $names = @()
    # (directory index, size of one descriptor, offset of the name field in it)
    foreach ($d in @(@(1, 20, 12), @(13, 32, 4))) {
        $rva = [BitConverter]::ToUInt32($b, $opt + 112 + 8 * $d[0])
        if ($rva -eq 0) { continue }
        $off = ToOffset $rva
        while ($true) {
            $nameRva = [BitConverter]::ToUInt32($b, $off + $d[2])
            if ($nameRva -eq 0) { break }
            $names += (CString (ToOffset $nameRva)).ToUpperInvariant()
            $off += $d[1]
        }
    }
    $names
}

function Test-ReleaseContents {
    <#
      Returns a list of problems (empty = fine) for the folder $Root, which holds what a release zip
      would contain. $Secrets are literal strings (a local Client ID, user name, repository path...)
      that must not appear anywhere inside any file; they are never put into a message.
    #>
    param([string]$Root, [string[]]$Secrets = @(), [string[]]$SecretLabels = @())
    $problems = New-Object System.Collections.Generic.List[string]
    $rootFull = (Resolve-Path -LiteralPath $Root).Path.TrimEnd('\')
    $files = Get-ChildItem -LiteralPath $rootFull -Recurse -File -Force
    $rels = @{}
    foreach ($f in $files) {
        $rel = $f.FullName.Substring($rootFull.Length + 1).Replace('\', '/')
        $rels[$rel] = $f
        $leaf = $f.Name.ToLowerInvariant()
        foreach ($rx in $script:ForbiddenNames) {
            if ($rel.ToLowerInvariant() -match $rx -or $leaf -match $rx) {
                $problems.Add("forbidden file in the release: $rel"); break
            }
        }
        $allowed = ($script:AllowedFiles -contains $rel) -or
            ($rel -like 'app/LICENSES/*' -and ($script:AllowedLicenses -contains $rel.Substring('app/LICENSES/'.Length)))
        if (-not $allowed) { $problems.Add("file that is not on the release list: $rel") }
    }
    foreach ($need in $script:AllowedFiles) {
        if (-not $rels.ContainsKey($need)) { $problems.Add("missing from the release: $need") }
    }
    foreach ($need in $script:AllowedLicenses) {
        if (-not $rels.ContainsKey("app/LICENSES/$need")) { $problems.Add("missing from the release: app/LICENSES/$need") }
    }
    # The two plugin names must be the same file.
    if ($rels.ContainsKey('ViceTunes.asi') -and $rels.ContainsKey('ViceTunes.dll')) {
        $h1 = (Get-FileHash -LiteralPath $rels['ViceTunes.asi'].FullName -Algorithm SHA256).Hash
        $h2 = (Get-FileHash -LiteralPath $rels['ViceTunes.dll'].FullName -Algorithm SHA256).Hash
        if ($h1 -ne $h2) { $problems.Add('ViceTunes.asi and ViceTunes.dll are not identical') }
        # Only kernel32 and user32 (the sidecar's rule); the whole point is no other dependencies.
        try {
            $bad = @(Get-PeImports $rels['ViceTunes.asi'].FullName | Where-Object { $_ -notin @('KERNEL32.DLL', 'USER32.DLL') })
            if ($bad.Count) { $problems.Add("ViceTunes.asi imports more than kernel32/user32: $($bad -join ', ')") }
        } catch { $problems.Add("cannot read the imports of ViceTunes.asi: $($_.Exception.Message)") }
    }
    foreach ($pair in @(@('Install-ViceTunes.exe', $script:InstallerMaxBytes), @('Install-ViceTunes-Console.exe', $script:InstallerConsoleMaxBytes))) {
        $name = $pair[0]
        if (-not $rels.ContainsKey($name)) { continue }
        if ($rels[$name].Length -gt $pair[1]) {
            $problems.Add("$name is bigger than expected ($([Math]::Round($rels[$name].Length / 1MB, 2)) MB, limit $([Math]::Round($pair[1] / 1MB, 2)) MB)")
        }
        try {
            $bad = @(Get-PeImports $rels[$name].FullName | Where-Object { $_ -notin $script:InstallerAllowedImports -and $_ -notlike 'API-MS-WIN-*' })
            if ($bad.Count) { $problems.Add("$name imports DLLs that are not on the list: $(($bad | Select-Object -Unique) -join ', ')") }
        } catch { $problems.Add("cannot read the imports of ${name}: $($_.Exception.Message)") }
    }
    # File contents.
    $regexes = $script:ForbiddenText | ForEach-Object { @{ Name = $_.Name; Rx = New-Object Text.RegularExpressions.Regex($_.Pattern, 'Compiled') } }
    foreach ($rel in ($rels.Keys | Sort-Object)) {
        $bytes = [IO.File]::ReadAllBytes($rels[$rel].FullName)
        $latin = ConvertTo-LatinText $bytes
        for ($i = 0; $i -lt $Secrets.Count; $i++) {
            if (-not $Secrets[$i]) { continue }
            $hit = Find-NeedleHits $latin $Secrets[$i]
            if ($hit.Count) {
                $label = if ($i -lt $SecretLabels.Count) { $SecretLabels[$i] } else { "secret #$i" }
                $problems.Add("$rel contains $label ($($hit -join ', '))")
            }
        }
        foreach ($r in $regexes) {
            if ($r.Rx.IsMatch($latin)) { $problems.Add("$rel contains $($r.Name)") }
        }
    }
    , $problems.ToArray()
}
