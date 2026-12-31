# Native Windows release build using the MSVC or GNU Rust toolchain.
$ErrorActionPreference = "Stop"
Set-Location (Join-Path $PSScriptRoot "..")

cargo build --release
New-Item -ItemType Directory -Force -Path dist | Out-Null
Copy-Item "target\release\datamosh.exe" "dist\datamosh-windows-x86_64.exe" -Force
Write-Host "Built dist\datamosh-windows-x86_64.exe"
