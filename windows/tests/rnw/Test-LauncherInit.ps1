$ErrorActionPreference = 'Stop'
$root = Join-Path $env:TEMP ([guid]::NewGuid().ToString())
$oldPath = $env:PATH
$oldHelper = $env:ACTRIUM_WINDOWS_RNW_HELPER
function Assert-LauncherStops([string[]] $options, [string] $expected) {
    try { & $launcher @options }
    catch {
        if ($_.Exception.Message -ne $expected) { throw }
        return
    }
    throw "Expected launcher to stop with '$expected'."
}

try {
    $scripts = New-Item -ItemType Directory -Path "$root/scripts/actrium" -Force
    $renderer = New-Item -ItemType Directory -Path "$root/windows/rnw" -Force
    $launcher = Join-Path $scripts.FullName 'run-windows.ps1'
    Copy-Item "$PSScriptRoot/../../../scripts/actrium/run-windows.ps1" $launcher
    foreach ($name in 'core-patched', 'runtime-patched') {
        New-Item -ItemType File -Path "$root/target/windows-bindgen/$name/bin/uniffi-bindgen-cs.exe" -Force | Out-Null
    }
    $env:PATH = "$root;$oldPath"
    $env:ACTRIUM_WINDOWS_RNW_HELPER = "$root/unused.exe"
    Set-Content "$root/npx.cmd" '@echo %* > install.txt' -Encoding ascii
    Set-Content (Join-Path $renderer.FullName 'Build.ps1') @'
param([switch] $Incremental, [switch] $Force)
if (!$Force -or ($appArguments -join ' ') -ne '--url about:history') { throw 'Unexpected launcher arguments' }
throw 'Renderer reached'
'@
    Assert-LauncherStops @('--init', '--', '--url', 'about:history') 'Renderer reached'
    if ((Get-Content "$root/install.txt").Trim() -ne '--yes pnpm@9.15.9 --filter @actrium/runtime install --frozen-lockfile') {
        throw 'Unexpected runtime install'
    }

    Set-Content "$root/npx.cmd" '@exit /b 17' -Encoding ascii
    Assert-LauncherStops @('--init') 'npx.cmd failed with exit code 17.'
    Assert-LauncherStops @('-PortableDirectory', $root, '--init') '--init requires a source build.'
    Assert-LauncherStops @('--init', '--portable-dir', $root) 'Pass --portable-dir first when launching a portable build.'
    Assert-LauncherStops @('-RebuildRenderer', '--', '--url', 'about:history') 'Renderer reached'
}
finally {
    $env:PATH = $oldPath
    $env:ACTRIUM_WINDOWS_RNW_HELPER = $oldHelper
    Remove-Item -LiteralPath $root -Recurse -Force
}
