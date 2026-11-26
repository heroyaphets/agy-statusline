$ErrorActionPreference = "Stop"
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$src = Join-Path $dir "agy_statusline.rs"
$out = Join-Path $dir "agy-statusline.exe"
$tmp = Join-Path $env:TEMP "agy-statusline-build.exe"

Write-Host "Compiling $src ..." -ForegroundColor Cyan
rustc --edition 2021 -O -C debuginfo=0 -C strip=symbols $src -o $tmp
Copy-Item -Force $tmp $out
Remove-Item -Force $tmp -ErrorAction SilentlyContinue
Write-Host "Built: $out ($([Math]::Round((Get-Item $out).Length / 1KB, 1)) KB)" -ForegroundColor Green
