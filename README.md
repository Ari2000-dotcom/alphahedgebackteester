# Backtest engine

## Setting up another PC

The prices are not on GitHub. Everything else is, and it works from any folder.

1. Install Git, Node.js 22 or newer, and Rust from https://rustup.rs. When Rust asks, also install the Visual Studio C++
   build tools.
2. In PowerShell:

       git clone https://github.com/Ari2000-dotcom/alphahedgebackteester.git
       cd alphahedgebackteester
       rustup target add wasm32-unknown-unknown
       powershell -ExecutionPolicy Bypass -File build.ps1

3. Copy prices into `vps\data`, for example by USB drive: any of the `.days` files from `vps\data` on the first PC. One file
   is one index and year, so `NIFTY_2024.days` alone is enough to begin.
4. Run `target\release\bt-server.exe` and open http://127.0.0.1:8787.

The commands `bt run`, `bt sweep` and `bt verify` read the original MarketDB instead. Set `BT_DATA` to its folder if it is not
at `G:\MarketDB\MarketDB`. `bt verify` also needs `nautilus\.venv` with `nautilus/requirements.txt`.

Rust engine for intraday options backtests on MarketDB. MarketDB is only ever read.

## Step 1 (done): data loader and packed cache

- `crates/bt-data`: finds every day in MarketDB, reads it, and keeps a packed copy that loads almost instantly.
- `crates/bt-cli`: the `bt` program. Run `target\release\bt.exe help`.

Build and test: `cargo build --release`, `cargo test --release`

The cache goes to `%LOCALAPPDATA%\BacktestEngine\cache`. Keep it on the fastest disk (set `BT_CACHE` to move it).
It can be deleted at any time; it is rebuilt from MarketDB. It is not trimmed automatically yet: use `bt trim 10`.

Ticks are stored as recorded. Bad prints are not removed at this level.

## Accuracy check

    target\release\bt.exe daily out\ALL.csv      (use an empty out folder)
    python tools\check_daily.py out

Checked 2026-12-22: 6.33 billion ticks. All 2,659,990 contract-days listed once in the `daily` table match exactly
(open, high, low, close, tick count). Expected differences, both caused by the `daily` table:

- 2022-08-04 has no BANKNIFTY or FINNIFTY rows in `daily`, but the Parquet files have the ticks (754 contracts).
- 19 SENSEX/BANKEX futures days are listed twice in `daily`, each row with part of the ticks. The parts add up.

A Parquet row group can hold more than one day (131 do), so rows must be filtered by date.

## Step 2 (done): engine

`crates/bt-core` replays a day as events in time order. Strategies can only read prices up to the current moment.

## Step 3 (done): DTE and strategies from a settings file

    target\release\bt.exe run examples\strangle_delta.json out\strangle     writes trades.csv and days.csv
    target\release\bt.exe dte NIFTY 2023-06-26                              nearest expiry and DTE

### DTE

DTE is the number of trading days to the actual expiry: 0 on expiry day, 1 on the trading day before.
Weekends and holidays never count. Full special Saturday/Sunday sessions count; evening Muhurat sessions do not.

`calendar/` holds the trading days and actual expiry dates. **Run `python tools\build_calendar.py` after adding data to
MarketDB**, or new days are not tested. It handles expiries moved by a holiday, contracts the exchange moved to another
weekday, and files named after a day on which the contract did not really expire. It knows trading days up to the end
of the calendars in MarketDB\_expiries (2026-12-31).

### Settings

| Name | Values |
|---|---|
| `index`, `from`, `to`, `entry`, `exit` | `"NIFTY"`, `"2023-01-01"`, ..., `"09:30"`, `"15:15"` |
| `dte`, `weekdays` | `[0, 1]`, `["Mon"]`; leave out for all days |
| `legs` | 1 to 20 legs, see below |
| `overall` | `stop`, `target`, `lock` {`at`, `keep`, `trail` {`every`, `step`}}; each `{"rupees": 5000}` or `{"points": 40}` |
| `fill` | `"trigger"` or `{"later": {"delay": 1, "slippage": {"points": 0.5}}}` |
| `lot_size`, `charges` | the user's own; one value, or `[{"from": "2024-11-20", "value": 75}, ...]` |
| `missing_leg` | `"skip_day"` (default) or `"trade_others"` |
| `missing_index` | `"from_options"` (default: strike + call - put) or `"skip_day"` |

Leg: `action` buy/sell, `type` CE/PE, `lots`, `expiry` nearest/next/monthly/next_monthly, `strike`, `stop`, `target`,
`trail` {`every`, `step`}, `reentry` {`times`, `after`, `strike` new/same, `wait`}. Amounts are `{"percent": 50}` of the
entry price or `{"points": 20}`.

Strike: `"atm"`, `{"otm": 2}` (negative is in the money), `{"premium": 100}`, `{"premium_at_least": 100}`,
`{"premium_at_most": 100}`, `{"delta": 0.25}`.

Charges: `brokerage_per_order`, `brokerage_percent` (with both, the lower), `stt_sell_percent`, `exchange_percent`,
`sebi_percent`, `stamp_buy_percent`, `gst_percent`. Anything left out is zero. The rates in `examples/` are samples.

Combined rules use profit before charges and are checked at the end of each second. An unknown name is an error.

### Checks (2026-12-22)

- Straddle: all 9,357 trades have the same prices, times and P&L as the Python rules. Seven trades show expiry
  2023-06-28 instead of 2023-06-29, which was a holiday.
- DTE: equal to the MarketDB calendars on 1,939 of 1,939 NIFTY and 833 of 834 SENSEX days. The other, 2023-08-11, was
  itself an expiry.
- Premium strikes, trailing stop, and overall stop, target and lock: 46 days equal to a separate Python replay.

    python tools\reference_straddle.py out\straddle        (about 2 minutes, once)
    target\release\bt.exe run examples\straddle_python_rules.json out\rules
    python tools\compare_trades.py out\rules\trades.csv out\straddle\fixed.csv
    python tools\check_dte.py
    target\release\bt.exe run examples\check_rules.json out\check
    python tools\check_rules.py out\check

### Known limits

Intraday only. No reports, walk-forward or portfolio yet. Bad prints are recognised using the next tick. Charges do not
include exercise tax on options held to settlement, because every position is closed at `exit`.

## Parameter sweeps (done)

    target\release\bt.exe sweep examples\sweep_straddle.json out\sweep

Runs every combination of the listed values. Each day is loaded once and replayed for all of them.

    {
      "base": "straddle_later.json",
      "rank": "net",
      "vary": [
        {"name": "stop",  "set": ["legs.*.stop.percent"], "range": {"from": 20, "to": 110, "step": 10}},
        {"name": "entry", "set": ["entry"], "range": {"from": "09:20", "to": "10:20", "step": "00:15"}},
        {"name": "call",  "set": ["legs.1.strike"], "values": ["atm", {"otm": 2}, {"delta": 0.3}]}
      ]
    }

- `base` is a settings file next to the sweep file, or the settings themselves.
- `set` names any setting except `index`, `from`, `to` and `name`. Legs count from 1; `*` means all legs. All settings in
  one `set` get the same value.
- `rank`: `net` (default) or `net_per_drawdown`.
- At most 10,000 combinations, and 10 million combinations x days. Impossible combinations (exit before entry) are left
  out and counted.

`results.csv` has one row per combination, best first, with the net of each year. `neighbours_net` is the average net of
the combinations one step away; a good row with bad neighbours is probably luck. `top\1.json` to `10.json` are complete
settings files for `bt run` and `bt verify`.

Check: `python tools\check_sweep.py examples\sweep_straddle.json out\sweep 20` rebuilds random rows by itself, runs them
one by one and adds them up again. 2026-12-22: 36 of 36 equal in two sweeps (500 and 216 combinations).

## Website and server (done; not on the VPS yet)

    powershell -ExecutionPolicy Bypass -File build.ps1        builds everything, and fills `vps/`
    target\release\bt-server.exe                              then open http://127.0.0.1:8787

Anyone who opens the website can run backtests: no login, no download. They run in the visitor's own browser.

- `crates/bt-web`: the engine as WebAssembly. `web/src/worker.ts` loads one copy per processor core, fetches days and keeps
  them compressed in memory (at most 1.5 GB) until the page is closed. **Prices must never be written to the visitor's disk.**
- `web/`: React + TypeScript. `web/src/engine.ts` hands the days to the workers and sends back the result.
- `crates/bt-server`: website, queue, results and prices. It never runs a backtest.
- `vps/data`: the prices the server sends, made by `bt pack vps\data`. One file per index and year, holding every option
  and spot tick exactly, as changes from the tick before. Days are sent as stored, so the server unpacks and caches
  nothing and does not need MarketDB. Futures and INDIAVIX are left out, because no strategy uses them. Packing
  compares every day with MarketDB, and the browser checks every day it receives.
- `crates/bt-agent`: does the same as the browser, as a separate program. Only for `tools/check_server.py`; not on the website.
- Backtests, days and trades are in one DuckDB file, `%LOCALAPPDATA%\BacktestEngine\server\app.duckdb` (on the VPS
  `C:\Backtester\server`), without market prices. Money is in paise. Only one program can open it.

**Admin:** the first start prints a key once. With it, the page `#admin` decides which indexes and years are open, or closes
the website. At first everything is open. If the key is lost, stop the server and run `bt-server new-admin-key`.

Each browser gets a random secret in a cookie, only so that it sees its own backtests. What is open is checked at every
request, and a day is only sent for a test that is running and includes it. If a page is closed, its test waits again after
15 s and goes on when that browser opens the website again.

All tests of a visitor run side by side and share the prices in memory.

**Limits:** 100 tests at the same time per browser; 10 GB of prices (`BT_DAILY_GB`) and 5,000 tests a day per internet
address; the newest 100 tests per browser, and 20,000 tests or 50 million rows (about 6 GB) of everybody together.

This is not copy protection: prices reach the visitor's PC, so a skilled visitor can keep what is open. Open only what may
be public.

Environment: BT_HOME (results), BT_HOST (the public name), BT_BIND, BT_WEB, BT_STORE, BT_DAILY_GB.
**After adding data:** stop the server, run `python tools\build_calendar.py` and `bt pack vps\data` (only changed days are
packed again), and start it. On the VPS only the changed files need replacing. A new setting must be added in `web/src/types.ts` too.

Check: `python tools\check_server.py` (about 1.5 minutes) tests what is open, the limits, a closed page, a killed server and many
requests at once with a temporary database.

`build.ps1` also fills `vps/`, the folder that goes to the VPS. `deploy/README.md` explains how.

## NautilusTrader as a checker (done)

    target\release\bt.exe verify examples\strangle_delta.json --days 60

runs a settings file in the Rust engine and in [NautilusTrader](https://github.com/nautechsystems/nautilus_trader) 1.231.0
(LGPL-3.0), and compares every field of every trade. `--days 0` compares all days. It fails if anything differs.

Install once: `py -3.12 -m venv nautilus\.venv`, then
`nautilus\.venv\Scripts\python -m pip install -r nautilus\requirements.txt`. The Rust engine does not depend on it.

- `nautilus/strategy.py`: the settings rules, written separately from the Rust code. **A new setting must be added in both.**
- `nautilus/market.py`: feeds MarketDB into Nautilus. `nautilus/verify.py`: runs both and compares.
- Both read `calendar/`, and both use the same rule for bad prints, so a mistake in those would not be noticed here.
- Orders fill at the next recorded price at least one second later. `"trigger"` fills are compared with a 1 second delay.
  (On its own, a Nautilus LatencyModel fills at the latest known price instead. MarketDB has no quotes, so the next price is safer.)

Checked 2026-12-22, no differences: straddle, premium strikes, delta strangle, iron condor, BANKNIFTY with next and
monthly expiries, and SENSEX including days without index prices (608 trades on 148 replayed days).

**What a pass means:** no difference on the days replayed, for the rules that strategy uses. Planted errors show the limit:
a stop 5% too wide was found on 18 of 20 days, and a stop firing one paise late was found on 7 of 60 straddle days, but the
same one-paise error passed on 40 days of `verify_mixed.json`, where no price landed exactly on a stop. Use more days
(`--days 0`) before relying on a strategy.
