param(
    [switch]$Rebuild
)

$ErrorActionPreference = "Stop"
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)

$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
$exePath = Join-Path $dir "agy-statusline.exe"
$buildScript = Join-Path $dir "build.ps1"
$settingsPath = Join-Path $env:USERPROFILE ".gemini\antigravity-cli\settings.json"

# 1. 如尚未编译或指定 -Rebuild，则自动编译
if ($Rebuild -or -not (Test-Path $exePath)) {
    & powershell -ExecutionPolicy Bypass -File $buildScript
}

if (-not (Test-Path $exePath)) {
    throw "未找到可执行文件: $exePath（请确认已安装 Rust 或保留预编译 exe）"
}

# 2. 读取并备份 ~/.gemini/antigravity-cli/settings.json
$settingsDir = Split-Path -Parent $settingsPath
if (-not (Test-Path $settingsDir)) {
    New-Item -ItemType Directory -Path $settingsDir -Force | Out-Null
}

if (Test-Path $settingsPath) {
    Copy-Item -Force $settingsPath "$settingsPath.bak"
    $raw = [System.IO.File]::ReadAllText($settingsPath, [System.Text.UTF8Encoding]::new($false))
    $cfg = if ($raw.Trim().Length -gt 0) { $raw | ConvertFrom-Json } else { [PSCustomObject]@{} }
} else {
    $cfg = [PSCustomObject]@{}
}

# 3. 写入 statusLine 配置（完整保留原有字段，兼容直连与网关）
$statusLineObj = [ordered]@{
    type               = "command"
    command            = $exePath
    enabled            = $true
    stack_with_default = $false
    padding            = 0
}

if ($cfg.PSObject.Properties.Name -contains "statusLine") {
    $cfg.statusLine = $statusLineObj
} else {
    $cfg | Add-Member -NotePropertyName "statusLine" -NotePropertyValue $statusLineObj
}

$jsonOut = ($cfg | ConvertTo-Json -Depth 10) + "`n"
[System.IO.File]::WriteAllText($settingsPath, $jsonOut, [System.Text.UTF8Encoding]::new($false))

Write-Host "`n已成功写入 agy statusLine 配置: $settingsPath" -ForegroundColor Green
Write-Host "原配置已备份至: $settingsPath.bak" -ForegroundColor DarkGray

# 4. 现场真彩色渲染预览
Write-Host "`n--- 预览 1：登录直连模式（3 行，含 5h / 周额度与重置倒计时） ---" -ForegroundColor Cyan
$sampleDirect = '{"conversation_id":"preview-direct","agent_state":"working","plan_tier":"Ultra","terminal_width":112,"model":{"id":"Gemini 4 Neon (XHigh)","display_name":"Gemini 4 Neon (XHigh)","effort":"xhigh"},"context_window":{"context_window_size":1048576,"used_percentage":36.8,"total_input_tokens":142300,"total_output_tokens":18400,"current_usage":{"input_tokens":12000,"output_tokens":400,"cache_read_input_tokens":98000}},"quota":{"gemini-5h":{"remaining_fraction":0.8411,"reset_in_seconds":10740},"gemini-weekly":{"remaining_fraction":0.9336,"reset_in_seconds":540000}}}'
$sampleDirect | & $exePath
Write-Host ""

Write-Host "`n--- 预览 2：走网关模式（自动收拢为 2 行，不显示直连额度） ---" -ForegroundColor Cyan
$env:AGY_LLM_GATEWAY_URL = "https://gateway.example.com/v1"
$sampleGw = '{"conversation_id":"preview-gw","agent_state":"idle","terminal_width":112,"model":{"id":"claude-opus-4-6","display_name":"claude-opus-4-6","effort":"high"},"context_window":{"context_window_size":200000,"used_percentage":78.6,"total_input_tokens":96200,"total_output_tokens":12100,"current_usage":{"input_tokens":35000,"output_tokens":1200,"cache_read_input_tokens":121000}}}'
$sampleGw | & $exePath
Remove-Item Env:AGY_LLM_GATEWAY_URL -ErrorAction SilentlyContinue
Write-Host "`n`n重启 agy（或在 agy 内输入 /statusline enable）即可生效！" -ForegroundColor Green
