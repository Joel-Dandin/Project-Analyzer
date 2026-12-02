[CmdletBinding(DefaultParameterSetName = 'Foreground')]
param(
    [Parameter(ParameterSetName = 'Detached')][switch]$Detach,
    [Parameter(ParameterSetName = 'Foreground')][string]$ResultFile,
    [Parameter(ParameterSetName = 'Status', Mandatory)][switch]$Status,
    [Parameter(ParameterSetName = 'Status')][ValidatePattern('^windows-\d{8}-\d{6}-[a-f0-9]{8}$')][string]$RunName,
    [Parameter(ParameterSetName = 'Status')][ValidateRange(1, 200)][int]$Tail = 15
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

if ($Status) {
    $runs = Join-Path $root 'target/validation'
    $run = if ($RunName) {
        Get-Item -LiteralPath (Join-Path $runs $RunName) -ErrorAction SilentlyContinue
    } else {
        Get-ChildItem -LiteralPath $runs -Directory -Filter 'windows-*' -ErrorAction SilentlyContinue |
            Sort-Object Name -Descending | Select-Object -First 1
    }
    if (-not $run -or -not $run.PSIsContainer) {
        Write-Output 'No matching detached Windows validation run.'
        return
    }
    Write-Output $run.FullName
    foreach ($name in @('stdout.log', 'stderr.log')) {
        $log = Join-Path $run.FullName $name
        if (Test-Path -LiteralPath $log -PathType Leaf) {
            Write-Output "--- $name (last $Tail lines) ---"
            Get-Content -LiteralPath $log -Tail $Tail
        }
    }
    $marker = Join-Path $run.FullName 'exit-code.txt'
    $pidFile = Join-Path $run.FullName 'pid.txt'
    if (Test-Path -LiteralPath $marker -PathType Leaf) {
        Write-Output "Exit code: $(Get-Content -LiteralPath $marker)"
    } elseif (Test-Path -LiteralPath $pidFile -PathType Leaf) {
        $workerId = [int](Get-Content -LiteralPath $pidFile)
        $worker = Get-Process -Id $workerId -ErrorAction SilentlyContinue
        if ($worker -and $worker.StartTime.ToUniversalTime() -le (Get-Item -LiteralPath $pidFile).LastWriteTimeUtc) {
            Write-Output "Running (PID $workerId)."
        } elseif (Test-Path -LiteralPath $marker -PathType Leaf) {
            Write-Output "Exit code: $(Get-Content -LiteralPath $marker)"
        } else {
            Write-Output 'Worker stopped without recording a result. Review the logs before retrying.'
        }
    } else {
        Write-Output 'Worker PID not recorded yet.'
    }
    return
}

if ($Detach) {
    $runName = 'windows-{0}-{1}' -f (Get-Date -Format 'yyyyMMdd-HHmmss'), ([guid]::NewGuid().ToString('N').Substring(0, 8))
    $run = Join-Path $root "target/validation/$runName"
    New-Item -ItemType Directory -Path $run | Out-Null
    $resultPath = Join-Path $run 'exit-code.txt'
    $process = Start-Process -FilePath (Get-Process -Id $PID).Path `
        -ArgumentList "-NoProfile -NonInteractive -File `"$PSCommandPath`" -ResultFile `"$resultPath`"" `
        -WorkingDirectory $root -WindowStyle Hidden -PassThru `
        -RedirectStandardOutput (Join-Path $run 'stdout.log') `
        -RedirectStandardError (Join-Path $run 'stderr.log')
    [IO.File]::WriteAllText((Join-Path $run 'pid.txt'), "$($process.Id)`n")
    Write-Output "Validation PID $($process.Id); logs and exit status: $run"
    return
}

if ($ResultFile) {
    $ResultFile = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($ResultFile)
}

function Invoke-CargoStep([string[]]$Arguments) {
    Write-Host "> cargo $($Arguments -join ' ')"
    & cargo @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "cargo $($Arguments -join ' ') exited with $LASTEXITCODE"
    }
}

$result = 1
Push-Location $root
try {
    Invoke-CargoStep @('fmt', '--all', '--', '--check')
    Invoke-CargoStep @('test', '--locked')
    Invoke-CargoStep @('test', '--locked', '--no-default-features')
    Invoke-CargoStep @('clippy', '--locked', '--all-targets', '--', '-D', 'warnings')
    Invoke-CargoStep @('build', '--locked', '--release')
    $result = 0
} catch {
    [Console]::Error.WriteLine($_.ToString())
} finally {
    Pop-Location
    if ($ResultFile) {
        # Publish only on a recorded success or failure; each detached run has its own directory.
        [IO.File]::WriteAllText("$ResultFile.tmp", "$result`n")
        [IO.File]::Move("$ResultFile.tmp", $ResultFile)
    }
}
exit $result
