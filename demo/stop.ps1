$ErrorActionPreference = 'SilentlyContinue'
$pidFile = Join-Path $PSScriptRoot 'pids.json'
if (-not (Test-Path $pidFile)) { Write-Host '没有正在运行的演示环境'; exit 0 }
$entries = Get-Content $pidFile -Raw | ConvertFrom-Json
foreach ($entry in $entries) {
  Stop-Process -Id $entry.pid -Force -ErrorAction SilentlyContinue
  Write-Host ("  停止 {0} (pid={1})" -f $entry.name, $entry.pid)
}
Remove-Item $pidFile -Force -ErrorAction SilentlyContinue
Write-Host '演示环境已停止' -ForegroundColor Green
