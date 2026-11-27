<#
  Builds the Windows installers with cargo-packager (configuration: Packager.toml in the repository root):
    dist\packager\Falcon Editor_<version>_x64-setup.exe   the NSIS setup program
    dist\packager\Falcon Editor_<version>_x64_en-US.msi   the same as an MSI (WiX)
  Both include the program with the grammars, icons, themes and actions folders.

  Run from anywhere:   powershell -File packaging\build.ps1            (add -Formats nsis for the .exe only)
  Installs cargo-packager with `cargo install` the first time; it downloads NSIS / WiX by itself.
#>
param([string]$Formats = 'nsis,wix')
$ErrorActionPreference = 'Stop'
Set-Location (Resolve-Path (Join-Path $PSScriptRoot '..'))
if (-not (Get-Command cargo-packager -ErrorAction SilentlyContinue)) {
    cargo install cargo-packager --locked
    if ($LASTEXITCODE -ne 0) { throw 'could not install cargo-packager' }
}
cargo packager --release --formats $Formats
if ($LASTEXITCODE -ne 0) { throw 'cargo packager failed' }
Get-ChildItem dist\packager -File | ForEach-Object { Write-Host "  $($_.FullName)" }
