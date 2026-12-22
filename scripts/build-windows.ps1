# Builds dist\rustcommander-VERSION-windows-x64.zip. Needs Rust (MSVC), the Visual Studio C++ build tools and vcpkg.
# Usage: scripts\build-windows.ps1 [-Test] [-Vcpkg C:\path\to\vcpkg]
param([switch]$Test, [string]$Vcpkg = $(if ($env:VCPKG_ROOT) { $env:VCPKG_ROOT } elseif ($env:VCPKG_INSTALLATION_ROOT) { $env:VCPKG_INSTALLATION_ROOT } else { 'C:\vcpkg' }))
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
# Programs do not raise PowerShell errors by themselves.
function Run { param([string]$Program) & $Program @args; if ($LASTEXITCODE) { throw "$Program failed ($LASTEXITCODE)" } }

$tool = Join-Path $Vcpkg 'vcpkg.exe'
if (-not (Test-Path $tool)) { throw "vcpkg not found in $Vcpkg. See https://learn.microsoft.com/vcpkg/get_started/get-started" }
Run $tool install libarchive:x64-windows-release
$lib = Join-Path $Vcpkg 'installed\x64-windows-release'
$env:RUSTFLAGS = "-L native=$lib\lib"
$env:PATH = "$lib\bin;$env:PATH"

if ($Test) { Run cargo test --locked }
Run cargo build --release --locked

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"').Matches[0].Groups[1].Value
$name = "rustcommander-$version-windows-x64"
$out = "dist\$name"
if (Test-Path $out) { Remove-Item -Recurse $out }
New-Item -ItemType Directory -Force "$out\licenses" | Out-Null
Copy-Item target\release\rustcommander.exe, README.md, LICENSE, NOTICE.md $out
# libarchive and what it needs, with their licences.
Copy-Item "$lib\bin\*.dll" $out
Get-ChildItem "$lib\share\*\copyright" | ForEach-Object { Copy-Item $_ "$out\licenses\$($_.Directory.Name).txt" }
Run "$out\rustcommander.exe" --version
Compress-Archive -Force $out "$out.zip"
Write-Output (Resolve-Path "$out.zip").Path
