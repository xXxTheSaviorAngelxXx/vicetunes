# Start the test player with the same game-process lifetime as the installed plugin.
param(
    [Parameter(Mandatory)][string]$Runner,
    [Parameter(Mandatory)][string]$Player,
    [Parameter(Mandatory)][string]$WebDataDir,
    [int]$TimeoutSeconds = 900
)
$ErrorActionPreference = 'Stop'
$deadline = [DateTime]::UtcNow.AddSeconds($TimeoutSeconds)
$name = [IO.Path]::GetFileNameWithoutExtension($Runner)
# The launcher also runs a short-lived copy of the runner before Play.
# Keep polling until the same process has survived startup. Wait on the
# process object so a recycled PID cannot satisfy the check.
$game = $null
while ([DateTime]::UtcNow -lt $deadline) {
    $candidate = Get-Process -Name $name -ErrorAction SilentlyContinue |
        Where-Object Path -eq $Runner | Sort-Object StartTime | Select-Object -First 1
    if ($candidate) {
        try {
            if (!$candidate.WaitForExit(3000)) {
                $game = $candidate
                break
            }
        } catch [System.InvalidOperationException] {
            # The process disappeared between enumeration and opening its handle.
        }
        continue
    }
    Start-Sleep -Milliseconds 250
}
if (!$game) { throw "Timed out waiting for $Runner" }

$root = Split-Path -Parent $Player
$arguments = @('--parent-pid', $game.Id, '--web-data-dir', ('"' + $WebDataDir + '"'))
$playerProcess = Start-Process -FilePath $Player -ArgumentList $arguments -WorkingDirectory $root -WindowStyle Hidden -PassThru `
    -RedirectStandardOutput "$root\web.log" -RedirectStandardError "$root\web-error.log"
# Cover a fast game exit before the player could open its parent handle.
while (!$playerProcess.HasExited -and !$game.WaitForExit(500)) {}
if (!$playerProcess.WaitForExit(5000)) {
    Stop-Process -InputObject $playerProcess
}
