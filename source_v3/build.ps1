$ErrorActionPreference = 'Stop'
Push-Location $PSScriptRoot
try {
    cargo build --locked --release --target x86_64-pc-windows-msvc -p smart-launcher
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed ($LASTEXITCODE)" }
    $release = New-Item -ItemType Directory -Force (Join-Path $PSScriptRoot '..\release_v3')
    Copy-Item -LiteralPath 'target\x86_64-pc-windows-msvc\release\smart-launcher.exe' -Destination (Join-Path $release.FullName 'SmartLauncher3.exe')
    $fontNotices = Get-Content -Raw -Encoding UTF8 -LiteralPath 'app/assets/fonts/OFL-Onest.txt', 'app/assets/fonts/OFL-JetBrainsMono.txt'
    $fontNotices -join "`r`n`r`n" | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $release.FullName 'Font-Licenses.txt')
} finally { Pop-Location }
