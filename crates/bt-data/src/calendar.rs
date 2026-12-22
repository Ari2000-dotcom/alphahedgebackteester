//! Trading days and actual expiry dates. DTE is counted in trading days, never calendar days.
//! The files are made by tools/build_calendar.py.

use anyhow::{ensure, Context, Result};
use chrono::NaiveDate;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

/// An empty calendar changes no expiry and knows no DTE.
#[derive(Default)]
pub struct Calendar {
    days: Vec<NaiveDate>,
    actual: HashMap<String, HashMap<NaiveDate, NaiveDate>>,
    monthly: HashMap<String, BTreeSet<NaiveDate>>,
    /// Only for expiries that did not exist from the beginning.
    first_traded: HashMap<(String, NaiveDate), NaiveDate>,
}

impl Calendar {
    pub fn open(dir: &Path) -> Result<Self> {
        let read = |name: &str| {
            let path = dir.join(name);
            std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))
        };
        Self::parse(&read("trading_days.csv")?, &read("expiries.csv")?)
    }

    pub fn parse(trading_days: &str, expiries: &str) -> Result<Self> {
        let mut c = Self::default();
        for line in trading_days.lines().skip(1).filter(|l| !l.is_empty()) {
            c.days.push(line.parse().with_context(|| format!("trading_days.csv: {line}"))?);
        }
        ensure!(!c.days.is_empty() && c.days.is_sorted_by(|a, b| a < b), "trading_days.csv must be in date order, without repeats");
        for line in expiries.lines().skip(1).filter(|l| !l.is_empty()) {
            let f: Vec<&str> = line.split(',').collect();
            let [index, listed, actual, _, monthly, first] = f[..] else { anyhow::bail!("expiries.csv: {line}") };
            let (listed, actual) = (listed.parse().with_context(|| line.to_string())?, actual.parse().with_context(|| line.to_string())?);
            c.actual.entry(index.into()).or_default().insert(listed, actual);
            if !first.is_empty() {
                c.first_traded.insert((index.into(), actual), first.parse().with_context(|| line.to_string())?);
            }
            if monthly == "1" {
                c.monthly.entry(index.into()).or_default().insert(actual);
            }
        }
        Ok(c)
    }

    pub fn trading_days(&self, from: NaiveDate, to: NaiveDate) -> &[NaiveDate] {
        let a = self.days.partition_point(|d| *d < from);
        let b = self.days.partition_point(|d| *d <= to);
        &self.days[a..b.max(a)]
    }

    /// Trading days left until expiry: 0 on expiry day, 1 on the trading day before it.
    /// None if either date is not a known trading day, or expiry has passed.
    pub fn dte(&self, date: NaiveDate, expiry: NaiveDate) -> Option<u32> {
        let a = self.days.binary_search(&date).ok()?;
        let b = self.days.binary_search(&expiry).ok()?;
        b.checked_sub(a).map(|n| n as u32)
    }

    pub fn actual_expiry(&self, index: &str, listed: NaiveDate) -> NaiveDate {
        self.actual.get(index).and_then(|m| m.get(&listed)).copied().unwrap_or(listed)
    }

    /// The expiries in `all` (in date order) that could be traded on `date`, nearest first.
    pub fn open_expiries<'a>(&'a self, index: &'a str, all: &'a [NaiveDate], date: NaiveDate) -> impl Iterator<Item = NaiveDate> + 'a {
        let ahead = &all[all.partition_point(|e| *e < date)..];
        ahead.iter().copied().filter(move |e| self.first_traded.is_empty() || self.first_traded.get(&(index.into(), *e)).is_none_or(|f| *f <= date))
    }

    pub fn is_monthly(&self, index: &str, expiry: NaiveDate) -> bool {
        self.monthly.get(index).is_some_and(|m| m.contains(&expiry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dte_skips_weekends_and_holidays() {
        // Thu 28 Dec 2023 is an expiry; Mon 25 Dec is a holiday.
        let days = "date\n2023-12-21\n2023-12-22\n2023-12-26\n2023-12-27\n2023-12-28\n";
        let c = Calendar::parse(days, "h\nNIFTY,2023-12-29,2023-12-28,holiday,1,2023-12-26\n").unwrap();
        let d = |n| NaiveDate::from_ymd_opt(2023, 12, n).unwrap();
        let got: Vec<_> = [21, 22, 25, 26, 27, 28].map(|n| c.dte(d(n), d(28))).into();
        assert_eq!(got, [Some(4), Some(3), None, Some(2), Some(1), Some(0)]);
        assert_eq!(c.dte(d(28), d(27)), None);
        assert_eq!((c.actual_expiry("NIFTY", d(29)), c.actual_expiry("SENSEX", d(29))), (d(28), d(29)));
        assert!(c.is_monthly("NIFTY", d(28)));
        let open = |n| c.open_expiries("NIFTY", &[d(28), d(31)], d(n)).collect::<Vec<_>>();
        assert_eq!((open(22), open(26), open(29)), (vec![d(31)], vec![d(28), d(31)], vec![d(31)]));
        assert_eq!(c.trading_days(d(22), d(26)), [d(22), d(26)]);
        assert!(Calendar::parse("date\n2023-12-22\n2023-12-21\n", "h\n").is_err());
    }
}
