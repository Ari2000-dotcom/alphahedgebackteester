# Putting the backtester on the VPS (Windows 10 / Server 2016 or newer, C: drive)

Everything is in `G:\BacktestEngine\vps` (about 6 GB). The VPS does not need MarketDB, Python or anything else.

1. Point the domain (an A record) to the IP address of the VPS. If the VPS provider has its own firewall, allow ports 80
   and 443 there.
2. Copy the whole `vps` folder to the VPS as `C:\Backtester`.
3. On the VPS, open PowerShell as administrator:

       powershell -ExecutionPolicy Bypass -File C:\Backtester\install.ps1 -Domain backtest.example.com

   It checks every file, prints the admin key **once**, starts the server and Caddy (HTTPS) and makes them start with
   Windows. Without `-Domain` the website works only on the VPS itself.
4. Open `https://<domain>/#admin`, log in with the admin key and choose which indexes and years are open. **At first
   everything is open to anyone.** To choose before the public can come in, run the installer without `-Domain` first.

**Updating:** run `install.ps1 -Stop` on the VPS, copy the changed files and `files.sha256`, then run `install.ps1`.
Never copy over or delete `C:\Backtester\server`: it holds the users and results. Back that folder up while stopped.

**Removing:** `install.ps1 -Stop`, then delete the two "Backtester" tasks in Task Scheduler, the firewall rule
"Backtester HTTPS" and the folder.

Checked 2026-12-23 on this PC: the server, website, browser engine and Caddy, run from the `vps` folder. Not checked: the
installer's own Windows steps (tasks, folder rights, firewall) and a real certificate. Those need the VPS.

# Only if you also want the original MarketDB there

The backtester does not use it. This takes 15 GB more, plus the upload.

1. On this PC, after MarketDB changes: `python deploy\make_update.py`. It packs only what the pack in
   `G:\MarketDB\_vps_pack` lacks or has in an older version, into `deploy\marketdb`.
2. Copy to one folder on the VPS, such as `C:\Upload`:
   - everything in `G:\MarketDB\_vps_pack`
   - everything in `G:\BacktestEngine\deploy\marketdb`
   - `deploy\setup-marketdb.ps1`
3. On the VPS, in PowerShell:

       powershell -ExecutionPolicy Bypass -File C:\Upload\setup-marketdb.ps1 -From C:\Upload

   It checks every file, unpacks to `C:\MarketDB`, and refuses to overwrite. It needs about 17 GB free besides the upload.
4. If the old pack is already unpacked there, upload only `deploy\marketdb` and the script, and add `-UpdateOnly`.
5. Delete `C:\Upload` when it is done.

Do not use `_vps_pack` without the update: it was made before the fill of 2026-12-21.

Checked 2026-12-22 with a full copy on this PC: 2,083 of 2,083 files identical, and the engine gives the same trades.
