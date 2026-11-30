# Copies the ONNX Runtime DLLs next to the vision server binaries so the
# load-dynamic ORT build starts without setting ORT_DYLIB_PATH.
param(
    [string]$SourceDir = (Join-Path (Split-Path -Parent $PSScriptRoot) "sdk-tool\onnxruntime")
)

$ErrorActionPreference = "Stop"

$repo = Split-Path -Parent $PSScriptRoot
$dlls = @("onnxruntime.dll", "onnxruntime_providers_shared.dll")

if (-not (Test-Path -LiteralPath $SourceDir)) {
    throw "ORT source directory not found: $SourceDir"
}
foreach ($dll in $dlls) {
    if (-not (Test-Path -LiteralPath (Join-Path $SourceDir $dll))) {
        throw "Missing $dll under $SourceDir"
    }
}

$destinations = @()
foreach ($profile in @("debug", "release")) {
    $exe = Join-Path $repo "target\$profile\rustcam-vision-server.exe"
    if (-not (Test-Path -LiteralPath $exe)) {
        continue
    }
    $dest = Split-Path -Parent $exe
    foreach ($dll in $dlls) {
        Copy-Item -LiteralPath (Join-Path $SourceDir $dll) -Destination $dest -Force
    }
    $destinations += $dest
}

$envFile = Join-Path $repo "sdk-tool\ort_env.ps1"
$ortDylib = Join-Path $SourceDir "onnxruntime.dll"
$lines = @(
    "`$env:ORT_DYLIB_PATH = '$ortDylib'"
)
Set-Content -LiteralPath $envFile -Value $lines -Encoding UTF8

Write-Output "ORT DLLs copied to: $($destinations -join ', ')"
Write-Output "ORT_DYLIB_PATH env file: $envFile"
