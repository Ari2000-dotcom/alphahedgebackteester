//! The settings file. Unknown names are refused, so a spelling mistake cannot silently change a test.

use anyhow::{ensure, Context, Result};
use bt_core::{Action, Amount, FillModel, Lock, Overall, Pick, Trail};
use bt_data::Side;
use chrono::{NaiveDate, Weekday};
use serde::de::{DeserializeOwned, Error};
use serde::{Deserialize, Deserializer};

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default)]
    pub name: String,
    pub index: String,
    pub from: NaiveDate,
    pub to: NaiveDate,
    /// Trading days to the nearest expiry. Empty: every day.
    #[serde(default)]
    pub dte: Vec<u32>,
    /// Such as ["Mon", "Tue"]. Empty: every day.
    #[serde(default)]
    pub weekdays: Vec<Weekday>,
    pub entry: Time,
    pub exit: Time,
    pub legs: Vec<Leg>,
    #[serde(default)]
    pub overall: OverallSet,
    pub fill: Fill,
    #[serde(default = "one")]
    pub lot_size: Dated<u32>,
    #[serde(default)]
    pub charges: Dated<Charges>,
    /// When a leg has no price at entry.
    #[serde(default)]
    pub missing_leg: MissingLeg,
    /// When a day has options but no index prices.
    #[serde(default)]
    pub missing_index: MissingIndex,
}

fn one() -> Dated<u32> {
    Dated(vec![(NaiveDate::MIN, 1)])
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingLeg {
    #[default]
    SkipDay,
    TradeOthers,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissingIndex {
    /// Use strike + call - put.
    #[default]
    FromOptions,
    SkipDay,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Leg {
    pub action: ActionSet,
    #[serde(rename = "type")]
    pub side: SideSet,
    #[serde(default = "one_lot")]
    pub lots: u32,
    #[serde(default)]
    pub expiry: ExpiryPick,
    pub strike: StrikeSet,
    pub stop: Option<AmountSet>,
    pub target: Option<AmountSet>,
    pub trail: Option<TrailSet>,
    pub reentry: Option<Reentry>,
}

fn one_lot() -> u32 {
    1
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionSet {
    Buy,
    Sell,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub enum SideSet {
    #[serde(rename = "CE")]
    Call,
    #[serde(rename = "PE")]
    Put,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpiryPick {
    #[default]
    Nearest,
    /// The one after the nearest.
    Next,
    Monthly,
    NextMonthly,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StrikeSet {
    Atm,
    /// Steps out of the money; negative is in the money.
    Otm(i32),
    Premium(f64),
    PremiumAtLeast(f64),
    PremiumAtMost(f64),
    Delta(f64),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AmountSet {
    Percent(f64),
    Points(f64),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrailSet {
    pub every: AmountSet,
    pub step: AmountSet,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reentry {
    pub times: u32,
    #[serde(default = "both")]
    pub after: Vec<After>,
    #[serde(default)]
    pub strike: ReentryStrike,
    /// Seconds after the exit.
    #[serde(default = "one_lot")]
    pub wait: u32,
}

fn both() -> Vec<After> {
    vec![After::Stop, After::Target]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum After {
    Stop,
    Target,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReentryStrike {
    /// Choose again by the leg's strike rule.
    #[default]
    New,
    Same,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Money {
    Rupees(f64),
    /// Points x units in one lot.
    Points(f64),
}

/// Rules on the combined profit of all legs, before charges.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OverallSet {
    pub stop: Option<Money>,
    pub target: Option<Money>,
    pub lock: Option<LockSet>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockSet {
    pub at: Money,
    pub keep: Money,
    pub trail: Option<LockTrail>,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockTrail {
    pub every: Money,
    pub step: Money,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fill {
    /// At the price that triggered.
    Trigger,
    Later(Later),
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Later {
    pub delay: u32,
    pub slippage: AmountSet,
}

/// Each user's own rates. Everything left out is zero. Percentages are of the premium value of an order.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Charges {
    pub brokerage_per_order: f64,
    /// With both kinds of brokerage, the lower one is charged.
    pub brokerage_percent: Option<f64>,
    pub stt_sell_percent: f64,
    pub exchange_percent: f64,
    pub sebi_percent: f64,
    pub stamp_buy_percent: f64,
    /// On brokerage, exchange and SEBI charges.
    pub gst_percent: f64,
}

impl Charges {
    /// Charges in paise for one order worth `value` paise.
    pub fn order(&self, action: Action, value: i64) -> i64 {
        let part = |percent: f64| value as f64 * percent / 100.0;
        let flat = self.brokerage_per_order * 100.0;
        let brokerage = match self.brokerage_percent {
            Some(p) if flat > 0.0 => part(p).min(flat),
            Some(p) => part(p),
            None => flat,
        };
        let (exchange, sebi) = (part(self.exchange_percent), part(self.sebi_percent));
        let tax = if action == Action::Sell { part(self.stt_sell_percent) } else { part(self.stamp_buy_percent) };
        (brokerage + exchange + sebi + tax + (brokerage + exchange + sebi) * self.gst_percent / 100.0).round() as i64
    }

    fn check(&self) -> Result<()> {
        let percents = [self.brokerage_percent.unwrap_or(0.0), self.stt_sell_percent, self.exchange_percent, self.sebi_percent,
            self.stamp_buy_percent, self.gst_percent];
        ensure!(percents.iter().all(|p| (0.0..=100.0).contains(p)), "charges: percentages must be between 0 and 100");
        ensure!((0.0..=1e6).contains(&self.brokerage_per_order), "charges: brokerage_per_order is not sensible");
        Ok(())
    }
}

/// Either one value, or a list such as [{"from": "2024-11-20", "value": 75}] when it changed over time.
#[derive(Clone, Debug)]
pub struct Dated<T>(Vec<(NaiveDate, T)>);

impl<T: Default> Default for Dated<T> {
    fn default() -> Self {
        Self(vec![(NaiveDate::MIN, T::default())])
    }
}

impl<T> Dated<T> {
    pub fn on(&self, date: NaiveDate) -> Option<&T> {
        self.0.iter().rev().find(|x| x.0 <= date).map(|x| &x.1)
    }

    fn values(&self) -> impl Iterator<Item = &T> {
        self.0.iter().map(|x| &x.1)
    }
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for Dated<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Entry<T> {
            from: NaiveDate,
            value: T,
        }
        let v = serde_json::Value::deserialize(d)?;
        if !v.is_array() {
            return Ok(Self(vec![(NaiveDate::MIN, serde_json::from_value(v).map_err(D::Error::custom)?)]));
        }
        let list: Vec<Entry<T>> = serde_json::from_value(v).map_err(D::Error::custom)?;
        if list.is_empty() || !list.is_sorted_by(|a, b| a.from < b.from) {
            return Err(D::Error::custom("a dated list needs at least one entry, in date order"));
        }
        Ok(Self(list.into_iter().map(|e| (e.from, e.value)).collect()))
    }
}

/// Seconds since midnight, written as "09:30" or "09:30:15".
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Time(pub u32);

impl<'de> Deserialize<'de> for Time {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        let bad = || D::Error::custom(format!("{s:?} is not a time such as \"09:30\""));
        let parts = s.split(':').map(|p| p.parse::<u32>().map_err(|_| bad())).collect::<Result<Vec<_>, _>>()?;
        match parts[..] {
            [h, m] if h < 24 && m < 60 => Ok(Time(h * 3600 + m * 60)),
            [h, m, s] if h < 24 && m < 60 && s < 60 => Ok(Time(h * 3600 + m * 60 + s)),
            _ => Err(bad()),
        }
    }
}

fn paise(rupees: f64, what: &str) -> Result<u32> {
    ensure!((0.0..=1e6).contains(&rupees), "{what} must be between 0 and 1,000,000");
    Ok((rupees * 100.0).round() as u32)
}

impl AmountSet {
    pub(crate) fn amount(self, what: &str) -> Result<Amount> {
        Ok(match self {
            AmountSet::Points(p) => Amount::Paise(paise(p, what)?),
            AmountSet::Percent(p) => {
                ensure!((0.0..=100_000.0).contains(&p), "{what}: percent must be between 0 and 100,000");
                Amount::Percent((p * 100.0).round() as u32)
            }
        })
    }

    fn above_zero(self, what: &str) -> Result<Amount> {
        let a = self.amount(what)?;
        ensure!(!matches!(a, Amount::Paise(0) | Amount::Percent(0)), "{what} must be more than 0");
        Ok(a)
    }
}

impl Money {
    fn paise(self, lot_size: u32, what: &str) -> Result<i64> {
        let rupees = match self {
            Money::Rupees(r) => r,
            Money::Points(p) => p * lot_size as f64,
        };
        ensure!(rupees.is_finite() && rupees.abs() < 1e12, "overall {what} is not sensible");
        Ok((rupees * 100.0).round() as i64)
    }
}

impl Leg {
    pub(crate) fn levels(&self) -> Result<(Option<Amount>, Option<Amount>, Option<Trail>)> {
        let trail = self.trail.map(|t| -> Result<_> {
            Ok(Trail { every: t.every.above_zero("trail every")?, step: t.step.above_zero("trail step")? })
        });
        Ok((
            self.stop.map(|a| a.above_zero("stop")).transpose()?,
            self.target.map(|a| a.above_zero("target")).transpose()?,
            trail.transpose()?,
        ))
    }

    pub(crate) fn pick(&self) -> Result<Pick> {
        Ok(match self.strike {
            StrikeSet::Atm => Pick::Otm(0),
            StrikeSet::Otm(n) => {
                ensure!(n.abs() <= 200, "strike: otm must be between -200 and 200");
                Pick::Otm(n)
            }
            StrikeSet::Premium(p) => Pick::Premium(paise(p, "premium")? as i32),
            StrikeSet::PremiumAtLeast(p) => Pick::PremiumAtLeast(paise(p, "premium")? as i32),
            StrikeSet::PremiumAtMost(p) => Pick::PremiumAtMost(paise(p, "premium")? as i32),
            StrikeSet::Delta(d) => {
                ensure!(d > 0.0 && d < 1.0, "delta must be between 0 and 1, for puts too");
                Pick::Delta(d)
            }
        })
    }

    pub(crate) fn action(&self) -> Action {
        match self.action {
            ActionSet::Buy => Action::Buy,
            ActionSet::Sell => Action::Sell,
        }
    }

    pub(crate) fn side(&self) -> Side {
        match self.side {
            SideSet::Call => Side::Call,
            SideSet::Put => Side::Put,
        }
    }
}

impl Settings {
    pub fn parse(text: &str) -> Result<Self> {
        let s: Self = serde_json::from_str(text).context("settings are not valid")?;
        s.check()?;
        Ok(s)
    }

    fn check(&self) -> Result<()> {
        self.strike_step()?;
        ensure!(self.from <= self.to, "from is after to");
        ensure!(self.entry < self.exit, "entry must be before exit");
        ensure!((1..=20).contains(&self.legs.len()), "between 1 and 20 legs are needed");
        for (i, leg) in self.legs.iter().enumerate() {
            let check = || -> Result<()> {
                ensure!((1..=10_000).contains(&leg.lots), "lots must be between 1 and 10,000");
                let (stop, _, trail) = leg.levels()?;
                ensure!(trail.is_none() || stop.is_some(), "a trail needs a stop");
                leg.pick()?;
                if let Some(r) = &leg.reentry {
                    ensure!((1..=100).contains(&r.times), "reentry times must be between 1 and 100");
                    ensure!((1..=36_000).contains(&r.wait), "reentry wait must be between 1 and 36,000 seconds");
                    ensure!(leg.stop.is_some() || leg.target.is_some(), "reentry needs a stop or a target");
                }
                Ok(())
            };
            check().with_context(|| format!("leg {}", i + 1))?;
        }
        ensure!(self.lot_size.values().all(|n| (1..=100_000).contains(n)), "lot_size must be between 1 and 100,000");
        self.charges.values().try_for_each(Charges::check)?;
        self.fill_model()?;
        self.overall(1)?;
        Ok(())
    }

    pub(crate) fn strike_step(&self) -> Result<i32> {
        Ok(match self.index.as_str() {
            "NIFTY" | "FINNIFTY" => 50,
            "BANKNIFTY" | "SENSEX" | "BANKEX" => 100,
            "MIDCPNIFTY" => 25,
            other => anyhow::bail!("index {other:?} has no options here"),
        })
    }

    pub(crate) fn fill_model(&self) -> Result<FillModel> {
        Ok(match self.fill {
            Fill::Trigger => FillModel::AtTrigger,
            Fill::Later(l) => {
                ensure!(l.delay <= 3600, "fill delay is too long");
                FillModel::Later { delay: l.delay, slippage: l.slippage.amount("slippage")? }
            }
        })
    }

    pub(crate) fn overall(&self, lot_size: u32) -> Result<Overall> {
        let o = &self.overall;
        let positive = |m: Option<Money>, what: &str| -> Result<Option<i64>> {
            let v = m.map(|m| m.paise(lot_size, what)).transpose()?;
            ensure!(v.is_none_or(|v| v > 0), "overall {what} must be more than 0");
            Ok(v)
        };
        let lock = match o.lock {
            None => None,
            Some(l) => {
                let at = positive(Some(l.at), "lock at")?.context("lock at")?;
                let keep = l.keep.paise(lot_size, "lock keep")?;
                ensure!(keep < at, "overall lock: keep must be less than at");
                let trail = match l.trail {
                    None => None,
                    Some(t) => Some((
                        positive(Some(t.every), "lock trail every")?.context("every")?,
                        positive(Some(t.step), "lock trail step")?.context("step")?,
                    )),
                };
                ensure!(trail.is_none_or(|(every, step)| step <= every), "overall lock trail: step cannot be more than every");
                Some(Lock { at, keep, trail })
            }
        };
        Ok(Overall { lot_size, stop: positive(o.stop, "stop")?, target: positive(o.target, "target")?, lock })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r#"{"index":"NIFTY","from":"2024-01-01","to":"2024-12-31","entry":"09:30","exit":"15:15:30",
        "fill":{"later":{"delay":1,"slippage":{"points":0.5}}},"legs":[{"action":"sell","type":"CE","strike":"atm"}]EXTRA}"#;

    fn parse(extra: &str) -> Result<Settings> {
        Settings::parse(&BASE.replace("EXTRA", extra))
    }

    #[test]
    fn mistakes_are_refused() {
        let s = parse("").unwrap();
        assert_eq!((s.entry, s.exit), (Time(34_200), Time(54_930)));
        for bad in [
            r#","dtee":[0]"#,
            r#","overall":{"stop":{"rupees":-5}}"#,
            r#","overall":{"lock":{"at":{"rupees":5},"keep":{"rupees":5}}}"#,
            r#","lot_size":0"#,
            r#","lot_size":[{"from":"2024-06-01","value":50},{"from":"2024-01-01","value":25}]"#,
            r#","charges":{"gst_percent":180}"#,
            r#","charges":{"gst":18}"#,
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        for (from, to) in [("\"NIFTY\"", "\"NFTY\""), ("09:30", "16:30"), ("09:30", "9.30"), ("\"atm\"", "{\"delta\":30}"),
            ("\"atm\"", "\"atm\",\"trail\":{\"every\":{\"points\":1},\"step\":{\"points\":1}}")] {
            assert!(Settings::parse(&BASE.replace("EXTRA", "").replace(from, to)).is_err(), "{to}");
        }
    }

    #[test]
    fn values_can_change_by_date() {
        let s = parse(r#","lot_size":[{"from":"2024-01-01","value":50},{"from":"2024-06-01","value":25}]"#).unwrap();
        let on = |m, d| s.lot_size.on(NaiveDate::from_ymd_opt(2024, m, d).unwrap()).copied();
        assert_eq!((on(5, 31), on(6, 1)), (Some(50), Some(25)));
        assert_eq!(s.lot_size.on(NaiveDate::from_ymd_opt(2023, 1, 1).unwrap()), None);
    }

    #[test]
    fn charges_are_the_users_own() {
        assert_eq!(Charges::default().order(Action::Sell, 1_000_000), 0);
        let c = Charges { brokerage_per_order: 20.0, stt_sell_percent: 0.1, exchange_percent: 0.035, stamp_buy_percent: 0.003,
            gst_percent: 18.0, ..Charges::default() };
        // Value 10,000 rupees: brokerage 20, exchange 3.50, GST 4.23, and 10 STT or 0.30 stamp duty.
        assert_eq!((c.order(Action::Sell, 1_000_000), c.order(Action::Buy, 1_000_000)), (3_773, 2_803));
        let lower = Charges { brokerage_per_order: 20.0, brokerage_percent: Some(0.03), ..Charges::default() };
        assert_eq!((lower.order(Action::Buy, 1_000_000), lower.order(Action::Buy, 100_000_000)), (300, 2_000));
    }
}
