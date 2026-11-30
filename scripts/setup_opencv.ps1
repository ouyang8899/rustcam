# Installs the OpenCV Windows bundle into sdk-tool and writes an env file to dot-source.
param(
    [string]$Version = "5.1.0"
)

$ErrorActionPreference = "Stop"

$root = Join-Path (Split-Path -Parent $PSScriptRoot) "sdk-tool"
New-Item -ItemType Directory -Force -Path $root | Out-Null

$installer = Join-Path $root "opencv-$Version-windows.exe"
if (-not (Test-Path -LiteralPath $installer)) {
    $url = "https://github.com/opencv/opencv/releases/download/$Version/opencv-$Version-windows.exe"
    Write-Output "downloading $url"
    Invoke-WebRequest -Uri $url -OutFile $installer
}

$target = Join-Path $root "opencv-$Version"
if (-not (Test-Path -LiteralPath $target)) {
    Write-Output "extracting $installer to $target"
    Start-Process -FilePath $installer -ArgumentList @("-o`"$target`"", "-y") -Wait
}

$header = Get-ChildItem -LiteralPath $target -Directory -Recurse -ErrorAction SilentlyContinue |
    Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName "opencv2\core.hpp") } |
    Select-Object -First 1
if (-not $header) {
    throw "OpenCV headers not found under $target"
}
$includeDir = $header.FullName
$opencvDir = Split-Path -Parent $includeDir

$worldLib = "opencv_world$($Version -replace '\.', '')"
$libFile = Get-ChildItem -LiteralPath $target -File -Recurse -Filter "$worldLib.lib" -ErrorAction SilentlyContinue |
    Select-Object -First 1
$binFile = Get-ChildItem -LiteralPath $target -File -Recurse -Filter "$worldLib.dll" -ErrorAction SilentlyContinue |
    Select-Object -First 1
if (-not $libFile -or -not $binFile) {
    throw "OpenCV $worldLib library or DLL not found under $target"
}
$libDir = $libFile.DirectoryName
$binDir = $binFile.DirectoryName

$tmpDir = "D:\rcbuild_tmp"
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null
$clang12 = "C:\Program Files (x86)\Microsoft Visual Studio\2019\Professional\VC\Tools\Llvm\x64\bin"
if (-not (Test-Path -LiteralPath $clang12)) {
    throw "libclang 12 not found at $clang12 (VS2019 Professional is required)"
}

$envFile = Join-Path $root "opencv_env.ps1"
$lines = @(
    "`$env:TEMP = '$tmpDir'",
    "`$env:TMP = '$tmpDir'",
    "`$env:CC_PREFER_CLANG_CL_OVER_MSVC = '1'",
    "`$env:LIBCLANG_PATH = '$clang12'",
    "`$env:CLANG_PATH = '$clang12\clang.exe'",
    "`$env:PATH = '$clang12;$binDir;' + `$env:PATH",
    "`$env:OPENCV_DIR = '$opencvDir'",
    "`$env:OPENCV_LINK_PATHS = '$libDir'",
    "`$env:OPENCV_LINK_LIBS = '$worldLib'",
    "`$env:OPENCV_INCLUDE_PATHS = '$includeDir'"
)
Set-Content -LiteralPath $envFile -Value $lines -Encoding UTF8

Write-Output "OPENCV_INCLUDE_PATHS=$includeDir"
Write-Output "OPENCV_LINK_PATHS=$libDir"
Write-Output "OPENCV_LINK_LIBS=$worldLib"
Write-Output "PATH += $clang12;$binDir"
Write-Output "Next: . $envFile"
