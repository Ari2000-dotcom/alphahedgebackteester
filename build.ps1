# Builds everything: the engine, the server and the website.
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
cargo build --release
if ($LASTEXITCODE) { throw 'the Rust build failed' }
# The same engine for browsers.
cargo build --release -p bt-web --target wasm32-unknown-unknown
if ($LASTEXITCODE) { throw 'the engine for browsers failed; try: rustup target add wasm32-unknown-unknown' }
Copy-Item target\wasm32-unknown-unknown\release\bt_web.wasm web\src\engine.wasm -Force
# The server needs DuckDB's DLL next to it.
$dll = Get-ChildItem target\duckdb-download -Recurse -Filter duckdb.dll | Sort-Object LastWriteTime | Select-Object -Last 1
Copy-Item $dll.FullName target\release\ -Force
Push-Location web
try {
    if (-not (Test-Path node_modules)) { npm ci }
    npm run build
    if ($LASTEXITCODE) { throw 'the website build failed' }
} finally { Pop-Location }
# Everything the VPS needs, ready to copy. `bt pack vps\data` fills the prices.
New-Item -ItemType Directory -Force vps | Out-Null
Copy-Item target\release\bt-server.exe, target\release\duckdb.dll, deploy\install.ps1 vps -Force
if (Test-Path vps\web) { Remove-Item vps\web -Recurse }
Copy-Item web\dist vps\web -Recurse
New-Item -ItemType Directory -Force vps\data | Out-Null
foreach ($name in 'trading_days.csv', 'expiries.csv') { if (-not (Test-Path vps\data\$name)) { Copy-Item calendar\$name vps\data } }
if (-not (Test-Path vps\data\*.days)) { Write-Warning 'There are no prices yet. Copy .days files into vps\data; the website needs at least one.' }
$programs = @('bt-server.exe', 'duckdb.dll')
if (Test-Path vps\caddy.exe) { $programs += 'caddy.exe' } else { Write-Warning 'vps\caddy.exe is missing. Only the VPS needs it, for HTTPS.' }
$here = (Resolve-Path vps).Path
$files = $programs + (Get-ChildItem vps\web, vps\data -Recurse -File -Exclude *.tmp | ForEach-Object { $_.FullName.Substring($here.Length + 1) })
$lines = $files | ForEach-Object { "$((Get-FileHash "vps\$_").Hash)  $_" }
[IO.File]::WriteAllLines("$here\files.sha256", [string[]]$lines)
Write-Host ('DONE: vps, {0:N2} GB' -f ((Get-ChildItem vps -Recurse -File | Measure-Object Length -Sum).Sum / 1e9))
