param(
    [string] $Workspace,
    [string] $Cmake = 'cmake',
    [string] $WindowsSdkVersion = '10.0.26100.0'
)

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
if (-not $Workspace) { $Workspace = Join-Path $repo 'target/windows-rnw-helper' }
$work = (New-Item -Path $Workspace -ItemType Directory -Force).FullName
$name = 'ActriumRnwHelper'
$vsArgs = @('-latest', '-products', '*', '-requires', 'Microsoft.VisualStudio.Component.VC.Tools.x86.x64',
    '-find', 'MSBuild\Current\Bin\amd64\MSBuild.exe')
$msbuild = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" @vsArgs
if (-not $msbuild) { throw 'Visual Studio x64 C++ Build Tools and MSBuild are required.' }

function Invoke-Checked([string] $command, [string[]] $arguments) {
    & $command @arguments
    if ($LASTEXITCODE -ne 0) { throw "$command failed with exit code $LASTEXITCODE." }
}

Push-Location -LiteralPath $work
try {
    if (-not (Test-Path 'node_modules/react-native-windows') -or -not (Test-Path 'node_modules/markdown-it')) {
        if (-not (Test-Path 'package.json')) {
            @{ name = 'actrium-rnw-helper'; private = $true; version = '1.0.0' } |
                ConvertTo-Json | Set-Content -LiteralPath 'package.json'
        }
        Invoke-Checked npm @('--prefix', $work, 'install', '--ignore-scripts', '--no-audit', '--no-fund', '--save-exact',
            'react@19.0.0', 'react-native@0.79.6', 'react-native-windows@0.79.5',
            '@react-native/metro-config@0.79.6', '@react-native/babel-preset@0.79.6',
            '@babel/core', '@react-native-community/cli@15.1.3', 'markdown-it@14.1.0')
    }
    $cli = 'node_modules/react-native/cli.js'
    $project = "windows/$name/$name.vcxproj"
    if (-not (Test-Path $project)) {
        Invoke-Checked node @($cli, 'init-windows', '--template', 'cpp-app', '--name', $name,
            '--namespace', $name, '--overwrite', '--no-telemetry')
    }
    $nuget = if ($env:NUGET_PACKAGES) { $env:NUGET_PACKAGES } else { Join-Path $env:USERPROFILE '.nuget/packages' }
    $rnw = Join-Path $nuget 'microsoft.reactnative.cxx/0.79.5/tools/Microsoft.ReactNative.Cxx'
    $solution = "windows/$name.sln"
    $buildArgs = @($solution, '-restore', '-p:RestorePackagesConfig=true', "-t:$name", '-p:Configuration=Release', '-p:Platform=x64',
        "-p:WindowsTargetPlatformVersion=$WindowsSdkVersion", '-p:UseBundle=false',
        '-p:AppxGeneratePriEnabled=false', '-p:EnableCoreMrtTooling=false', '-p:EnableMsixTooling=false',
        '-p:IncludeCopyLocalFilesOutputGroup=false',
        '-p:WindowsAppSDKSelfContained=true', '-m:3', '-nologo', '-verbosity:minimal')
    if (-not (Test-Path (Join-Path $rnw 'JSI/jsi.cpp'))) {
        Invoke-Checked $msbuild @($solution, '-t:Restore', '-p:Configuration=Release', '-p:Platform=x64',
            "-p:WindowsTargetPlatformVersion=$WindowsSdkVersion", '-p:RestorePackagesConfig=true', '-verbosity:minimal')
    }
    $quick = Join-Path $work 'quickjs'
    Invoke-Checked $Cmake @('-S', (Join-Path $repo 'examples/keel/windows-demo/windows/KeelSandboxNative'),
        '-B', $quick, '-G', 'Visual Studio 17 2022', '-A', 'x64', "-DRNW_CXX_DIR=$($rnw.Replace('\','/'))")
    Invoke-Checked $Cmake @('--build', $quick, '--config', 'Release', '--parallel', '4')

    $native = Join-Path $PSScriptRoot 'native'
    foreach ($file in 'Transport.cpp', 'Transport.h', 'ActriumModules.cpp', 'GuestSvgProvider.cpp', 'GuestSvgProvider.h') {
        Copy-Item -LiteralPath (Join-Path $native $file) -Destination "windows/$name/$file" -Force
    }
    Copy-Item -LiteralPath (Join-Path $native 'Helper.cpp') -Destination "windows/$name/$name.cpp" -Force

    [xml] $projectXml = Get-Content -LiteralPath $project
    $xmlNamespace = $projectXml.DocumentElement.NamespaceURI
    $namespace = [Xml.XmlNamespaceManager]::new($projectXml.NameTable)
    $namespace.AddNamespace('msb', $xmlNamespace)
    if (-not $projectXml.SelectSingleNode("//msb:Import[@Project='Actrium.Native.props']", $namespace)) {
        $anchor = $projectXml.SelectSingleNode("//msb:Import[contains(@Project, 'Microsoft.Cpp.targets')]", $namespace)
        $import = $projectXml.CreateElement('Import', $xmlNamespace)
        $import.SetAttribute('Project', 'Actrium.Native.props')
        [void] $projectXml.DocumentElement.InsertBefore($import, $anchor)
        $projectXml.Save((Resolve-Path $project).Path)
    }
    @'
<Project xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
  <ItemGroup>
    <ClCompile Include="Transport.cpp" />
    <ClCompile Include="ActriumModules.cpp" />
    <ClCompile Include="GuestSvgProvider.cpp" />
  </ItemGroup>
  <ItemDefinitionGroup>
    <ClCompile>
      <LanguageStandard>stdcpp20</LanguageStandard>
      <RuntimeLibrary>MultiThreaded</RuntimeLibrary>
      <AdditionalIncludeDirectories>$(ActriumQuickJs);$(ActriumRepo)\packages\keel\native\quickjs\src;$(ActriumRepo)\packages\keel\native\core\src;%(AdditionalIncludeDirectories)</AdditionalIncludeDirectories>
    </ClCompile>
    <Link>
      <AdditionalDependencies>$(ActriumQuickJs)\Release\keel_sandbox.lib;shlwapi.lib;%(AdditionalDependencies)</AdditionalDependencies>
    </Link>
  </ItemDefinitionGroup>
</Project>
'@ | Set-Content -LiteralPath "windows/$name/Actrium.Native.props"
    Invoke-Checked $msbuild ($buildArgs + @("-p:ActriumRepo=$repo", "-p:ActriumQuickJs=$quick"))

    $out = (Resolve-Path 'windows/x64/Release').Path
    $bundles = (New-Item -Path (Join-Path $out 'Bundle') -ItemType Directory -Force).FullName
    Invoke-Checked node @($cli, 'bundle', '--config', (Join-Path $repo 'windows/tests/rnw/metro.config.cjs'),
        '--entry-file', (Join-Path $PSScriptRoot 'Host.tsx'), '--platform', 'windows', '--dev', 'false',
        '--bundle-output', (Join-Path $bundles 'actrium.windows.bundle'), '--assets-dest', $bundles, '--max-workers', '4')
    Write-Output (Join-Path $out "$name.exe")
}
finally {
    Pop-Location
}
