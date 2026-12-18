# Builds Snapmark.exe and the installer (dist\Snapmark-Setup-<version>.exe).
# Needs: Rust (rustup.rs) and Inno Setup 6+ (winget install JRSoftware.InnoSetup).
# Native tools print progress on stderr, so check exit codes instead of using -ErrorAction Stop.
Set-Location $PSScriptRoot

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.+)"').Matches[0].Groups[1].Value
cargo build --release
if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }

$target = (cargo metadata --format-version 1 --no-deps 2>$null | ConvertFrom-Json).target_directory
$exe = Join-Path $target 'release\snapmark.exe'

$iscc = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Inno Setup*\ISCC.exe", "$env:ProgramFiles\Inno Setup*\ISCC.exe", "$env:LOCALAPPDATA\Programs\Inno Setup*\ISCC.exe" -ErrorAction SilentlyContinue |
    Select-Object -First 1
if (-not $iscc) { throw "Inno Setup not found. Install it with: winget install JRSoftware.InnoSetup" }

& $iscc.FullName "/DAppVersion=$version" "/DSourceExe=$exe" installer\snapmark.iss
if ($LASTEXITCODE -ne 0) { throw "installer build failed" }
Get-Item "dist\Snapmark-Setup-$version.exe"
