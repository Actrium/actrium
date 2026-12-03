<#
.SYNOPSIS
  Builds and launches the Actrium Windows client.

.DESCRIPTION
  Builds the native Rust library and starts the Windows desktop project in
  Release mode. Arguments are forwarded to Actrium.

.EXAMPLE
  .\scripts\actrium\run-windows.ps1 --url https://example.com
#>

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$targetDirectory = Join-Path $repoRoot 'target'
$project = Join-Path $repoRoot 'windows\Actrium.Windows.csproj'
$nativeLibrary = Join-Path $targetDirectory 'release\actrium_core.dll'
$stagedLibrary = Join-Path $repoRoot 'windows\native\actrium_core.dll'
$cargo = (Get-Command cargo.exe -CommandType Application).Source
$dotnet = (Get-Command dotnet.exe -CommandType Application).Source

Push-Location -LiteralPath $repoRoot
try {
    & $cargo build --locked --release --package actrium-core --lib --target-dir $targetDirectory
    if ($LASTEXITCODE -ne 0) {
        throw "Actrium core build failed with exit code $LASTEXITCODE."
    }

    Copy-Item -LiteralPath $nativeLibrary -Destination $stagedLibrary -Force

    & $dotnet run --project $project --configuration Release -- @args
    if ($LASTEXITCODE -ne 0) {
        throw "Actrium Windows exited with code $LASTEXITCODE."
    }
}
finally {
    Pop-Location
}
