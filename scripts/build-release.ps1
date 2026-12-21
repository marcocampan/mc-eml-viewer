# Compila l'eseguibile release standalone (senza DLL esterne)
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$ProjectDir = Split-Path -Parent $ScriptDir

if (Test-Path "C:\msys64\ucrt64\bin") {
    $env:PATH = "$env:PATH;C:\msys64\ucrt64\bin"
}

Push-Location $ProjectDir
try {
    cargo build --release

    $distDir = Join-Path $ProjectDir "dist"
    New-Item -ItemType Directory -Path $distDir -Force | Out-Null
    Copy-Item (Join-Path $ProjectDir "target\release\mc-eml-viewer.exe") (Join-Path $distDir "mc-eml-viewer.exe") -Force

    Write-Host ""
    Write-Host "Compilazione completata (eseguibile unico standalone):" -ForegroundColor Green
    Write-Host "  $ProjectDir\target\release\mc-eml-viewer.exe" -ForegroundColor Cyan
    Write-Host "  $distDir\mc-eml-viewer.exe" -ForegroundColor Cyan
} finally {
    Pop-Location
}
