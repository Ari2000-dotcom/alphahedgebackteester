use anyhow::{bail, Context, Result};
use bt_data::{read_day, Cache, Calendar, Catalog, Day, DayKey, Kind, Local, Side, Store};
use bt_strategy::{rupees, run_backtest, DayReport, Rows, Settings, Summary, Sweep};
use chrono::{Datelike, NaiveDate};
use std::collections::BTreeSet;
use rayon::prelude::*;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

const HELP: &str = "\
bt list                              what MarketDB holds
bt load INDEX FROM TO [--no-checksum]  load each day's nearest expiry through the cache
bt daily OUT.csv [INDEX]             open/high/low/close/ticks of every contract, read without the cache
bt run SETTINGS.json OUT_FOLDER      run a backtest; writes trades.csv and days.csv
bt sweep SWEEP.json OUT_FOLDER       run many variations; writes results.csv and the 10 best as settings files
bt verify SETTINGS.json [--days N]   run it in NautilusTrader too and compare every trade (60 days; 0 = all)
bt dte INDEX [DATE]                  nearest expiry and trading days left, for one date or all
bt pack FOLDER                       write all options and spot prices for the server, as small as possible
bt trim GIGABYTES                    shrink the cache to this size

Folders: BT_DATA (default G:\\MarketDB\\MarketDB), BT_CACHE (default %LOCALAPPDATA%\\BacktestEngine\\cache)";

fn folder(var: &str, default: &str) -> PathBuf {
    std::env::var_os(var).map_or_else(|| default.into(), Into::into)
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    // One core stays free for the rest of the PC.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1));
    rayon::ThreadPoolBuilder::new().num_threads(threads).build_global()?;
    let cache = Cache::new(match std::env::var_os("BT_CACHE") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("LOCALAPPDATA").context("set BT_CACHE to a folder")?).join(r"BacktestEngine\cache"),
    });
    let calendar = || Calendar::open(&folder("BT_CALENDAR", concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\calendar")));
    let index_with = |calendar: &Calendar| -> Result<Catalog> {
        let t = Instant::now();
        let c = Catalog::open(&folder("BT_DATA", r"G:\MarketDB\MarketDB"), calendar)?;
        eprintln!("indexed MarketDB in {:.2?}", t.elapsed());
        Ok(c)
    };
    let open = || index_with(&calendar()?);
    match args[..] {
        ["list"] => list(&open()?),
        ["load", index, from, to] => load(&open()?, &calendar()?, &cache, index, from, to),
        ["load", index, from, to, "--no-checksum"] => load(&open()?, &calendar()?, &cache.without_checksum(), index, from, to),
        ["daily", out] => daily(&index_with(&Calendar::default())?, out, None),
        ["daily", out, index] => daily(&index_with(&Calendar::default())?, out, Some(index)),
        ["run", settings, out] => backtest(&open()?, &cache, &calendar()?, settings, out),
        ["sweep", file, out] => sweep(&open()?, &cache, &calendar()?, file, out),
        ["verify", settings, ref more @ ..] => verify(settings, more),
        ["dte", index] => dte(&open()?, &calendar()?, index, None),
        ["dte", index, date] => dte(&open()?, &calendar()?, index, Some(date.parse().context("bad date")?)),
        ["pack", out] => pack(&open()?, out.as_ref()),
        ["trim", gb] => {
            let gb: f64 = gb.parse().context("size must be a number")?;
            let (n, bytes) = cache.trim((gb.max(0.0) * 1e9) as u64)?;
            println!("removed {n} files, {:.2} GB", bytes as f64 / 1e9);
            Ok(())
        }
        [] | ["help" | "--help" | "-h"] => {
            println!("{HELP}");
            Ok(())
        }
        _ => bail!("unknown command\n\n{HELP}"),
    }
}

/// Only packs what changed since the last time.
fn pack(c: &Catalog, out: &Path) -> Result<()> {
    let files: BTreeSet<(&str, i32)> = c.keys().filter(|k| k.kind == Kind::Options).map(|k| (k.underlying.as_str(), k.date.year())).collect();
    let mut total = 0;
    for (index, year) in files {
        let t = Instant::now();
        let (new, days, bytes) = bt_data::pack(c, out, index, year).with_context(|| format!("cannot pack {index} {year}"))?;
        total += bytes;
        println!("{index} {year}: {new} of {days} days packed, {:.0} MB, {:.0} s", bytes as f64 / 1e6, t.elapsed().as_secs_f64());
    }
    let calendar = folder("BT_CALENDAR", concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\calendar"));
    for name in ["trading_days.csv", "expiries.csv"] {
        std::fs::copy(calendar.join(name), out.join(name))?;
    }
    println!("{:.2} GB, {} ticks", total as f64 / 1e9, Store::open(out)?.ticks());
    Ok(())
}

fn list(c: &Catalog) -> Result<()> {
    let mut rows: Vec<(&str, Kind, NaiveDate, NaiveDate, usize)> = Vec::new();
    for k in c.keys() {
        match rows.last_mut() {
            Some(r) if r.0 == k.underlying && r.1 == k.kind => {
                r.3 = r.3.max(k.date);
                r.4 += 1;
            }
            _ => rows.push((&k.underlying, k.kind, k.date, k.date, 1)),
        }
    }
    for (u, kind, from, to, n) in rows {
        println!("{u:<11}{:<9}{from} to {to}  {n} day files", kind.folder());
    }
    Ok(())
}

fn load(c: &Catalog, calendar: &Calendar, cache: &Cache, index: &str, from: &str, to: &str) -> Result<()> {
    let (from, to): (NaiveDate, NaiveDate) = (from.parse().context("bad FROM date")?, to.parse().context("bad TO date")?);
    let expiries = c.expiries(index);
    let nearest = |d: NaiveDate| calendar.open_expiries(index, &expiries, d).next();
    let keys: Vec<DayKey> = c
        .keys()
        .filter(|k| k.kind == Kind::Options && k.underlying == index && (from..=to).contains(&k.date) && k.expiry == nearest(k.date))
        .cloned()
        .collect();
    if keys.is_empty() {
        bail!("no option data for {index} in that period");
    }
    let (hits, built, ticks, bytes) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicU64::new(0), AtomicU64::new(0));
    let t = Instant::now();
    let sum = keys
        .par_iter()
        .map(|k| -> Result<i64> {
            let Some(x) = cache.load(c, k)? else { return Ok(0) };
            if x.hit { &hits } else { &built }.fetch_add(1, Relaxed);
            ticks.fetch_add(x.day.ticks() as u64, Relaxed);
            bytes.fetch_add(x.day.byte_len() as u64, Relaxed);
            // Reads every price, so the time covers real use of the data and not only opening files.
            Ok(x.day.contracts().map(|c| c.paise.iter().map(|&p| p as i64).sum::<i64>()).sum())
        })
        .try_reduce(|| 0, |a, b| Ok(a + b))?;
    let s = t.elapsed().as_secs_f64();
    let n = ticks.into_inner();
    println!(
        "{} days from cache, {} built, {n} ticks, {:.2} GB in {s:.2} s ({:.0} million ticks/s), price sum {sum}",
        hits.into_inner(),
        built.into_inner(),
        bytes.into_inner() as f64 / 1e9,
        n as f64 / s / 1e6
    );
    Ok(())
}

fn daily(c: &Catalog, out: &str, index: Option<&str>) -> Result<()> {
    let keys: Vec<&DayKey> = c.keys().filter(|k| index.is_none_or(|i| k.underlying == i)).collect();
    let mut w = BufWriter::new(std::fs::File::create(out)?);
    writeln!(w, "date,underlying,type,expiry,strike,open,high,low,close,ticks")?;
    let t = Instant::now();
    let mut total = 0u64;
    for part in keys.chunks(512) {
        let rows = part.par_iter().map(|k| Ok(read_day(c, k)?.map(|d| (d.ticks() as u64, summary(k, &d))))).collect::<Result<Vec<_>>>()?;
        for (n, text) in rows.into_iter().flatten() {
            total += n;
            w.write_all(text.as_bytes())?;
        }
    }
    w.flush()?;
    println!("{total} ticks read in {:.1?}", t.elapsed());
    Ok(())
}

fn summary(k: &DayKey, d: &Day) -> String {
    let mut s = String::new();
    let expiry = k.expiry.map_or(String::new(), |e| e.to_string());
    for x in d.contracts() {
        let (kind, strike) = match x.side {
            Side::Call => ("CE", x.strike.to_string()),
            Side::Put => ("PE", x.strike.to_string()),
            Side::Underlying => (if k.kind == Kind::Spot { "SPOT" } else { "FUT" }, String::new()),
        };
        let p = x.paise;
        let (hi, lo) = p.iter().fold((i32::MIN, i32::MAX), |(h, l), &v| (h.max(v), l.min(v)));
        s += &format!("{},{},{kind},{expiry},{strike},{},{hi},{lo},{},{}\n", k.date, k.underlying, p[0], p[p.len() - 1], p.len());
    }
    s
}

fn dte(c: &Catalog, calendar: &Calendar, index: &str, date: Option<NaiveDate>) -> Result<()> {
    let expiries = c.expiries(index);
    anyhow::ensure!(!expiries.is_empty(), "no options for {index}");
    let (from, to) = date.map_or((NaiveDate::MIN, NaiveDate::MAX), |d| (d, d));
    let days = calendar.trading_days(from, to);
    anyhow::ensure!(!days.is_empty(), "not a known trading day");
    println!("date,expiry,dte");
    for &d in days {
        let Some(e) = calendar.open_expiries(index, &expiries, d).next() else { continue };
        if let Some(n) = calendar.dte(d, e) {
            println!("{d},{e},{n}");
        }
    }
    Ok(())
}

fn backtest(c: &Catalog, cache: &Cache, calendar: &Calendar, settings: &str, out: &str) -> Result<()> {
    let text = std::fs::read_to_string(settings).with_context(|| format!("cannot read {settings}"))?;
    let s = Settings::parse(&text).with_context(|| settings.to_string())?;
    let t = Instant::now();
    let result = run_backtest(&Local { catalog: c, cache }, calendar, &s, |_, _| true)?;
    let took = t.elapsed();

    let out = PathBuf::from(out);
    std::fs::create_dir_all(&out)?;
    let create = |name: &str| -> Result<BufWriter<std::fs::File>> {
        let path = out.join(name);
        Ok(BufWriter::new(std::fs::File::create(&path).with_context(|| format!("cannot write {}", path.display()))?))
    };
    let rows = Rows::of(&result);
    rows.write_trades(&mut create("trades.csv")?)?;
    rows.write_days(&mut create("days.csv")?)?;

    println!("{} in {took:.2?}", if s.name.is_empty() { settings } else { &s.name });
    let traded: Vec<&DayReport> = result.days.iter().filter(|d| d.skipped.is_none()).collect();
    println!("{:<8}{:>6}{:>8}{:>15}{:>13}{:>15}{:>12}{:>7}{:>15}", "", "days", "trades", "gross", "charges", "net", "per day", "win %", "drawdown");
    let line = |name: &str, days: &[&DayReport]| {
        let mut t = Summary::default();
        for d in days {
            let (gross, charges) = d.gross_and_charges();
            t.add(gross, charges, d.trades.len());
        }
        println!("{name:<8}{:>6}{:>8}{:>15}{:>13}{:>15}{:>12}{:>7.1}{:>15}", t.days, t.trades, rupees(t.gross), rupees(t.charges), rupees(t.net),
            rupees(t.per_day()), t.win_percent(), rupees(t.drawdown));
    };
    line("all", &traded);
    for (name, from, to) in [("DTE 0", 0, 0), ("DTE 1", 1, 1), ("DTE 2", 2, 2), ("DTE 3", 3, 3), ("DTE 4", 4, 4), ("DTE 5+", 5, u32::MAX)] {
        let some: Vec<&DayReport> = traded.iter().copied().filter(|d| (from..=to).contains(&d.dte)).collect();
        if !some.is_empty() {
            line(name, &some);
        }
    }
    for (why, n) in rows.totals().skipped {
        println!("skipped {n}: {why}");
    }
    Ok(())
}

fn sweep(c: &Catalog, cache: &Cache, calendar: &Calendar, file: &str, out: &str) -> Result<()> {
    let text = std::fs::read_to_string(file).with_context(|| format!("cannot read {file}"))?;
    let near = std::path::Path::new(file).parent().unwrap_or(std::path::Path::new(""));
    let s = Sweep::parse(&text, |name| std::fs::read_to_string(near.join(name)).with_context(|| format!("cannot read {name}")))
        .with_context(|| file.to_string())?;
    let n = s.combinations.len();
    for (why, count) in &s.refused {
        println!("left out {count} combinations: {why}");
    }
    // Made first, so that a wrong folder is noticed before the work and not after it.
    let out = PathBuf::from(out);
    std::fs::create_dir_all(out.join("top"))?;
    let mut w = BufWriter::new(std::fs::File::create(out.join("results.csv")).context("cannot write results.csv")?);

    let t = Instant::now();
    let shown = AtomicU64::new(0);
    let result = s.run(&Local { catalog: c, cache }, calendar, |done, all| {
        let sec = t.elapsed().as_secs();
        if sec >= shown.load(Relaxed) + 5 && shown.fetch_max(sec, Relaxed) < sec {
            eprintln!("{done} of {all} days, {sec} s");
        }
    })?;
    let took = t.elapsed();

    let years: std::collections::BTreeSet<i32> = result.rows.iter().flat_map(|r| r.years.keys().copied()).collect();
    let plain = |v: &serde_json::Value| v.as_str().map_or_else(|| v.to_string(), String::from);
    let quoted = |t: String| if t.contains([',', '"', '\n']) { format!("\"{}\"", t.replace('"', "\"\"")) } else { t };
    let mut head: Vec<String> = vec!["rank".into()];
    head.extend(s.names.iter().map(|x| quoted(x.clone())));
    head.extend("days,skipped,trades,gross,charges,net,per_day,win_percent,drawdown,net_per_drawdown,worst_day,neighbours_net,years_up".split(',').map(String::from));
    head.extend(years.iter().map(i32::to_string));
    writeln!(w, "{}", head.join(","))?;
    for (i, r) in result.rows.iter().enumerate() {
        let t = &r.total;
        let mut row = vec![(i + 1).to_string()];
        row.extend(s.combinations[r.combination].values.iter().map(|v| quoted(plain(v))));
        row.extend([t.days.to_string(), r.skipped.to_string(), t.trades.to_string(), rupees(t.gross), rupees(t.charges), rupees(t.net), rupees(t.per_day()),
            format!("{:.1}", t.win_percent()), rupees(t.drawdown), if t.drawdown > 0 { format!("{:.2}", t.net_per_drawdown()) } else { String::new() },
            rupees(t.worst_day), r.neighbours.map_or(String::new(), rupees), format!("{}/{}", r.years.values().filter(|&&y| y > 0).count(), r.years.len())]);
        row.extend(years.iter().map(|y| r.years.get(y).map_or(String::new(), |&v| rupees(v))));
        writeln!(w, "{}", row.join(","))?;
    }
    w.flush()?;
    for i in 1..=10 {
        let path = out.join("top").join(format!("{i}.json"));
        match result.rows.get(i - 1) {
            Some(r) => std::fs::write(path, serde_json::to_string_pretty(&s.combinations[r.combination].json)?)?,
            // Left from an earlier sweep into the same folder.
            None if path.exists() => std::fs::remove_file(path)?,
            None => {}
        }
    }

    println!("{n} combinations on {} days, {} replays in {took:.1?}", result.days, n * result.days);
    let up = result.rows.iter().filter(|r| r.total.net > 0).count();
    println!("{up} of {n} made a profit; the middle one made {}", rupees(result.rows[n / 2].total.net));
    println!("{:<5}{:>8}{:>15}{:>15}{:>15}{:>10}  values", "rank", "trades", "net", "neighbours", "drawdown", "years up");
    for (i, r) in result.rows.iter().take(10).enumerate() {
        let values: Vec<String> = s.names.iter().zip(&s.combinations[r.combination].values).map(|(n, v)| format!("{n} {}", plain(v))).collect();
        println!("{:<5}{:>8}{:>15}{:>15}{:>15}{:>10}  {}", i + 1, r.total.trades, rupees(r.total.net), r.neighbours.map_or(String::new(), rupees),
            rupees(r.total.drawdown), format!("{}/{}", r.years.values().filter(|&&y| y > 0).count(), r.years.len()), values.join(", "));
    }
    Ok(())
}

/// Hands over to nautilus/verify.py, which runs in its own Python environment.
fn verify(settings: &str, more: &[&str]) -> Result<()> {
    let dir = folder("BT_NAUTILUS", concat!(env!("CARGO_MANIFEST_DIR"), r"\..\..\nautilus"));
    let python = dir.join(r".venv\Scripts\python.exe");
    anyhow::ensure!(python.exists(), "NautilusTrader is not installed; see README.md");
    let status = std::process::Command::new(python)
        .arg(dir.join("verify.py"))
        .arg(settings)
        .args(more)
        .env("BT_EXE", std::env::current_exe()?)
        .status()?;
    anyhow::ensure!(status.success(), "the engines do not agree, or the check could not run");
    Ok(())
}
