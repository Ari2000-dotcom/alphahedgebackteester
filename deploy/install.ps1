<#
Sets up the backtester on a Windows VPS, in the folder where this file is. Run it there as administrator:

    powershell -ExecutionPolicy Bypass -File C:\Backtester\install.ps1 -Domain backtest.example.com

-Domain  the public name. It must already point to this VPS. Leave it out to use the website only on the VPS itself, or to
         keep the name from last time.
-Stop    only stops everything, for example before copying newer files. Run the script again afterwards.

The server and Caddy (HTTPS) then start with Windows, without anyone logging in, and start again within a minute if
they ever stop. Running this again is safe: users and results stay.
#>
param([string]$Domain, [switch]$Stop)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$me = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
if (-not $me.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Open PowerShell with "Run as administrator" and try again' }
$tasks = 'Backtester server', 'Backtester HTTPS'

function Stop-All {
    foreach ($t in $tasks) {
        if (Get-ScheduledTask $t -ErrorAction SilentlyContinue) { Disable-ScheduledTask $t | Out-Null; Stop-ScheduledTask $t }
    }
    # Only the programs in this folder.
    Get-Process bt-server, caddy -ErrorAction SilentlyContinue | Where-Object { $_.Path -like "$root\*" } | Stop-Process -Force
    Start-Sleep 1
}
Stop-All
if ($Stop) { Write-Host 'Stopped. Run this script again to start.'; return }

Write-Host 'Checking the files...'
foreach ($line in Get-Content "$root\files.sha256") {
    $hash, $name = $line -split '  ', 2
    if (-not (Test-Path "$root\$name")) { throw "$name is missing; copy it again" }
    if ((Get-FileHash "$root\$name").Hash -ne $hash) { throw "$name is damaged; copy it again" }
}
$free = (New-Object IO.DriveInfo ([IO.Path]::GetPathRoot($root))).AvailableFreeSpace
if ($free -lt 5GB) { throw 'At least 5 GB must be free for results and logs' }

if ($Domain) {
    $Domain = $Domain.Trim().ToLower()
    if ($Domain -notmatch '^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*$') { throw 'Give only the name, such as backtest.example.com' }
    [IO.File]::WriteAllText("$root\domain.txt", $Domain)
} elseif (Test-Path "$root\domain.txt") {
    $Domain = (Get-Content "$root\domain.txt" -Raw).Trim()
}

# Only administrators can change the programs. The account that runs them can write nothing but results and certificates.
New-Item -ItemType Directory -Force "$root\server", "$root\certificates" | Out-Null
$service = '*S-1-5-19'   # LOCAL SERVICE, an account with very few rights
& icacls $root /inheritance:r /grant '*S-1-5-32-544:(OI)(CI)F' '*S-1-5-18:(OI)(CI)F' "${service}:(OI)(CI)RX" /Q | Out-Null
if ($LASTEXITCODE) { throw 'could not set the folder rights' }
& icacls "$root\server" "$root\certificates" /grant "${service}:(OI)(CI)M" /Q | Out-Null

if (-not (Test-Path "$root\server\app.duckdb")) {
    & "$root\bt-server.exe" new-admin-key
    if ($LASTEXITCODE) { throw 'the server cannot start' }
    Write-Host 'SAVE THE KEY ABOVE NOW. Only you need it: on the page #admin you choose what visitors can test.' -ForegroundColor Yellow
}

function Start-Always($name, $command) {
    $action = New-ScheduledTaskAction -Execute 'cmd.exe' -Argument "/d /c `"$command`"" -WorkingDirectory $root
    # At every start of Windows, and every minute in case it has stopped. A second copy is never started.
    $again = New-ScheduledTaskTrigger -Once -At (Get-Date) -RepetitionInterval (New-TimeSpan -Minutes 1)
    $settings = New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -StartWhenAvailable
    $account = New-ScheduledTaskPrincipal -UserId 'NT AUTHORITY\LOCAL SERVICE' -LogonType ServiceAccount
    Register-ScheduledTask $name -Action $action -Trigger (New-ScheduledTaskTrigger -AtStartup), $again -Settings $settings -Principal $account -Force | Out-Null
    Start-ScheduledTask $name
}

# The log starts anew each time, so it stays small.
Start-Always $tasks[0] "`"$root\bt-server.exe`" > `"$root\server\server.log`" 2>&1"
$up = $false
for ($i = 0; $i -lt 30 -and -not $up; $i++) {
    Start-Sleep 1
    try { $up = (Invoke-WebRequest http://127.0.0.1:8787/ -UseBasicParsing -TimeoutSec 5).StatusCode -eq 200 } catch { }
}
if (-not $up) { throw "the server does not answer; see $root\server\server.log" }

if ($Domain) {
    $busy = Get-NetTCPConnection -State Listen -LocalPort 80, 443 -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($busy) { throw "Port $($busy.LocalPort) is already used by $((Get-Process -Id $busy.OwningProcess).ProcessName). HTTPS needs ports 80 and 443; ask before stopping that program." }
    $folder = $root.Replace('\', '/')
    [IO.File]::WriteAllText("$root\Caddyfile", @"
{
	admin off
	persist_config off
	storage file_system "$folder/certificates"
}
$Domain {
	encode
	header Strict-Transport-Security max-age=31536000
	reverse_proxy 127.0.0.1:8787
}
"@)
    & "$root\caddy.exe" validate --config "$root\Caddyfile" --adapter caddyfile
    if ($LASTEXITCODE) { throw 'Caddy does not accept its settings' }
    if (-not (Get-NetFirewallRule -DisplayName 'Backtester HTTPS' -ErrorAction SilentlyContinue)) {
        New-NetFirewallRule -DisplayName 'Backtester HTTPS' -Direction Inbound -Action Allow -Protocol TCP -LocalPort 80, 443 -Program "$root\caddy.exe" | Out-Null
    }
    Start-Always $tasks[1] "`"$root\caddy.exe`" run --config `"$root\Caddyfile`" --adapter caddyfile > `"$root\certificates\caddy.log`" 2>&1"
    Write-Host "DONE. In a minute, anyone can use https://$Domain. You choose what they can test at https://$Domain/#admin. If it does not open, see $root\certificates\caddy.log"
} else {
    Write-Host 'DONE. Open http://127.0.0.1:8787 on this VPS. Other people can reach it after you run this again with -Domain.'
}
