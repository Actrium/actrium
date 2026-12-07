<#
.SYNOPSIS
  Launches the Actrium Windows client from source or a portable build.

.DESCRIPTION
  Builds the native Rust library and starts the Windows desktop project in
  Release mode when no portable directory is supplied.
  ACTRIUM_WINDOWS_CORE_BINDGEN can point to the patched Core C# generator
  described in windows/tests/ffi/README.md to include ACTR package loading.
  ACTRIUM_WINDOWS_RUNTIME_BINDGEN includes Realm admission using libactr.

.PARAMETER PortableDirectory
  Directory containing an already built Actrium.exe. Starts it directly.

.PARAMETER AppArguments
  Remaining arguments forwarded to Actrium in either mode.

.EXAMPLE
  .\scripts\actrium\run-windows.ps1 --url https://example.com

.EXAMPLE
  pwsh -File scripts/actrium/run-windows.ps1 -PortableDirectory target/actrium-portable
#>

[CmdletBinding(PositionalBinding = $false)]
param(
    [ValidateNotNullOrEmpty()] [string] $PortableDirectory,
    [Parameter(ValueFromRemainingArguments = $true)] [string[]] $AppArguments
)

$ErrorActionPreference = 'Stop'

if ($PSBoundParameters.ContainsKey('PortableDirectory')) {
    $executable = Join-Path $PortableDirectory 'Actrium.exe'
    if (-not (Test-Path -LiteralPath $executable -PathType Leaf)) {
        throw "Actrium.exe is missing from '$PortableDirectory'."
    }

    & $executable @AppArguments
    exit $LASTEXITCODE
}

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$targetDirectory = Join-Path $repoRoot 'target'
$project = Join-Path $repoRoot 'windows\Actrium.Windows.csproj'
$nativeLibrary = Join-Path $targetDirectory 'release\actrium_core.dll'
$stagedLibrary = Join-Path $repoRoot 'windows\native\actrium_core.dll'
$cargo = (Get-Command cargo.exe -CommandType Application).Source
$dotnet = (Get-Command dotnet.exe -CommandType Application).Source
$runtimeBindgen = $env:ACTRIUM_WINDOWS_RUNTIME_BINDGEN
if ($runtimeBindgen -and -not $env:ACTRIUM_WINDOWS_CORE_BINDGEN) {
    throw 'Realm admission requires both Core and runtime binding generators.'
}

Push-Location -LiteralPath $repoRoot
try {
    $cargoArgs = @('build', '--locked', '--release', '--package', 'actrium-core', '--lib', '--target-dir', $targetDirectory)
    if ($runtimeBindgen) {
        $cargoArgs += '--package', 'libactr'
    }
    & $cargo @cargoArgs
    if ($LASTEXITCODE -ne 0) {
        throw "Actrium core build failed with exit code $LASTEXITCODE."
    }

    Copy-Item -LiteralPath $nativeLibrary -Destination $stagedLibrary -Force

    $dotnetArgs = @('run', '--project', $project, '--configuration', 'Release')
    if ($env:ACTRIUM_WINDOWS_CORE_BINDGEN) {
        $bindings = Join-Path $targetDirectory 'windows-bindgen/client-core'
        $bindingArgs = @('--no-format', '--out-dir', $bindings,
            '--config', (Join-Path $repoRoot 'windows/tests/ffi/core-bindings.toml'),
            (Join-Path $repoRoot 'crates/actrium-core/src/actrium_core.udl'))
        & $env:ACTRIUM_WINDOWS_CORE_BINDGEN @bindingArgs
        if ($LASTEXITCODE -ne 0) {
            throw "ACTR binding generation failed with exit code $LASTEXITCODE."
        }
        $dotnetArgs += "-p:CoreBindingsFile=$bindings/actrium_core.cs"
    }

    if ($runtimeBindgen) {
        $runtimeLibrary = Join-Path $targetDirectory 'release/actr.dll'
        $bindings = Join-Path $targetDirectory 'windows-bindgen/client-runtime'
        $bindingArgs = @('--library', '--crate', 'actr', '--no-format', '--out-dir', $bindings,
            '--config', (Join-Path $repoRoot 'windows/tests/ffi/runtime-bindings.toml'), $runtimeLibrary)
        & $runtimeBindgen @bindingArgs
        if ($LASTEXITCODE -ne 0) {
            throw "ACTR runtime binding generation failed with exit code $LASTEXITCODE."
        }
        Copy-Item -LiteralPath $runtimeLibrary -Destination (Join-Path $repoRoot 'windows/native/actr.dll') -Force
        $dotnetArgs += "-p:RuntimeBindingsFile=$bindings/actr.cs"
    }

    & $dotnet @dotnetArgs -- @AppArguments
    if ($LASTEXITCODE -ne 0) {
        throw "Actrium Windows exited with code $LASTEXITCODE."
    }
}
finally {
    Pop-Location
}
