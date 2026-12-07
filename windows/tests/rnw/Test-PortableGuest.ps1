param(
    [Parameter(Mandatory)] [string] $Archive,
    [Parameter(Mandatory)] [string] $WorkDirectory
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../../..')).Path
$archivePath = (Resolve-Path -LiteralPath $Archive).Path
$work = (New-Item -Path $WorkDirectory -ItemType Directory).FullName
$app = Join-Path $work 'app'
$fixtures = Join-Path $work 'fixtures'
$profile = (New-Item -Path (Join-Path $work 'profile') -ItemType Directory).FullName

Expand-Archive -LiteralPath $archivePath -DestinationPath $app
Push-Location -LiteralPath $work
try {
    & bun (Join-Path $repo 'packages/keel/src/cli/bin.ts') build (Join-Path $PSScriptRoot 'guest.tsx') `
        --contract (Join-Path $PSScriptRoot 'guest-contract.ts') --outfile workload/guest.js `
        --v1-capability-manifest workload/capabilities.json
    if ($LASTEXITCODE -ne 0) { throw "Keel fixture build exited with $LASTEXITCODE." }
    & node (Join-Path $repo 'windows/tests/ffi/make-fixtures.cjs') $fixtures workload/guest.js workload/capabilities.json
    if ($LASTEXITCODE -ne 0) { throw "Fixture signing exited with $LASTEXITCODE." }
}
finally {
    Pop-Location
}

$guest = Join-Path $work 'echo-front.actr'
Copy-Item -LiteralPath (Join-Path $fixtures 'echo-front.zip') -Destination $guest
$key = [Convert]::ToBase64String([IO.File]::ReadAllBytes((Join-Path $fixtures 'package-key.bin')))
ConvertTo-Json -InputObject @(@{ public_key = $key }) | Set-Content -LiteralPath (Join-Path $profile 'trusted-keys.json')

$start = [Diagnostics.ProcessStartInfo]::new((Join-Path $app 'Actrium.exe'))
$start.WorkingDirectory = $app
$start.UseShellExecute = $false
$null = $start.Environment.Remove('ACTRIUM_WINDOWS_RNW_HELPER')
foreach ($argument in '--user-data-root', $profile, '--url', $guest) {
    $start.ArgumentList.Add($argument)
}
$process = [Diagnostics.Process]::Start($start)
try {
    $deadline = [Diagnostics.Stopwatch]::StartNew()
    do {
        $process.Refresh()
        if ($process.HasExited) { throw "Packaged Actrium.exe exited with $($process.ExitCode)." }
        # MainForm adopts the signed package title only after the renderer reports its first frame.
        if ($process.MainWindowTitle.StartsWith('Echo', [StringComparison]::Ordinal)) {
            Write-Host '[ok] The extracted portable app rendered the signed Guest'
            return
        }
        Start-Sleep -Milliseconds 250
    } while ($deadline.Elapsed -lt [TimeSpan]::FromSeconds(60))
    throw "The packaged app did not render the signed Guest. Last window title: '$($process.MainWindowTitle)'."
}
finally {
    if (!$process.HasExited -and (!$process.CloseMainWindow() -or !$process.WaitForExit(10000))) {
        $process.Kill($true)
        $process.WaitForExit()
    }
    $process.Dispose()
}
