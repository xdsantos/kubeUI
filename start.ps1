# One step: build the page if needed, start kubeUI, open the browser.
$ErrorActionPreference = "Stop"
Set-Location $PSScriptRoot

$port = 7788
if ($env:KUBEUI_PORT -and $env:KUBEUI_PORT.Trim()) {
    $port = [int]$env:KUBEUI_PORT
}
$url = "http://127.0.0.1:$port/"

function Test-KubeUiHealth {
    try {
        $response = Invoke-WebRequest -Uri "http://127.0.0.1:$port/api/health" -UseBasicParsing -TimeoutSec 1
        return $response.StatusCode -eq 200
    } catch {
        return $false
    }
}

if (-not (Test-Path "ui\dist\index.html")) {
    Write-Host "Building the UI..."
    Push-Location ui
    if (-not (Test-Path "node_modules")) {
        npm install
    }
    npm run build
    Pop-Location
}

if (Test-KubeUiHealth) {
    Write-Host "kubeUI is already running at $url"
    if (-not $env:KUBEUI_NO_OPEN) {
        Start-Process $url
    }
    exit 0
}

$cargoBin = Join-Path $env:USERPROFILE ".cargo\bin"
if (Test-Path (Join-Path $cargoBin "cargo.exe")) {
    $env:Path = "$cargoBin;$env:Path"
}
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw "Rust is not installed, or cargo is not on PATH."
}

Write-Host "Starting kubeUI..."
cargo run -p kubeui-server
