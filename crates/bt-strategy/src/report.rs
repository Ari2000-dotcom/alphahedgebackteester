//! Results as plain rows, which can be sent, stored and written as CSV. Money is in paise.

use crate::{Backtest, Summary};
use bt_core::{Action, Reason};
use bt_data::Side;
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, Write};

pub fn rupees(paise: i64) -> String {
    format!("{}{}.{:02}", if paise < 0 { "-" } else { "" }, paise.abs() / 100, paise.abs() % 100)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TradeRow {
    pub date: NaiveDate,
    pub dte: u32,
    /// From 1.
    pub leg: u32,
    /// 0 for the first entry of the day, then 1 for each re-entry.
    pub n: u32,
    pub action: String,
    pub side: String,
    pub expiry: NaiveDate,
    pub strike: i32,
    pub quantity: i64,
    /// Seconds since midnight.
    pub entry_sec: u32,
    pub entry: i32,
    pub exit_sec: u32,
    pub exit: i32,
    pub reason: String,
    pub points: i32,
    pub gross: i64,
    pub charges: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DayRow {
    pub date: NaiveDate,
    pub expiry: NaiveDate,
    pub dte: u32,
    pub trades: u32,
    pub gross: i64,
    pub charges: i64,
    pub skipped: Option<String>,
    pub notes: String,
}

/// Trades by date, leg and entry; days by date.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rows {
    pub trades: Vec<TradeRow>,
    pub days: Vec<DayRow>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Totals {
    pub days: usize,
    pub trades: usize,
    pub gross: i64,
    pub charges: i64,
    pub net: i64,
    pub win_percent: f64,
    pub drawdown: i64,
    /// Number of skipped days for each reason.
    pub skipped: BTreeMap<String, usize>,
}

impl Rows {
    pub fn of(b: &Backtest) -> Self {
        let mut rows = Rows::default();
        for day in &b.days {
            let (gross, charges) = day.gross_and_charges();
            rows.days.push(DayRow {
                date: day.date,
                expiry: day.expiry,
                dte: day.dte,
                trades: day.trades.len() as u32,
                gross,
                charges,
                skipped: day.skipped.clone(),
                notes: day.notes.join("; "),
            });
            rows.trades.extend(day.trades.iter().map(|r| {
                let (x, o) = (&r.trade, &r.trade.order);
                let reason = match x.reason {
                    Reason::Stop => "SL",
                    Reason::Trail => "TRAIL",
                    Reason::Target => "TARGET",
                    Reason::Time => "TIME",
                    Reason::OverallStop => "OVERALL SL",
                    Reason::OverallTarget => "OVERALL TARGET",
                    Reason::OverallLock => "PROFIT LOCK",
                };
                TradeRow {
                    date: day.date,
                    dte: day.dte,
                    leg: o.leg as u32 + 1,
                    n: o.attempt,
                    action: if o.action == Action::Buy { "BUY" } else { "SELL" }.into(),
                    side: if o.side == Side::Call { "CE" } else { "PE" }.into(),
                    expiry: r.expiry,
                    strike: o.strike,
                    quantity: r.quantity,
                    entry_sec: x.entry_sec,
                    entry: x.entry,
                    exit_sec: x.exit_sec,
                    exit: x.exit,
                    reason: reason.into(),
                    points: x.pnl(),
                    gross: r.gross,
                    charges: r.charges,
                }
            }));
        }
        rows
    }

    pub fn totals(&self) -> Totals {
        let (mut t, mut skipped) = (Summary::default(), BTreeMap::new());
        for d in &self.days {
            match &d.skipped {
                Some(why) => *skipped.entry(why.clone()).or_default() += 1,
                None => t.add(d.gross, d.charges, d.trades as usize),
            }
        }
        let (win_percent, drawdown) = (t.win_percent(), t.drawdown);
        Totals { days: t.days, trades: t.trades, gross: t.gross, charges: t.charges, net: t.net, win_percent, drawdown, skipped }
    }

    pub fn write_trades(&self, w: &mut impl Write) -> io::Result<()> {
        let clock = |s: u32| format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
        writeln!(w, "date,dte,leg,n,action,type,expiry,strike,quantity,entry_time,entry,exit_time,exit,reason,points,gross,charges,net")?;
        for t in &self.trades {
            writeln!(w, "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}", t.date, t.dte, t.leg, t.n, t.action, t.side, t.expiry, t.strike,
                t.quantity, clock(t.entry_sec), rupees(t.entry.into()), clock(t.exit_sec), rupees(t.exit.into()), t.reason, rupees(t.points.into()),
                rupees(t.gross), rupees(t.charges), rupees(t.gross - t.charges))?;
        }
        w.flush()
    }

    pub fn write_days(&self, w: &mut impl Write) -> io::Result<()> {
        writeln!(w, "date,weekday,expiry,dte,trades,gross,charges,net,total,skipped,notes")?;
        let mut total = 0;
        for d in &self.days {
            let net = d.gross - d.charges;
            total += net;
            writeln!(w, "{},{},{},{},{},{},{},{},{},{},{}", d.date, d.date.format("%a"), d.expiry, d.dte, d.trades, rupees(d.gross), rupees(d.charges),
                rupees(net), rupees(total), d.skipped.as_deref().unwrap_or(""), d.notes)?;
        }
        w.flush()
    }
}
