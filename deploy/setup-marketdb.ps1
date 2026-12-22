<#
Puts MarketDB on a Windows VPS, by default at C:\MarketDB. Run it on the VPS:

    powershell -ExecutionPolicy Bypass -File setup-marketdb.ps1 -From C:\Upload

-From        folder with marketdb_01.tar ... marketdb_09.tar, SHA256SUMS, marketdb_update.tar and marketdb_update.sha256
-To          drive or folder in which the MarketDB folder is made
-UpdateOnly  unpack only marketdb_update.tar over a MarketDB that is already there

Every file is checked before anything is unpacked. An existing MarketDB is never overwritten without -UpdateOnly.
#>
param([Parameter(Mandatory)][string]$From, [string]$To = 'C:\', [switch]$UpdateOnly)
$ErrorActionPreference = 'Stop'
$From = (Resolve-Path $From).Path
$db = Join-Path $To 'MarketDB'

if ($UpdateOnly) {
    if (-not (Test-Path "$db\NIFTY")) { throw "$db does not hold MarketDB yet; run without -UpdateOnly" }
    $lists = @('marketdb_update.sha256')
} else {
    if (Test-Path $db) { throw "$db already exists. Use -UpdateOnly, or choose another folder with -To" }
    $lists = @('SHA256SUMS', 'marketdb_update.sha256')
}

$tars = @()
foreach ($list in $lists) {
    foreach ($line in Get-Content (Join-Path $From $list)) {
        if (-not $line.Trim()) { continue }
        $hash, $name = $line.Trim() -split '\s+', 2
        $file = Join-Path $From $name
        if (-not (Test-Path $file)) { throw "$name is missing" }
        if ((Get-FileHash $file -Algorithm SHA256).Hash -ne $hash) { throw "$name is damaged; copy it again" }
        Write-Host "checked  $name"
        $tars += $file
    }
}

New-Item -ItemType Directory -Force $To | Out-Null
$need = ($tars | Get-Item | Measure-Object Length -Sum).Sum + 2GB
$free = (New-Object System.IO.DriveInfo ([System.IO.Path]::GetPathRoot((Resolve-Path $To).Path))).AvailableFreeSpace
if ($free -lt $need) { throw ('{0:N0} GB must be free, but only {1:N0} GB is' -f ($need / 1GB), ($free / 1GB)) }

# The update comes last, so its newer files win.
$tar = Join-Path $env:SystemRoot 'System32\tar.exe'
foreach ($file in $tars) {
    & $tar -xf $file -C $To.TrimEnd('\').Replace(':', ':/')
    if ($LASTEXITCODE) { throw "could not unpack $file" }
    Write-Host "unpacked $(Split-Path $file -Leaf)"
}

# market.duckdb holds full paths, so it is made again here. The backtest engine does not need it.
$python = Get-Command python -ErrorAction SilentlyContinue
$made = $false
if ($python) {
    & python -c "import importlib.util, sys; sys.exit(importlib.util.find_spec('duckdb') is None)"
    if ($LASTEXITCODE -eq 0) {
        & python "$db\_tools\finalize.py"
        $made = $LASTEXITCODE -eq 0
    }
}
if (-not $made) {
    Write-Warning "market.duckdb was not made. The engine works without it. To query with DuckDB, install Python, then run: pip install duckdb; python $db\_tools\finalize.py"
}
Write-Host "DONE: $db"
