# Build a local unsigned x64 installer using the Release packaging scripts.
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$timer = [Diagnostics.Stopwatch]::StartNew()

function Invoke-Checked([string] $command, [string[]] $arguments) {
    & $command @arguments | Out-Host
    if ($LASTEXITCODE -ne 0) { throw "$command failed with exit code $LASTEXITCODE." }
}

function Get-Bindgen([string] $tag, [string] $patchName, [switch] $ZeroContext) {
    $patch = (Resolve-Path "windows/tests/ffi/$patchName").Path
    $key = (Get-FileHash -LiteralPath $patch).Hash
    $root = Join-Path $repo "target/windows-bindgen/$tag-$key"
    $exe = Join-Path $root 'bin/uniffi-bindgen-cs.exe'
    if (Test-Path -LiteralPath $exe -PathType Leaf) {
        Write-Host "Reusing $tag"
        return $exe
    }

    $source = Join-Path $repo "target/bindgen-$([guid]::NewGuid())"
    try {
        Invoke-Checked git @('clone', '--depth', '1', '--branch', $tag,
            'https://github.com/NordSecurity/uniffi-bindgen-cs.git', $source)
        $options = @('-C', $source, 'apply')
        if ($ZeroContext) { $options += '--unidiff-zero' }
        Invoke-Checked git ($options + $patch)
        Invoke-Checked cargo @('install', '--locked', '--path', "$source/bindgen", '--root', $root)
        return (Resolve-Path -LiteralPath $exe).Path
    }
    finally {
        if (Test-Path -LiteralPath $source) { Remove-Item -LiteralPath $source -Recurse -Force }
    }
}

function Initialize-Build {
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    $vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $vs) { throw 'Visual Studio x64 C++ tools are required.' }
    & "$vs/Common7/Tools/Launch-VsDevShell.ps1" -Arch amd64 -HostArch amd64 -SkipAutomaticLocation
    # Support portable tools without changing the user's PATH permanently.
    foreach ($pattern in 'windows-tools/cmake-*/bin', 'windows-tools/strawberry-perl-*/perl/bin',
                         'tools/node_modules/.bin', 'tools/inno') {
        $directory = Get-Item -Path "$repo/target/$pattern" -ErrorAction SilentlyContinue | Select-Object -First 1
        if ($directory) { $env:Path += ";$($directory.FullName)" }
    }
    foreach ($tool in 'git.exe', 'cargo.exe', 'dotnet.exe', 'node.exe', 'npm.cmd', 'pnpm.cmd', 'protoc.exe', 'cmake.exe') {
        if (-not (Get-Command $tool -ErrorAction SilentlyContinue)) { throw "Add $tool to PATH before packaging." }
    }
    $inno = 'Inno Setup 6/ISCC.exe'
    if (-not (Get-Command iscc.exe -ErrorAction SilentlyContinue) -and
        -not (Test-Path "$env:LOCALAPPDATA/Programs/$inno") -and
        -not (Test-Path "${env:ProgramFiles(x86)}/$inno") -and
        -not (Test-Path "$env:ProgramFiles/$inno")) { throw 'Install Inno Setup 6 before packaging.' }
}

function New-Installer {
    Initialize-Build
    $id = & cargo pkgid --locked -p actrium-core
    if ($LASTEXITCODE -ne 0 -or $id -notmatch '[#@](\d+\.\d+\.\d+)$') {
        throw "Cannot determine actrium-core version from '$id'."
    }
    $version = $Matches[1]
    Write-Host "Preparing Actrium $version dependencies"
    Invoke-Checked pnpm.cmd @('--filter', '@actrium/runtime', 'install', '--frozen-lockfile', '--ignore-scripts')
    $core = Get-Bindgen 'v0.10.0+v0.29.4' 'uniffi-0.29-jagged-arrays.patch' -ZeroContext
    $runtime = Get-Bindgen 'v0.11.0+v0.31.0' 'uniffi-0.31-async-callbacks.patch'
    Write-Host "Dependencies ready at $($timer.Elapsed)"
    $payload = Join-Path $repo "target/payload-$([guid]::NewGuid())"
    try {
        & ./windows/packaging/package-rnw.ps1 -CoreBindgen $core -RuntimeBindgen $runtime -Incremental `
            -OutputDirectory $payload -Version $version
        Write-Host "Application ready at $($timer.Elapsed)"
        & ./windows/tests/ffi/verify.ps1 -CoreBindgen $core -CoreLibrary "$payload/actrium_core.dll"
        $setup = & ./windows/packaging/build-installer.ps1 -PublishDirectory $payload `
            -OutputDirectory "$repo/target/windows-installer" -Version $version
        $dist = (New-Item -ItemType Directory -Force -Path "$repo/dist/windows").FullName
        $file = Join-Path $dist "Actrium_v${version}_windows-x64-setup.exe"
        Move-Item -LiteralPath $setup -Destination $file -Force
        Write-Host "Installer: $file"
    }
    finally {
        if (Test-Path -LiteralPath $payload) { Remove-Item -LiteralPath $payload -Recurse -Force }
    }
}

$previousPath = $env:Path
Push-Location -LiteralPath $repo
try {
    New-Installer
    Write-Host "Total time: $($timer.Elapsed)"
}
finally {
    $env:Path = $previousPath
    Pop-Location
}
