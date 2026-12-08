param(
  [switch]$NoFrontend
)

$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
Set-Location $Root

$bin = Join-Path $Root 'target\release'
if (-not (Test-Path $bin)) { $bin = Join-Path $Root 'target\debug' }

$logDir = Join-Path $PSScriptRoot 'logs'
New-Item -ItemType Directory -Force $logDir | Out-Null

$required = @(
  'rustcam-drone-service.exe',
  'rustcam-drone-adapter.exe',
  'rustcam-drone-sim.exe',
  'rustcam-server.exe'
)
$missing = $required | Where-Object { -not (Test-Path (Join-Path $bin $_)) }
if ($missing) {
  Write-Host "缺少的可执行文件: $($missing -join ', ')" -ForegroundColor Yellow
  cargo build --release -p rustcam-drone-service -p rustcam-drone-adapter -p rustcam-drone-sim -p rustcam-server
  if ($LASTEXITCODE -ne 0) { throw 'cargo build 失败' }
}

$started = @()
function Start-DemoProcess {
  param([string]$Name, [string]$Exe, [string[]]$Arguments = @())
  $out = Join-Path $logDir "$Name.out.log"
  $err = Join-Path $logDir "$Name.err.log"
  $p = Start-Process -FilePath (Join-Path $bin $Exe) -ArgumentList $Arguments `
    -WorkingDirectory $Root -PassThru `
    -RedirectStandardOutput $out -RedirectStandardError $err
  $script:started += [pscustomobject]@{ name = $Name; pid = $p.Id }
  Write-Host ("  {0,-16} pid={1}" -f $Name, $p.Id)
  return $p
}

Write-Host '启动移动眼演示环境...' -ForegroundColor Cyan
Start-DemoProcess 'drone-service' 'rustcam-drone-service.exe' | Out-Null
Start-Sleep -Seconds 2
Start-DemoProcess 'drone-sim' 'rustcam-drone-sim.exe' @(
  '--addr', 'udpout:127.0.0.1:14540',
  '--autopilot', 'px4',
  '--uid', '0011223344556677'
) | Out-Null
Start-Sleep -Seconds 1
Start-DemoProcess 'drone-adapter' 'rustcam-drone-adapter.exe' | Out-Null
Start-Sleep -Seconds 1
Start-DemoProcess 'rustcam-server' 'rustcam-server.exe' | Out-Null

if (-not $NoFrontend) {
  $frontend = Join-Path $Root 'frontend'
  $out = Join-Path $logDir 'frontend.out.log'
  $err = Join-Path $logDir 'frontend.err.log'
  $p = Start-Process -FilePath 'cmd.exe' -ArgumentList '/c', 'npm run dev' `
    -WorkingDirectory $frontend -PassThru `
    -RedirectStandardOutput $out -RedirectStandardError $err
  $script:started += [pscustomobject]@{ name = 'frontend'; pid = $p.Id }
  Write-Host ("  {0,-16} pid={1}" -f 'frontend', $p.Id)
}

$started | ConvertTo-Json | Set-Content (Join-Path $PSScriptRoot 'pids.json')

Write-Host ''
Write-Host '演示环境已启动：' -ForegroundColor Green
Write-Host '  控制台        http://127.0.0.1:5173'
Write-Host '  登录账号      admin / admin123'
Write-Host '  无人机档案    drone-001（唯一标识 0011223344556677）'
Write-Host ''
Write-Host '停止：pwsh -File demo\stop.ps1' -ForegroundColor DarkGray
