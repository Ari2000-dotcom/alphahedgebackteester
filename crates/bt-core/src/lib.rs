//! Replays one trading day. Everything happens through a queue of events in time order, and a strategy can only
//! ask for prices up to the current moment.
//!
//! The engine works out fills and exits ahead of time, because block search makes that fast, but the strategy
//! hears about them only when the clock reaches them.

mod pick;

use bt_data::{Contract, Day, Side};
use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// Percent is in hundredths: 10_000 is 100%.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Amount {
    Percent(u32),
    Paise(u32),
}

/// Prices x SCALE keep percentages of a paise exact.
const SCALE: i64 = 10_000;

impl Amount {
    fn of(self, price: i32) -> i64 {
        match self {
            Amount::Percent(p) => price as i64 * p as i64,
            Amount::Paise(p) => p as i64 * SCALE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FillModel {
    /// Fills at the very price that triggered the order. Optimistic; used to match simple backtests.
    AtTrigger,
    /// Fills at the first price at least `delay` seconds after the decision and after the deciding tick,
    /// made worse by `slippage`.
    Later { delay: u32, slippage: Amount },
}

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub fill: FillModel,
    /// A price older (or, for entries, further away) than this many seconds counts as "no price".
    pub stale: u32,
    /// Open positions are closed at this second. No entry fills at or after it.
    pub close: u32,
    /// Ignores a single price far away from both of its neighbours. This looks one tick ahead, so it repairs
    /// bad data; it is not something a live system could do at that moment.
    pub skip_bad_prints: bool,
    pub overall: Overall,
}

/// Rules on the combined profit of the day, open and closed positions together, before charges.
/// All values are paise. They are checked at the end of every second in which a price changed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Overall {
    /// Units per lot.
    pub lot_size: u32,
    /// Exit when the loss reaches this.
    pub stop: Option<i64>,
    /// Exit when the profit reaches this.
    pub target: Option<i64>,
    pub lock: Option<Lock>,
}

/// Once profit reaches `at`, exit if it falls back to `keep`. After that, every further `every` of profit
/// raises the kept amount by `step`.
#[derive(Clone, Copy, Debug)]
pub struct Lock {
    pub at: i64,
    pub keep: i64,
    pub trail: Option<(i64, i64)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Buy,
    Sell,
}

impl Action {
    fn reverse(self) -> Self {
        match self {
            Action::Buy => Action::Sell,
            Action::Sell => Action::Buy,
        }
    }
}

/// Every time the price moves `every` in favour of the position, its stop moves by `step` the same way.
#[derive(Clone, Copy, Debug)]
pub struct Trail {
    pub every: Amount,
    pub step: Amount,
}

/// Stop, target and trail are measured from the entry price.
#[derive(Clone, Copy, Debug)]
pub struct Order {
    pub action: Action,
    /// Which of the day's loaded expiries.
    pub expiry: usize,
    pub strike: i32,
    pub side: Side,
    pub lots: u32,
    pub stop: Option<Amount>,
    pub target: Option<Amount>,
    /// Needs a stop.
    pub trail: Option<Trail>,
    pub leg: usize,
    /// 0 for the first entry of a leg, then 1, 2 ...
    pub attempt: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Stop,
    /// A stop that had been moved.
    Trail,
    Target,
    Time,
    OverallStop,
    OverallTarget,
    OverallLock,
}

#[derive(Clone, Copy, Debug)]
pub struct Trade {
    pub order: Order,
    pub entry_sec: u32,
    pub entry: i32,
    pub exit_sec: u32,
    pub exit: i32,
    pub reason: Reason,
}

impl Trade {
    /// Paise for one unit, before charges.
    pub fn pnl(&self) -> i32 {
        profit(self.order.action, self.entry, self.exit)
    }
}

fn profit(action: Action, entry: i32, now: i32) -> i32 {
    match action {
        Action::Buy => now - entry,
        Action::Sell => entry - now,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    /// Steps out of the money from the at-the-money strike. Negative is in the money.
    Otm(i32),
    /// Price closest to this many paise.
    Premium(i32),
    /// Cheapest option that costs at least this.
    PremiumAtLeast(i32),
    /// Dearest option that costs at most this.
    PremiumAtMost(i32),
    /// Size of delta closest to this, 0 to 1.
    Delta(f64),
}

pub trait Strategy {
    fn on_start(&mut self, sim: &mut Sim);
    fn on_timer(&mut self, _sim: &mut Sim, _tag: u32) {}
    fn on_open(&mut self, _sim: &mut Sim, _order: &Order, _price: i32) {}
    fn on_close(&mut self, _sim: &mut Sim, _trade: &Trade) {}
    /// The order found no price in time.
    fn on_reject(&mut self, _sim: &mut Sim, _order: &Order) {}
}

#[derive(Debug, Default)]
pub struct DayResult {
    /// In order of exit.
    pub trades: Vec<Trade>,
    pub notes: Vec<String>,
    /// Set when the day must not be counted. `trades` is then empty.
    pub skipped: Option<String>,
}

enum Event<'a> {
    Timer(u32),
    Submit(Order),
    /// Filled at this tick of the contract.
    Open(Order, Contract<'a>, usize),
    /// Position number, and the version of its exit plan. An older version is ignored.
    Close(usize, u32),
    Reject(Order),
}

struct Queued<'a> {
    /// Time, then the order in which events were added.
    at: (u32, u64),
    event: Event<'a>,
}

impl PartialEq for Queued<'_> {
    fn eq(&self, o: &Self) -> bool {
        self.at == o.at
    }
}
impl Eq for Queued<'_> {}
impl PartialOrd for Queued<'_> {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Queued<'_> {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.at.cmp(&o.at)
    }
}

#[derive(Clone, Copy)]
struct Exit {
    tick: usize,
    decided: u32,
    reason: Reason,
}

struct Position<'a> {
    order: Order,
    contract: Contract<'a>,
    entry_tick: usize,
    entry: i32,
    exit: Exit,
    version: u32,
    /// Last tick read by the combined-profit check, and the last good price.
    read: usize,
    good: usize,
}

pub struct Sim<'a> {
    options: &'a [&'a Day],
    spot: Option<Contract<'a>>,
    rules: Rules,
    now: u32,
    added: u64,
    queue: BinaryHeap<Reverse<Queued<'a>>>,
    positions: Vec<Position<'a>>,
    open: Vec<usize>,
    /// Paise x lots.
    realised: i64,
    locked: Option<i64>,
    /// A position closed in this second, and the combined profit has not been checked since.
    unchecked: Option<u32>,
    halted: bool,
    result: DayResult,
}

/// Replays the day. `options` holds one entry per expiry in use. `spot` is the index; without it, the index level is
/// worked out from the first expiry's options (strike + call - put).
pub fn run(options: &[&Day], spot: Option<Contract>, rules: Rules, strategy: &mut impl Strategy) -> DayResult {
    let mut sim = Sim {
        options,
        spot,
        rules,
        now: 0,
        added: 0,
        queue: BinaryHeap::new(),
        positions: Vec::new(),
        open: Vec::new(),
        realised: 0,
        locked: None,
        unchecked: None,
        halted: false,
        result: DayResult::default(),
    };
    strategy.on_start(&mut sim);
    while sim.result.skipped.is_none() {
        let Some(until) = sim.queue.peek().map(|q| q.0.at.0) else { break };
        if let Some((sec, reason)) = sim.watch(until) {
            sim.now = sec;
            sim.halt(reason);
            continue;
        }
        let Some(Reverse(next)) = sim.queue.pop() else { break };
        debug_assert!(next.at.0 >= sim.now, "events must not go back in time");
        sim.now = next.at.0;
        match next.event {
            Event::Timer(tag) => strategy.on_timer(&mut sim, tag),
            Event::Submit(order) => sim.execute(order),
            Event::Reject(order) => strategy.on_reject(&mut sim, &order),
            Event::Open(order, contract, tick) => {
                let price = sim.open(order, contract, tick);
                strategy.on_open(&mut sim, &order, price);
            }
            Event::Close(id, version) => {
                if let Some(trade) = sim.close(id, version) {
                    strategy.on_close(&mut sim, &trade);
                }
            }
        }
    }
    if sim.result.skipped.is_some() {
        sim.result.trades.clear();
    }
    sim.result
}

/// What a strategy can see and do.
impl<'a> Sim<'a> {
    /// Seconds since midnight.
    pub fn now(&self) -> u32 {
        self.now
    }

    pub fn close_time(&self) -> u32 {
        self.rules.close
    }

    /// True once a combined-profit rule has ended the day. New orders are ignored.
    pub fn halted(&self) -> bool {
        self.halted
    }

    /// Latest index level in paise, unless it is stale.
    pub fn index(&self) -> Option<i32> {
        match self.spot {
            Some(s) => self.latest(s),
            None => self.forward(0),
        }
    }

    /// Latest option price in paise, unless it is stale.
    pub fn price(&self, expiry: usize, strike: i32, side: Side) -> Option<i32> {
        self.latest(self.options.get(expiry)?.contract(strike, side)?)
    }

    /// Strike + call - put, at the strike where the two prices are closest.
    pub fn forward(&self, expiry: usize) -> Option<i32> {
        let day = self.options.get(expiry)?;
        day.contracts()
            .filter(|c| c.side == Side::Call)
            .filter_map(|c| {
                let (call, put) = (self.latest(c)?, self.latest(day.contract(c.strike, Side::Put)?)?);
                Some(((call - put).abs(), c.strike * 100 + call - put))
            })
            .min()
            .map(|x| x.1)
    }

    /// Chooses a strike from current prices. `step` is the distance between strikes in rupees.
    pub fn pick(&self, expiry: usize, side: Side, pick: Pick, step: i32) -> Option<i32> {
        if let Pick::Otm(steps) = pick {
            let width = step * 100;
            let atm = (self.index()? + width / 2).div_euclid(width) * step;
            return Some(if side == Side::Put { atm - steps * step } else { atm + steps * step });
        }
        let forward = if let Pick::Delta(_) = pick { self.forward(expiry)? as f64 } else { 0.0 };
        let mut best: Option<(f64, i32)> = None;
        for c in self.options.get(expiry)?.contracts().filter(|c| c.side == side) {
            let Some(p) = self.latest(c) else { continue };
            let miss = match pick {
                Pick::Premium(x) => (p - x).abs() as f64,
                Pick::PremiumAtLeast(x) if p >= x => (p - x) as f64,
                Pick::PremiumAtMost(x) if p <= x => (x - p) as f64,
                Pick::Delta(d) => (pick::delta(forward, c.strike as f64 * 100.0, p as f64, side == Side::Call) - d).abs(),
                _ => continue,
            };
            if best.is_none_or(|b| miss < b.0) {
                best = Some((miss, c.strike));
            }
        }
        best.map(|b| b.1)
    }

    fn latest(&self, c: Contract) -> Option<i32> {
        let i = c.last_at(self.now)?;
        (self.now - c.sec(i) <= self.rules.stale).then(|| c.paise[i])
    }

    /// Calls `on_timer` at `sec`, or right away if that has passed.
    pub fn timer(&mut self, sec: u32, tag: u32) {
        self.push(sec, Event::Timer(tag));
    }

    /// Sends an order at `sec`, or right away if that has passed.
    pub fn submit(&mut self, sec: u32, order: Order) {
        self.push(sec, Event::Submit(order));
    }

    pub fn note(&mut self, text: String) {
        self.result.notes.push(text);
    }

    /// Leaves the whole day out of the results.
    pub fn skip_day(&mut self, why: &str) {
        self.result.skipped = Some(why.to_string());
    }
}

/// How orders are carried out.
impl<'a> Sim<'a> {
    fn push(&mut self, sec: u32, event: Event<'a>) {
        self.added += 1;
        self.queue.push(Reverse(Queued { at: (sec.max(self.now), self.added), event }));
    }

    fn execute(&mut self, order: Order) {
        if self.halted {
            return;
        }
        let options: &'a [&'a Day] = self.options;
        let contract = options.get(order.expiry).and_then(|d| d.contract(order.strike, order.side));
        match contract.and_then(|c| Some((c, self.entry(&c)?))) {
            Some((c, i)) => self.push(c.sec(i), Event::Open(order, c, i)),
            None => self.push(self.now + self.rules.stale, Event::Reject(order)),
        }
    }

    fn open(&mut self, order: Order, contract: Contract<'a>, tick: usize) -> i32 {
        let entry = self.slip(contract.paise[tick], order.action);
        let exit = if self.halted {
            // The order was already on its way when the day was ended.
            Exit { tick: self.after(&contract, tick, self.now), decided: self.now, reason: Reason::OverallStop }
        } else {
            self.plan_exit(&contract, tick, entry, &order)
        };
        let id = self.positions.len();
        self.positions.push(Position { order, contract, entry_tick: tick, entry, exit, version: 0, read: tick, good: tick });
        self.open.push(id);
        self.push(contract.sec(exit.tick).max(exit.decided), Event::Close(id, 0));
        entry
    }

    fn close(&mut self, id: usize, version: u32) -> Option<Trade> {
        let p = &self.positions[id];
        if p.version != version {
            return None;
        }
        let trade = Trade {
            order: p.order,
            entry_sec: p.contract.sec(p.entry_tick),
            entry: p.entry,
            exit_sec: p.contract.sec(p.exit.tick),
            exit: self.slip(p.contract.paise[p.exit.tick], p.order.action.reverse()),
            reason: p.exit.reason,
        };
        self.open.retain(|&o| o != id);
        self.unchecked = Some(self.now);
        self.realised += trade.pnl() as i64 * trade.order.lots as i64;
        self.result.trades.push(trade);
        Some(trade)
    }

    /// Follows the combined profit up to, not including, `until`. Returns the second in which a rule was broken.
    fn watch(&mut self, until: u32) -> Option<(u32, Reason)> {
        let o = &self.rules.overall;
        if self.halted || (o.stop.is_none() && o.target.is_none() && o.lock.is_none()) {
            return None;
        }
        loop {
            let next = |p: &Position| (p.read + 1 < p.contract.len()).then(|| p.contract.sec(p.read + 1));
            let ticks = self.open.iter().filter_map(|&id| next(&self.positions[id]));
            let sec = ticks.chain(self.unchecked).min().filter(|&s| s < until)?;
            self.unchecked = self.unchecked.filter(|&s| s > sec);
            for &id in &self.open {
                while next(&self.positions[id]) == Some(sec) {
                    let i = self.positions[id].read + 1;
                    let bad = self.bad(&self.positions[id].contract, i);
                    let p = &mut self.positions[id];
                    p.read = i;
                    if !bad {
                        p.good = i;
                    }
                }
            }
            if let Some(reason) = self.breach() {
                return Some((sec, reason));
            }
        }
    }

    /// Checks the combined profit now, and raises the locked amount if it is time to.
    fn breach(&mut self) -> Option<Reason> {
        if self.halted {
            return None;
        }
        let o = self.rules.overall;
        let running: i64 = self
            .open
            .iter()
            .map(|&id| &self.positions[id])
            .map(|p| profit(p.order.action, p.entry, p.contract.paise[p.good]) as i64 * p.order.lots as i64)
            .sum();
        let total = (self.realised + running) * o.lot_size as i64;
        if o.stop.is_some_and(|s| total <= -s) {
            return Some(Reason::OverallStop);
        }
        if o.target.is_some_and(|t| total >= t) {
            return Some(Reason::OverallTarget);
        }
        if let Some(l) = o.lock {
            if total >= l.at {
                let keep = l.keep + l.trail.map_or(0, |(every, step)| (total - l.at) / every * step);
                self.locked = Some(self.locked.map_or(keep, |k| k.max(keep)));
            }
            if self.locked.is_some_and(|k| total <= k) {
                return Some(Reason::OverallLock);
            }
        }
        None
    }

    /// Ends the day: closes everything and ignores new orders.
    fn halt(&mut self, reason: Reason) {
        self.halted = true;
        for id in self.open.clone() {
            let p = &self.positions[id];
            let c = p.contract;
            let tick = self.after(&c, p.good, self.now);
            // Keep an exit that was already decided and is not later.
            if p.exit.decided <= self.now && p.exit.tick <= tick {
                continue;
            }
            let version = p.version + 1;
            let p = &mut self.positions[id];
            p.exit = Exit { tick, decided: self.now, reason };
            p.version = version;
            self.push(c.sec(tick), Event::Close(id, version));
        }
    }

    fn entry(&self, c: &Contract) -> Option<usize> {
        let earliest = self.now + self.delay();
        let i = self.good_from(c, c.at_or_after(earliest))?;
        (c.sec(i) - earliest <= self.rules.stale && c.sec(i) < self.rules.close).then_some(i)
    }

    /// When and why a position opened at tick `i` ends by its own rules.
    fn plan_exit(&self, c: &Contract, i: usize, entry: i32, o: &Order) -> Exit {
        let end = c.at_or_after(self.rules.close + 1);
        // `up` is +1 if a rising price is good for the position.
        let up: i64 = if o.action == Action::Buy { 1 } else { -1 };
        let start = entry as i64 * SCALE;
        // Highest price at or below x, or lowest at or above it, whichever lies on the far side of the level.
        let reach = |x: i64, rising: bool| {
            let v = if rising { x.div_euclid(SCALE) + i64::from(x.rem_euclid(SCALE) != 0) } else { x.div_euclid(SCALE) };
            v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
        };
        let never = |rising: bool| if rising { i32::MAX } else { i32::MIN };
        let good = up > 0;
        let target = o.target.map_or(never(good), |t| reach(start + up * t.of(entry), good));
        let trail = o.trail.map(|t| (t.every.of(entry).max(1), t.step.of(entry)));
        let mut moves = 0i64;
        let mut from = i + 1;
        loop {
            let stop = o.stop.map_or(never(!good), |s| {
                reach(start - up * s.of(entry) + up * moves * trail.map_or(0, |t| t.1), !good)
            });
            let next_move = trail.map_or(never(good), |(every, _)| reach(start + up * (moves + 1) * every, good));
            let (lower, upper) = if good { (stop, target.min(next_move)) } else { (target.max(next_move), stop) };
            let Some(j) = c.first_outside(from..end, lower, upper) else { break };
            from = j + 1;
            if self.bad(c, j) {
                continue;
            }
            let p = c.paise[j];
            let hit = |level: i32, rising: bool| if rising { p >= level } else { p <= level };
            let reason = if hit(stop, !good) {
                if moves > 0 { Reason::Trail } else { Reason::Stop }
            } else if hit(target, good) {
                Reason::Target
            } else {
                let gain = up * (p as i64 * SCALE - start);
                moves = gain / trail.map_or(1, |t| t.0);
                continue;
            };
            let decided = c.sec(j);
            return Exit { tick: self.after(c, j, decided), decided, reason };
        }
        let last = (i + 1..end).rev().find(|&k| !self.bad(c, k)).unwrap_or(i);
        Exit { tick: self.after(c, last, self.rules.close), decided: self.rules.close, reason: Reason::Time }
    }

    /// The tick that fills an exit decided at `sec`, when `j` is the latest tick known then. With no later price
    /// that day, the last good one is used.
    fn after(&self, c: &Contract, j: usize, sec: u32) -> usize {
        match self.rules.fill {
            FillModel::AtTrigger => j,
            FillModel::Later { delay, .. } => {
                let from = c.at_or_after(sec + delay).max(j + 1);
                self.good_from(c, from).unwrap_or_else(|| (j..c.len()).rev().find(|&k| !self.bad(c, k)).unwrap_or(j))
            }
        }
    }

    fn delay(&self) -> u32 {
        match self.rules.fill {
            FillModel::AtTrigger => 0,
            FillModel::Later { delay, .. } => delay,
        }
    }

    fn slip(&self, price: i32, action: Action) -> i32 {
        let FillModel::Later { slippage, .. } = self.rules.fill else { return price };
        let worse = slippage.of(price).unsigned_abs().div_ceil(SCALE as u64) as i32;
        match action {
            Action::Buy => price + worse,
            Action::Sell => (price - worse).max(0),
        }
    }

    fn good_from(&self, c: &Contract, from: usize) -> Option<usize> {
        (from..c.len()).find(|&i| !self.bad(c, i))
    }

    /// Over 30% and 10 rupees away from both neighbours, which are within 15% of each other.
    fn bad(&self, c: &Contract, i: usize) -> bool {
        if !self.rules.skip_bad_prints || i == 0 || i + 1 >= c.len() {
            return false;
        }
        let (a, x, b) = (c.paise[i - 1] as i64, c.paise[i] as i64, c.paise[i + 1] as i64);
        let (hi, lo) = (a.max(b), a.min(b));
        (hi - lo) * 100 <= hi * 15 && ((x * 10 > hi * 13 && x - hi > 1000) || (x * 10 < lo * 7 && lo - x > 1000))
    }
}

#[cfg(test)]
mod tests;
