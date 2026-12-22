# Options backtester

README.md explains the parts, commands and formats. Read it first. deploy/README.md is about the VPS.

## Rules the owner has set
- MarketDB is only read, never changed. Prices never go to GitHub.
- Backtests run on the visitor's own CPU and RAM, in the browser. No price may be saved on their disk.
- Anyone can use the website without a login. All backtests of a visitor run side by side; none waits for another.
- Storage is DuckDB. No PostgreSQL.
- DTE counts trading days to the actual expiry date, never calendar days.
- Charges, lot size and slippage belong to the user's settings, never to the code.
- The result sheet of the website is not designed yet: the owner will say how.
- Work step by step and explain in simple words.

## Before calling a change done
- `cargo test --release` and `cargo clippy --release --all-targets`
- `python tools/check_server.py` (needs all prices in vps/data, and MarketDB)
- A rule that changes trades must be in both the engine and nautilus/strategy.py; `bt verify` compares them.
- After a change to the engine or website run `build.ps1`, which also fills `vps/`.

## Not done yet
Result sheet, sweeps on the website, walk-forward, portfolio, stress and overnight backtests, first run on the VPS.
