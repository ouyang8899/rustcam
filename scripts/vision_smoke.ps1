# End-to-end smoke test with the no-op engine and synthetic source (no OpenCV needed).
param(
    [int]$Port = 50061
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$exe = Join-Path $repo "target\debug\rustcam-vision-server.exe"

Push-Location $repo
try {
    cargo build -p rustcam-vision-server
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}

$env:VISION_LISTEN_ADDR = "127.0.0.1:$Port"
$env:VISION_TOKEN = "smoke"
$env:VISION_NODE_ID = "smoke-node"
$env:VISION_SOURCE = "test"
$env:VISION_DEFAULT_ENGINE = "noop"
$env:VISION_REPORT_URL = ""
$env:VISION_REGISTER_URL = "http://127.0.0.1:9/api/v1/vision/nodes"

$headers = @{ "X-Vision-Token" = "smoke" }
$base = "http://127.0.0.1:$Port"
$process = Start-Process -FilePath $exe -PassThru -WindowStyle Hidden

try {
    $ready = $false
    for ($i = 0; $i -lt 50; $i++) {
        try {
            $health = Invoke-RestMethod -Uri "$base/api/v1/health" -Headers $headers -TimeoutSec 2
            $ready = $true
            break
        } catch {
            Start-Sleep -Milliseconds 200
        }
    }
    if (-not $ready) { throw "vision server did not become healthy" }
    Write-Output "health: node=$($health.node_id) capacity=$($health.capacity)"

    $task = @{
        task_id = "smoke-1"
        kind = "live"
        target = @{ device_tag = "dev-smoke"; channel_tag = "ch-smoke" }
        source = @{ type = "live"; rtsp_url = "rtsp://127.0.0.1:554/smoke" }
        engine = "noop"
        sampling = @{ fps = 10.0 }
    } | ConvertTo-Json -Depth 5

    Invoke-RestMethod -Method Post -Uri "$base/api/v1/tasks" -Headers $headers -ContentType "application/json" -Body $task | Out-Null

    $list = Invoke-RestMethod -Uri "$base/api/v1/tasks" -Headers $headers
    Write-Output "tasks: $($list.tasks.Count)"

    $remaining = @($list.tasks | Where-Object { $_.task_id -eq "smoke-1" })
    if ($remaining.Count -gt 0) {
        try {
            Invoke-RestMethod -Method Delete -Uri "$base/api/v1/tasks/smoke-1" -Headers $headers | Out-Null
            Write-Output "task deleted"
        } catch {
            $status = if ($_.Exception.Response) { [int]$_.Exception.Response.StatusCode } else { 0 }
            if ($status -ne 404) { throw }
            Write-Output "task already completed before delete"
        }
    } else {
        Write-Output "task already completed (synthetic source reached EOF)"
    }
    Write-Output "smoke ok"
} finally {
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force }
}
