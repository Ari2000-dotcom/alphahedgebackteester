//! Runs a settings file over its dates, one day per core.

use crate::plan::Plan;
use crate::settings::{ExpiryPick, MissingIndex, Settings};
use anyhow::{ensure, Context, Result};
use bt_core::{run, Rules, Trade};
use bt_data::{Calendar, Day, DayKey, Kind, Source};
use chrono::{Datelike, NaiveDate};
use rayon::prelude::*;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

pub struct Backtest {
    /// In date order. Days left out by the dte or weekday filter are not listed.
    pub days: Vec<DayReport>,
}

pub struct DayReport {
    pub date: NaiveDate,
    /// The nearest expiry, which the day's DTE is counted to.
    pub expiry: NaiveDate,
    pub dte: u32,
    pub trades: Vec<TradeReport>,
    pub notes: Vec<String>,
    pub skipped: Option<String>,
}

pub struct TradeReport {
    pub trade: Trade,
    pub expiry: NaiveDate,
    pub quantity: i64,
    /// Paise for the whole quantity.
    pub gross: i64,
    pub charges: i64,
}

impl TradeReport {
    pub fn net(&self) -> i64 {
        self.gross - self.charges
    }
}

impl DayReport {
    pub(crate) fn new(date: NaiveDate, expiry: NaiveDate, dte: u32) -> Self {
        Self { date, expiry, dte, trades: vec![], notes: vec![], skipped: None }
    }

    pub fn gross_and_charges(&self) -> (i64, i64) {
        self.trades.iter().fold((0, 0), |a, r| (a.0 + r.gross, a.1 + r.charges))
    }

    pub fn net(&self) -> i64 {
        self.trades.iter().map(TradeReport::net).sum()
    }
}

/// Totals in paise over days in date order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Summary {
    pub days: usize,
    pub trades: usize,
    pub gross: i64,
    pub charges: i64,
    pub net: i64,
    /// Days with a profit.
    pub wins: usize,
    pub worst_day: i64,
    /// Largest fall of the running total from its highest point so far, counted from day to day.
    pub drawdown: i64,
    peak: i64,
}

impl Summary {
    pub fn add(&mut self, gross: i64, charges: i64, trades: usize) {
        let net = gross - charges;
        self.days += 1;
        self.trades += trades;
        self.gross += gross;
        self.charges += charges;
        self.net += net;
        self.wins += usize::from(net > 0);
        self.worst_day = self.worst_day.min(net);
        self.peak = self.peak.max(self.net);
        self.drawdown = self.drawdown.max(self.peak - self.net);
    }

    pub fn per_day(&self) -> i64 {
        self.net / self.days.max(1) as i64
    }

    pub fn win_percent(&self) -> f64 {
        100.0 * self.wins as f64 / self.days.max(1) as f64
    }

    /// Without any drawdown this is the net profit itself, in paise.
    pub fn net_per_drawdown(&self) -> f64 {
        self.net as f64 / self.drawdown.max(1) as f64
    }
}

/// How many trading days a run would replay.
pub fn count_days(source: &impl Source, calendar: &Calendar, s: &Settings) -> Result<usize> {
    Ok(pick_days(source, calendar, &source.expiries(&s.index), &[s])?.len())
}

/// Date, nearest expiry and DTE of every day a run replays.
pub fn list_days(source: &impl Source, calendar: &Calendar, s: &Settings) -> Result<Vec<(NaiveDate, NaiveDate, u32)>> {
    pick_days(source, calendar, &source.expiries(&s.index), &[s])
}

/// Replays one day of `list_days`.
pub fn run_day(source: &impl Source, calendar: &Calendar, s: &Settings, (date, expiry, dte): (NaiveDate, NaiveDate, u32)) -> Result<DayReport> {
    one_day(source, calendar, s, &source.expiries(&s.index), date, expiry, dte)
}

fn one_day(
    source: &impl Source, calendar: &Calendar, s: &Settings, expiries: &[NaiveDate], date: NaiveDate, expiry: NaiveDate, dte: u32,
) -> Result<DayReport> {
    let mut report = DayReport::new(date, expiry, dte);
    load_day(source, calendar, &[s], expiries, date, expiry)
        .and_then(|data| replay(calendar, s, expiries, &data, &mut report))
        .with_context(|| format!("{} {date}", s.index))?;
    Ok(report)
}

/// `progress` is told how many of all days are done. The run stops with an error once it returns false.
pub fn run_backtest(
    source: &impl Source, calendar: &Calendar, s: &Settings, progress: impl Fn(usize, usize) -> bool + Sync,
) -> Result<Backtest> {
    let expiries = source.expiries(&s.index);
    let picked = pick_days(source, calendar, &expiries, &[s])?;
    let (done, all) = (AtomicUsize::new(0), picked.len());
    ensure!(progress(0, all), "stopped");
    let days = picked
        .into_par_iter()
        .map(|(date, expiry, dte)| {
            let report = one_day(source, calendar, s, &expiries, date, expiry, dte)?;
            ensure!(progress(done.fetch_add(1, Relaxed) + 1, all), "stopped");
            Ok(report)
        })
        .collect::<Result<_>>()?;
    Ok(Backtest { days })
}

/// Whether the dte and weekday filters let a day through.
pub(crate) fn wanted(s: &Settings, date: NaiveDate, dte: u32) -> bool {
    (s.dte.is_empty() || s.dte.contains(&dte)) && (s.weekdays.is_empty() || s.weekdays.contains(&date.weekday()))
}

/// Date, nearest expiry and DTE of every day that at least one of the settings wants. All share one index and period.
pub(crate) fn pick_days(source: &impl Source, calendar: &Calendar, expiries: &[NaiveDate], all: &[&Settings]) -> Result<Vec<(NaiveDate, NaiveDate, u32)>> {
    let s = all.first().context("no settings")?;
    let last = source.last_day(&s.index).with_context(|| format!("MarketDB has no options for {}", s.index))?;
    let mut picked = Vec::new();
    for &date in calendar.trading_days(s.from, s.to.min(last)) {
        // The expiry comes from the full list, not from what has data that day, so a gap cannot shift DTE.
        let Some(expiry) = calendar.open_expiries(&s.index, expiries, date).next() else { continue };
        let Some(dte) = calendar.dte(date, expiry) else { continue };
        if all.iter().any(|s| wanted(s, date, dte)) {
            picked.push((date, expiry, dte));
        }
    }
    ensure!(!picked.is_empty(), "no trading day matches the dates, dte and weekdays");
    Ok(picked)
}

/// Prices of one day.
pub(crate) struct DayData {
    /// Every expiry the settings use. None if MarketDB does not have it.
    options: Vec<(NaiveDate, Option<Day>)>,
    spot: Option<Day>,
}

pub(crate) fn load_day(
    source: &impl Source, calendar: &Calendar, all: &[&Settings], expiries: &[NaiveDate], date: NaiveDate, nearest: NaiveDate,
) -> Result<DayData> {
    let index = &all.first().context("no settings")?.index;
    let load = |kind, expiry| -> Result<Option<Day>> {
        source.load(&DayKey { underlying: index.clone(), kind, date, expiry })
    };
    let mut picks: Vec<ExpiryPick> = Vec::new();
    for leg in all.iter().flat_map(|s| &s.legs) {
        if !picks.contains(&leg.expiry) {
            picks.push(leg.expiry);
        }
    }
    let mut dates = vec![nearest];
    for e in picks.into_iter().filter_map(|p| choose(calendar, index, expiries, date, p)) {
        if !dates.contains(&e) {
            dates.push(e);
        }
    }
    let options = dates.into_iter().map(|e| Ok((e, load(Kind::Options, Some(e))?))).collect::<Result<_>>()?;
    Ok(DayData { options, spot: load(Kind::Spot, None)? })
}

fn choose(calendar: &Calendar, index: &str, expiries: &[NaiveDate], date: NaiveDate, pick: ExpiryPick) -> Option<NaiveDate> {
    let mut ahead = calendar.open_expiries(index, expiries, date);
    let mut monthly = calendar.open_expiries(index, expiries, date).filter(|e| calendar.is_monthly(index, *e));
    match pick {
        ExpiryPick::Nearest => ahead.next(),
        ExpiryPick::Next => ahead.nth(1),
        ExpiryPick::Monthly => monthly.next(),
        ExpiryPick::NextMonthly => monthly.nth(1),
    }
}

/// Runs the settings on one day.
pub(crate) fn replay(calendar: &Calendar, s: &Settings, expiries: &[NaiveDate], data: &DayData, out: &mut DayReport) -> Result<()> {
    let date = out.date;
    // The nearest expiry comes first: the index level is worked out from it when index prices are missing.
    let mut used = vec![out.expiry];
    let mut slots = Vec::new();
    for leg in &s.legs {
        let Some(e) = choose(calendar, &s.index, expiries, date, leg.expiry) else {
            out.skipped = Some("no such expiry".into());
            return Ok(());
        };
        slots.push(used.iter().position(|u| *u == e).unwrap_or_else(|| {
            used.push(e);
            used.len() - 1
        }));
    }
    let mut options = Vec::new();
    for (i, e) in used.iter().enumerate() {
        match data.options.iter().find(|o| o.0 == *e).and_then(|o| o.1.as_ref()) {
            Some(d) => options.push(d),
            None => {
                let which = if i == 0 { "nearest" } else { "further" };
                out.skipped = Some(format!("no option prices for the {which} expiry"));
                return Ok(());
            }
        }
    }
    let spot = data.spot.as_ref();
    if spot.is_none() {
        if s.missing_index == MissingIndex::SkipDay {
            out.skipped = Some("no index prices".into());
            return Ok(());
        }
        out.notes.push("index level taken from options".into());
    }
    let lot_size = *s.lot_size.on(date).with_context(|| format!("lot_size has no value for {date}"))?;
    let charges = s.charges.on(date).with_context(|| format!("charges have no value for {date}"))?;
    let rules = Rules { fill: s.fill_model()?, stale: 60, close: s.exit.0, skip_bad_prints: true, overall: s.overall(lot_size)? };
    let result = run(&options, spot.and_then(Day::underlying), rules, &mut Plan::new(s, &slots)?);

    out.skipped = result.skipped;
    out.notes.extend(result.notes);
    out.trades = result
        .trades
        .into_iter()
        .map(|t| {
            let quantity = t.order.lots as i64 * lot_size as i64;
            let back = if t.order.action == bt_core::Action::Buy { bt_core::Action::Sell } else { bt_core::Action::Buy };
            TradeReport {
                trade: t,
                expiry: used[t.order.expiry],
                quantity,
                gross: t.pnl() as i64 * quantity,
                charges: charges.order(t.order.action, t.entry as i64 * quantity) + charges.order(back, t.exit as i64 * quantity),
            }
        })
        .collect();
    out.trades.sort_by_key(|t| (t.trade.order.leg, t.trade.order.attempt));
    Ok(())
}
