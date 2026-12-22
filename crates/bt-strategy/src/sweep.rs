//! Many variations of one settings file. Each day is loaded once and replayed for every combination.

use crate::backtest::{load_day, pick_days, replay, wanted, DayReport, Summary};
use crate::Settings;
use anyhow::{bail, ensure, Context, Result};
use bt_data::{Calendar, Source};
use chrono::{Datelike, NaiveDate};
use rayon::prelude::*;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const MAX_COMBINATIONS: usize = 10_000;
/// Combinations x days. Results are held in RAM, 24 bytes each.
const MAX_REPLAYS: usize = 10_000_000;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SweepFile {
    /// Settings, or the name of a settings file.
    base: Value,
    vary: Vec<Vary>,
    #[serde(default)]
    rank: Rank,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rank {
    #[default]
    Net,
    /// Net profit divided by the largest drawdown.
    NetPerDrawdown,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vary {
    name: String,
    /// Settings that all get the same value, such as "legs.1.stop.percent" or "legs.*.stop.percent".
    set: Vec<String>,
    values: Option<Vec<Value>>,
    range: Option<Range>,
}

/// From, to (included) and step: numbers, or times such as "09:20", "10:20", "00:15".
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    from: Value,
    to: Value,
    step: Value,
}

pub struct Sweep {
    pub names: Vec<String>,
    /// Every valid combination.
    pub combinations: Vec<Combination>,
    /// Combinations that are not a valid strategy, such as an exit before the entry: how many for each reason.
    pub refused: BTreeMap<String, usize>,
    pub rank: Rank,
    /// For each name, whether its values are in order, so that the ones next to each other are similar.
    ordered: Vec<bool>,
}

pub struct Combination {
    pub values: Vec<Value>,
    /// The complete settings file.
    pub json: Value,
    settings: Settings,
    /// Position of each value in its list.
    at: Vec<usize>,
}

pub struct SweepResult {
    /// One for each combination, best first.
    pub rows: Vec<Row>,
    pub days: usize,
}

pub struct Row {
    pub combination: usize,
    pub total: Summary,
    pub years: BTreeMap<i32, i64>,
    pub skipped: usize,
    /// Average net profit of the combinations one step away in a single value. A good result whose neighbours are bad
    /// is probably luck.
    pub neighbours: Option<i64>,
}

fn seconds(v: &Value) -> Option<u32> {
    serde_json::from_value::<crate::settings::Time>(v.clone()).ok().map(|t| t.0)
}

fn clock(s: u32) -> String {
    let seconds = if s.is_multiple_of(60) { String::new() } else { format!(":{:02}", s % 60) };
    format!("{:02}:{:02}{seconds}", s / 3600, s / 60 % 60)
}

impl Range {
    fn values(&self) -> Result<Vec<Value>> {
        let count = |span: f64, step: f64| -> Result<usize> {
            ensure!(step > 0.0 && span >= 0.0, "range needs from <= to and a step above 0");
            let n = (span / step + 1e-9).floor() + 1.0;
            ensure!(n <= MAX_COMBINATIONS as f64, "range has too many steps");
            Ok(n as usize)
        };
        if let (Some(a), Some(b), Some(s)) = (seconds(&self.from), seconds(&self.to), seconds(&self.step)) {
            let n = count(b as f64 - a as f64, s as f64)?;
            return Ok((0..n as u32).map(|i| clock(a + i * s).into()).collect());
        }
        let (Some(a), Some(b), Some(s)) = (self.from.as_f64(), self.to.as_f64(), self.step.as_f64()) else {
            bail!("range needs three numbers or three times");
        };
        let whole = [&self.from, &self.step].iter().all(|v| v.is_i64());
        // Rounded, so that 0.1 + 0.2 is written as 0.3.
        let value = |x: f64| if whole { Value::from(x.round() as i64) } else { Value::from((x * 1e6).round() / 1e6) };
        Ok((0..count(b - a, s)?).map(|i| value(a + i as f64 * s)).collect())
    }
}

/// Changes one setting. Legs are counted from 1, as in trades.csv; "*" means all of them.
fn set(target: &mut Value, path: &[&str], new: &Value) -> Result<()> {
    let Some((&first, rest)) = path.split_first() else {
        *target = new.clone();
        return Ok(());
    };
    if target.is_null() {
        *target = Value::Object(Map::new());
    }
    match target {
        Value::Object(m) => set(m.entry(first).or_insert(Value::Null), rest, new),
        Value::Array(a) if first == "*" => a.iter_mut().try_for_each(|x| set(x, rest, new)),
        Value::Array(a) => {
            let n = a.len();
            let i = first.parse::<usize>().ok().filter(|i| (1..=n).contains(i));
            set(&mut a[i.with_context(|| format!("{first:?} must be \"*\" or a number from 1 to {n}"))? - 1], rest, new)
        }
        other => bail!("{first:?} cannot be set inside {other}; set the whole of it instead"),
    }
}

impl Sweep {
    /// `read` returns the text of a settings file named in `base`.
    pub fn parse(text: &str, read: impl Fn(&str) -> Result<String>) -> Result<Self> {
        let file: SweepFile = serde_json::from_str(text).context("sweep file is not valid")?;
        let base = match &file.base {
            Value::String(name) => serde_json::from_str(&read(name)?).with_context(|| format!("{name} is not valid"))?,
            other => other.clone(),
        };
        // Checked by itself first, so that a mistake in it is reported as such.
        Settings::parse(&base.to_string()).context("base")?;

        ensure!(!file.vary.is_empty(), "vary needs at least one entry");
        let mut lists = Vec::new();
        for (i, v) in file.vary.iter().enumerate() {
            let list = || -> Result<Vec<Value>> {
                ensure!(!v.set.is_empty(), "set needs at least one setting");
                for path in &v.set {
                    let head = path.split('.').next().unwrap_or_default();
                    ensure!(!["index", "from", "to", "name"].contains(&head), "{head} cannot vary; use one sweep for each");
                }
                let list = match (&v.values, &v.range) {
                    (Some(l), None) => l.clone(),
                    (None, Some(r)) => r.values()?,
                    _ => bail!("give either values or range"),
                };
                ensure!(!list.is_empty(), "values is empty");
                ensure!((1..list.len()).all(|i| !list[..i].contains(&list[i])), "a value is listed twice");
                Ok(list)
            };
            ensure!(!file.vary[..i].iter().any(|o| o.name == v.name), "two entries are called {:?}", v.name);
            lists.push(list().with_context(|| format!("vary {:?}", v.name))?);
        }
        let count = lists.iter().try_fold(1usize, |n, l| n.checked_mul(l.len())).unwrap_or(usize::MAX);
        ensure!(count <= MAX_COMBINATIONS, "{count} combinations; at most {MAX_COMBINATIONS} are allowed");

        let ordered = lists
            .iter()
            .map(|l| {
                let numbers: Option<Vec<f64>> = l.iter().map(|v| v.as_f64().or(seconds(v).map(f64::from))).collect();
                numbers.is_some_and(|n| n.is_sorted() || n.iter().rev().is_sorted())
            })
            .collect();
        let mut sweep = Sweep {
            names: file.vary.iter().map(|v| v.name.clone()).collect(),
            combinations: vec![],
            refused: BTreeMap::new(),
            rank: file.rank,
            ordered,
        };
        for number in 0..count {
            // The last list changes fastest.
            let (mut at, mut left) = (vec![0; lists.len()], number);
            for (a, l) in at.iter_mut().zip(&lists).rev() {
                *a = left % l.len();
                left /= l.len();
            }
            let values: Vec<Value> = at.iter().zip(&lists).map(|(&a, l)| l[a].clone()).collect();
            let mut json = base.clone();
            for (v, value) in file.vary.iter().zip(&values) {
                for path in &v.set {
                    set(&mut json, &path.split('.').collect::<Vec<_>>(), value).with_context(|| format!("vary {:?}: {path}", v.name))?;
                }
            }
            match Settings::parse(&json.to_string()) {
                Ok(settings) => sweep.combinations.push(Combination { values, json, settings, at }),
                Err(e) => *sweep.refused.entry(format!("{e:#}")).or_default() += 1,
            }
        }
        if sweep.combinations.is_empty() {
            bail!("no combination is valid: {}", sweep.refused.into_keys().next().unwrap_or_default());
        }
        Ok(sweep)
    }

    /// `progress` is told how many of all days are done.
    pub fn run(&self, source: &impl Source, calendar: &Calendar, progress: impl Fn(usize, usize) + Sync) -> Result<SweepResult> {
        let base = &self.combinations[0].settings;
        let expiries = source.expiries(&base.index);
        let all: Vec<&Settings> = self.combinations.iter().map(|c| &c.settings).collect();
        let days = pick_days(source, calendar, &expiries, &all)?;
        ensure!(days.len() * all.len() <= MAX_REPLAYS, "{} combinations x {} days is too much for one sweep; at most {MAX_REPLAYS}", all.len(), days.len());

        let done = AtomicUsize::new(0);
        let cells: Vec<Vec<Cell>> = days
            .par_iter()
            .map(|&(date, expiry, dte)| {
                let work = || -> Result<Vec<Cell>> {
                    let used: Vec<&Settings> = all.iter().copied().filter(|s| wanted(s, date, dte)).collect();
                    let data = load_day(source, calendar, &used, &expiries, date, expiry)?;
                    all.par_iter()
                        .with_min_len(16)
                        .map(|s| {
                            if !wanted(s, date, dte) {
                                return Ok(Cell::NotWanted);
                            }
                            let mut r = DayReport::new(date, expiry, dte);
                            replay(calendar, s, &expiries, &data, &mut r)?;
                            Ok(if r.skipped.is_some() { Cell::Skipped } else { Cell::of(&r) })
                        })
                        .collect()
                };
                let cells = work().with_context(|| format!("{} {date}", base.index))?;
                progress(done.fetch_add(1, Relaxed) + 1, days.len());
                Ok(cells)
            })
            .collect::<Result<_>>()?;

        let dates: Vec<NaiveDate> = days.iter().map(|d| d.0).collect();
        let mut rows: Vec<Row> = (0..all.len()).into_par_iter().map(|i| Row::new(i, &dates, cells.iter().map(|day| &day[i]))).collect();
        self.neighbours(&mut rows);
        let score = |r: &Row| match self.rank {
            Rank::Net => r.total.net as f64,
            Rank::NetPerDrawdown => r.total.net_per_drawdown(),
        };
        rows.sort_by(|a, b| score(b).total_cmp(&score(a)).then(a.combination.cmp(&b.combination)));
        Ok(SweepResult { rows, days: days.len() })
    }

    /// `rows` must still be in the order of the combinations.
    fn neighbours(&self, rows: &mut [Row]) {
        let net: BTreeMap<&[usize], i64> = self.combinations.iter().zip(&*rows).map(|(c, r)| (&c.at[..], r.total.net)).collect();
        for (c, row) in self.combinations.iter().zip(rows) {
            let mut near = Vec::new();
            for k in (0..c.at.len()).filter(|&k| self.ordered[k]) {
                for other in [c.at[k].checked_sub(1), Some(c.at[k] + 1)].into_iter().flatten() {
                    let mut at = c.at.clone();
                    at[k] = other;
                    near.extend(net.get(&at[..]));
                }
            }
            row.neighbours = (!near.is_empty()).then(|| near.iter().sum::<i64>() / near.len() as i64);
        }
    }
}

/// The outcome of one combination on one day.
#[derive(Clone, Copy)]
enum Cell {
    /// Left out by the dte or weekday filter.
    NotWanted,
    Skipped,
    Traded { gross: i64, charges: i64, trades: u32 },
}

impl Cell {
    fn of(r: &DayReport) -> Self {
        let (gross, charges) = r.gross_and_charges();
        Cell::Traded { gross, charges, trades: r.trades.len() as u32 }
    }
}

impl Row {
    fn new<'a>(combination: usize, dates: &[NaiveDate], cells: impl Iterator<Item = &'a Cell>) -> Self {
        let mut row = Row { combination, total: Summary::default(), years: BTreeMap::new(), skipped: 0, neighbours: None };
        for (date, cell) in dates.iter().zip(cells) {
            match *cell {
                Cell::NotWanted => {}
                Cell::Skipped => row.skipped += 1,
                Cell::Traded { gross, charges, trades } => {
                    row.total.add(gross, charges, trades as usize);
                    *row.years.entry(date.year()).or_default() += gross - charges;
                }
            }
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"{"index":"NIFTY","from":"2024-01-01","to":"2024-12-31","entry":"09:30","exit":"15:15","fill":"trigger",
        "legs":[{"action":"sell","type":"CE","strike":"atm","stop":{"percent":50}},{"action":"sell","type":"PE","strike":"atm"}]}"#;

    fn sweep(vary: &str) -> Result<Sweep> {
        Sweep::parse(&format!(r#"{{"base":"b.json","vary":[{vary}]}}"#), |_| Ok(BASE.into()))
    }

    #[test]
    fn every_combination_is_made_once() {
        let s = sweep(
            r#"{"name":"stop","set":["legs.*.stop.percent"],"range":{"from":20,"to":40,"step":10}},
               {"name":"entry","set":["entry"],"range":{"from":"09:20","to":"09:50","step":"00:15"}},
               {"name":"ce","set":["legs.1.strike"],"values":["atm",{"otm":2}]}"#,
        )
        .unwrap();
        assert_eq!((s.combinations.len(), s.refused.len()), (3 * 3 * 2, 0));
        let last = &s.combinations[17];
        assert_eq!(Value::from(last.values.clone()).to_string(), r#"[40,"09:50",{"otm":2}]"#);
        // The second leg had no stop; the first leg's strike changed and the second's did not.
        assert_eq!(last.json["legs"][1]["stop"]["percent"], 40);
        assert_eq!((&last.json["legs"][0]["strike"]["otm"], &last.json["legs"][1]["strike"]), (&2.into(), &"atm".into()));
        assert_eq!(s.ordered, [true, true, false]);
        let all: std::collections::HashSet<String> = s.combinations.iter().map(|c| c.json.to_string()).collect();
        assert_eq!(all.len(), 18);
    }

    #[test]
    fn range_steps_are_exact() {
        let r = |a: Value, b: Value, s: Value| Range { from: a, to: b, step: s }.values().map(|v| Value::from(v).to_string());
        assert_eq!(r(0.1.into(), 0.5.into(), 0.1.into()).unwrap(), "[0.1,0.2,0.3,0.4,0.5]");
        assert_eq!(r(5.into(), 12.into(), 5.into()).unwrap(), "[5,10]");
        assert_eq!(r("09:15:30".into(), "09:16:30".into(), "00:00:30".into()).unwrap(), r#"["09:15:30","09:16","09:16:30"]"#);
        assert!(r(5.into(), 1.into(), 1.into()).is_err() && r(1.into(), 5.into(), 0.into()).is_err());
    }

    #[test]
    fn mistakes_are_refused() {
        for bad in [
            r#"{"name":"x","set":["legs.*.stopp.percent"],"values":[1]}"#,
            r#"{"name":"x","set":["legs.3.stop.percent"],"values":[1]}"#,
            r#"{"name":"x","set":["legs.0.stop.percent"],"values":[1]}"#,
            r#"{"name":"x","set":["legs.1.strike.otm"],"values":[1]}"#,
            r#"{"name":"x","set":["legs.1.stop.points"],"values":[1]}"#,
            r#"{"name":"x","set":["to"],"values":["2024-02-01"]}"#,
            r#"{"name":"x","set":["entry"],"values":["09:20","09:20"]}"#,
            r#"{"name":"x","set":["entry"]}"#,
            r#"{"name":"x","set":["legs.*.lots"],"range":{"from":1,"to":10001,"step":1}}"#,
        ] {
            assert!(sweep(bad).is_err(), "{bad}");
        }
        // Only the impossible part of a grid is left out.
        let s = sweep(r#"{"name":"exit","set":["exit"],"values":["09:25","10:00"]}"#).unwrap();
        assert_eq!((s.combinations.len(), s.refused.into_values().collect()), (1, vec![1]));
    }

    #[test]
    fn neighbours_are_one_step_away() {
        let s = sweep(
            r#"{"name":"a","set":["legs.1.stop.percent"],"values":[10,20,30]},{"name":"b","set":["legs.2.strike"],"values":["atm",{"otm":1}]}"#,
        )
        .unwrap();
        let mut rows: Vec<Row> = (0..6)
            .map(|i| {
                let mut total = Summary::default();
                total.add([1, 100, 5, 200, 9, 300][i], 0, 1);
                Row { combination: i, total, years: BTreeMap::new(), skipped: 0, neighbours: None }
            })
            .collect();
        s.neighbours(&mut rows);
        // The strikes are not in an order, so only the stop counts.
        assert_eq!(rows.iter().map(|r| r.neighbours.unwrap()).collect::<Vec<_>>(), [5, 200, 5, 200, 5, 200]);
    }
}
