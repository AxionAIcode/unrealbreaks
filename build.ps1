# Builds the portable zip and, if NSIS is installed, the setup file. Everything lands in dist\.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
cargo build --release --locked
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$PSScriptRoot\target" }
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item "$target\release\UnrealBreaks.exe", "$target\release\ub.exe" dist
$version = [regex]::Match((Get-Content Cargo.toml -Raw), 'version = "([^"]+)"').Groups[1].Value
$nsis = @((Get-Command makensis -ErrorAction SilentlyContinue).Source, "${env:ProgramFiles(x86)}\NSIS\makensis.exe", (Get-Item "$env:LOCALAPPDATA\tauri\NSIS*\makensis.exe" -ErrorAction SilentlyContinue).FullName) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if ($nsis) {
    & $nsis /V2 "/DVERSION=$version" "/DBIN=$PSScriptRoot\dist" "/DOUT=$PSScriptRoot\dist\UnrealBreaks-$version-windows-setup.exe" installer\setup.nsi
    if ($LASTEXITCODE) { exit $LASTEXITCODE }
} else { Write-Warning 'NSIS was not found, so there is no setup file, only the portable zip.' }
Compress-Archive -Force dist\UnrealBreaks.exe, dist\ub.exe, LICENSE, THIRD-PARTY.txt "dist\UnrealBreaks-$version-windows-portable.zip"
Remove-Item dist\UnrealBreaks.exe, dist\ub.exe
Get-ChildItem dist | ForEach-Object { '{0,-44}{1:n2} MB' -f $_.Name, ($_.Length / 1MB) }
