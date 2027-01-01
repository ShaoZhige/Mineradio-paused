param()
$ErrorActionPreference = 'Stop'

# Build on Windows. Only SDK/loader assemblies are shipped, not a browser runtime.
# Prefer the .NET SDK driver: some Visual Studio Build Tools installs carry
# MSBuild without Microsoft.NET.Sdk.WindowsDesktop. MINERADIO_MSBUILD forces
# MSBuild; MINERADIO_DOTNET selects a specific dotnet executable.
if ($env:OS -ne 'Windows_NT') { throw 'Build this companion on Windows.' }
$repositoryRoot = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../..'))
$project = Join-Path $PSScriptRoot 'MineradioAppleMusicCompanion.csproj'
$common = @(
    '/p:Configuration=Release',
    '/p:DebugType=none',
    '/p:DebugSymbols=false',
    '/p:RestoreSources=https://api.nuget.org/v3/index.json',
    '/nologo'
)

if ($env:MINERADIO_MSBUILD) {
    $driver = $env:MINERADIO_MSBUILD
    $driverArgs = @($project) + $common
} else {
    $dotnet = $env:MINERADIO_DOTNET
    if (-not $dotnet) {
        $bundled = Join-Path $repositoryRoot 'build/.dotnet/dotnet.exe'
        if (Test-Path $bundled) { $dotnet = $bundled }
    }
    if (-not $dotnet) {
        $command = Get-Command dotnet -ErrorAction SilentlyContinue
        if ($command -and (& $command.Source --list-sdks 2>$null)) { $dotnet = $command.Source }
    }
    if ($dotnet) {
        $driver = $dotnet
        $driverArgs = @('build', $project) + $common
    } else {
        $msbuild = (Get-Command msbuild -ErrorAction SilentlyContinue).Source
        if (-not $msbuild) {
            $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
            if (Test-Path $vswhere) {
                $msbuild = & $vswhere -latest -products '*' -requires Microsoft.Component.MSBuild -find 'MSBuild/**/Bin/MSBuild.exe' | Select-Object -First 1
            }
        }
        if (-not $msbuild) {
            throw 'Install the .NET SDK or Visual Studio Build Tools with MSBuild and the .NET Framework 4.8 targeting pack.'
        }
        $driver = $msbuild
        $driverArgs = @($project) + $common
    }
}

# Do not override OutputPath to the source directory: the SDK would exclude the
# project's own .cs files from compilation (CS5001). Stage copies bin/Release/net48.
& $driver @driverArgs
if ($LASTEXITCODE -ne 0) { throw 'Native companion build failed.' }
Write-Output (Join-Path $PSScriptRoot 'bin/Release/net48/MineradioAppleMusicCompanion.exe')
