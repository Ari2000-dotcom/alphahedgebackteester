use super::*;
use chrono::NaiveDate;
use Side::{Call, Put, Underlying};

const RULES: Rules = Rules {
    fill: FillModel::AtTrigger,
    stale: 60,
    close: 1000,
    skip_bad_prints: true,
    overall: Overall { lot_size: 1, stop: None, target: None, lock: None },
};
const SELL: Order = Order {
    action: Action::Sell,
    expiry: 0,
    strike: 50,
    side: Call,
    lots: 1,
    stop: Some(Amount::Percent(10_000)),
    target: Some(Amount::Percent(5_000)),
    trail: None,
    leg: 0,
    attempt: 0,
};
const BARE: Order = Order { stop: None, target: None, ..SELL };

fn date() -> NaiveDate {
    NaiveDate::from_ymd_opt(2025, 1, 1).unwrap()
}

/// Sends the given orders at second 100 and writes down what it is told.
struct Script {
    orders: Vec<Order>,
    log: Vec<(u32, &'static str)>,
}
impl Strategy for Script {
    fn on_start(&mut self, sim: &mut Sim) {
        for o in &self.orders {
            sim.submit(100, *o);
        }
    }
    fn on_open(&mut self, sim: &mut Sim, _: &Order, _: i32) {
        self.log.push((sim.now(), "open"));
    }
    fn on_close(&mut self, sim: &mut Sim, _: &Trade) {
        self.log.push((sim.now(), "close"));
        // Always asks for one more; a halted day must ignore it.
        if self.orders[0].attempt == 99 {
            sim.submit(sim.now() + 1, Order { attempt: 1, ..self.orders[0] });
        }
    }
    fn on_reject(&mut self, sim: &mut Sim, _: &Order) {
        self.log.push((sim.now(), "reject"));
    }
}

fn go(rules: Rules, orders: &[Order], ticks: &[(i32, Side, u32, i32)]) -> (DayResult, Vec<(u32, &'static str)>) {
    let day = [Day::from_ticks(date(), None, ticks).unwrap()];
    let spot = Day::from_ticks(date(), None, &[(0, Underlying, 100, 5000)]).unwrap();
    let mut s = Script { orders: orders.to_vec(), log: vec![] };
    (run(&day.iter().collect::<Vec<_>>(), spot.underlying(), rules, &mut s), s.log)
}

fn one(rules: Rules, order: Order, ticks: &[(u32, i32)]) -> Trade {
    let ticks: Vec<_> = ticks.iter().map(|&(t, p)| (50, Call, t, p)).collect();
    let r = go(rules, &[order], &ticks).0;
    assert_eq!(r.trades.len(), 1);
    r.trades[0]
}

fn exit(t: Trade) -> (u32, i32, Reason) {
    (t.exit_sec, t.exit, t.reason)
}

#[test]
fn stop_target_and_time() {
    let t = one(RULES, SELL, &[(90, 1), (101, 500), (150, 999), (151, 1000), (152, 100)]);
    assert_eq!((t.entry_sec, t.entry, exit(t), t.pnl()), (101, 500, (151, 1000, Reason::Stop), -500));
    assert_eq!(exit(one(RULES, SELL, &[(100, 501), (120, 251), (121, 250)])), (121, 250, Reason::Target));
    assert_eq!(exit(one(RULES, SELL, &[(100, 500), (1000, 600), (1001, 5000)])), (1000, 600, Reason::Time));
    let buy = Order { action: Action::Buy, stop: Some(Amount::Paise(100)), target: Some(Amount::Paise(200)), ..SELL };
    assert_eq!(exit(one(RULES, buy, &[(100, 500), (110, 401), (111, 700)])), (111, 700, Reason::Target));
    assert_eq!(exit(one(RULES, buy, &[(100, 500), (110, 400), (111, 700)])), (110, 400, Reason::Stop));
}

#[test]
fn trailing_stop_follows_the_price() {
    // Sold at 500, stop 100 away. Every 50 gained moves the stop by 50.
    let t = Some(Trail { every: Amount::Paise(50), step: Amount::Paise(50) });
    let o = Order { stop: Some(Amount::Paise(100)), target: None, trail: t, ..SELL };
    assert_eq!(exit(one(RULES, o, &[(100, 500), (110, 451), (120, 599), (121, 600)])), (121, 600, Reason::Stop));
    // The best price of 380 is two full moves, so the stop is 500.
    assert_eq!(exit(one(RULES, o, &[(100, 500), (110, 380), (120, 499), (121, 500)])), (121, 500, Reason::Trail));
}

#[test]
fn later_fills_use_a_later_worse_price() {
    let rules = Rules { fill: FillModel::Later { delay: 1, slippage: Amount::Paise(5) }, ..RULES };
    // The order at 100 misses the tick at 100. The stop is seen at 200, and the ticks at 200 cannot fill it.
    let t = one(rules, SELL, &[(100, 400), (101, 505), (200, 1100), (200, 1150), (201, 1200)]);
    assert_eq!((t.entry_sec, t.entry, exit(t)), (101, 500, (201, 1205, Reason::Stop)));
    assert_eq!(exit(one(rules, SELL, &[(101, 505), (1000, 510), (1003, 520)])), (1003, 525, Reason::Time));
    assert_eq!(exit(one(rules, SELL, &[(101, 505), (900, 510)])), (900, 515, Reason::Time));
    let percent = Rules { fill: FillModel::Later { delay: 0, slippage: Amount::Percent(100) }, ..RULES };
    assert_eq!(one(percent, SELL, &[(100, 1010), (900, 1010)]).entry, 999, "1% of 10.10 rounds up to 0.11");
}

#[test]
fn events_arrive_when_they_happen() {
    let log = go(RULES, &[SELL], &[(50, Call, 130, 500), (50, Call, 400, 1000)]).1;
    assert_eq!(log, [(130, "open"), (400, "close")]);
    for ticks in [&[(50, Call, 99, 500), (50, Call, 161, 500)][..], &[(50, Call, 99, 500)]] {
        assert_eq!(go(RULES, &[SELL], ticks).1, [(160, "reject")]);
    }
}

#[test]
fn bad_print_does_not_trigger_the_stop() {
    let ticks = [(100, 5000), (110, 5000), (111, 20000), (112, 5010), (300, 10000), (301, 10000)];
    assert_eq!(one(RULES, SELL, &ticks).exit_sec, 300);
    assert_eq!(one(Rules { skip_bad_prints: false, ..RULES }, SELL, &ticks).exit_sec, 111);
}

#[test]
fn overall_rules_end_the_day() {
    let legs = [Order { attempt: 99, ..BARE }, Order { side: Put, lots: 2, ..BARE }];
    let ticks = [
        (50, Call, 100, 500), (50, Call, 200, 600), (50, Call, 300, 450), (50, Call, 400, 520), (50, Call, 990, 1),
        (50, Put, 100, 500), (50, Put, 200, 470), (50, Put, 300, 400), (50, Put, 401, 480), (50, Put, 990, 1),
    ];
    // Totals, call + 2 x put: at 200 -100+60 = -40, at 300 50+200 = 250, at 400 -20+200 = 180, at 401 -20+40 = 20.
    let run = |overall| {
        let r = go(Rules { overall, ..RULES }, &legs, &ticks).0;
        let mut v: Vec<_> = r.trades.iter().map(|t| (exit(*t).0, t.reason)).collect();
        v.sort_by_key(|x| x.0);
        v
    };
    let none = RULES.overall;
    assert_eq!(run(Overall { stop: Some(40), ..none }), [(200, Reason::OverallStop); 2]);
    assert_eq!(run(Overall { lot_size: 10, stop: Some(400), ..none }), [(200, Reason::OverallStop); 2]);
    assert_eq!(run(Overall { target: Some(250), ..none }), [(300, Reason::OverallTarget); 2]);
    let lock = Some(Lock { at: 150, keep: 100, trail: None });
    assert_eq!(run(Overall { lock, ..none }), [(400, Reason::OverallLock), (401, Reason::OverallLock)]);
    // 250 is two moves of 50 above 150, so 180 is kept, and it is reached one second earlier.
    let lock = Some(Lock { at: 150, keep: 100, trail: Some((50, 40)) });
    assert_eq!(run(Overall { lock, ..none }), [(300, Reason::OverallLock), (400, Reason::OverallLock)]);
}

#[test]
fn strategy_sees_only_the_past() {
    struct Peek(Vec<Option<i32>>);
    impl Strategy for Peek {
        fn on_start(&mut self, sim: &mut Sim) {
            [99, 100, 160, 161].into_iter().for_each(|t| sim.timer(t, 0));
        }
        fn on_timer(&mut self, sim: &mut Sim, _: u32) {
            self.0.push(sim.price(0, 50, Call));
        }
    }
    let day = [Day::from_ticks(date(), None, &[(50, Call, 100, 7), (50, Call, 500, 9)]).unwrap()];
    let mut p = Peek(vec![]);
    run(&day.iter().collect::<Vec<_>>(), None, RULES, &mut p);
    assert_eq!(p.0, [None, Some(7), Some(7), None]);
}

#[test]
fn strikes_are_picked_from_current_prices() {
    struct Ask(Vec<Option<i32>>);
    impl Strategy for Ask {
        fn on_start(&mut self, sim: &mut Sim) {
            sim.timer(100, 0);
        }
        fn on_timer(&mut self, sim: &mut Sim, _: u32) {
            use Pick::*;
            self.0.push(sim.index());
            for (side, p) in [
                (Call, Otm(0)), (Call, Otm(2)), (Put, Otm(2)), (Call, Otm(-1)), (Call, Premium(5_500)), (Call, PremiumAtLeast(5_500)),
                (Call, PremiumAtMost(5_500)), (Call, PremiumAtLeast(99_999_999)), (Call, Delta(0.5)), (Call, Delta(0.2)), (Put, Delta(0.2)),
            ] {
                self.0.push(sim.pick(0, side, p, 100));
            }
        }
    }
    // Index at 10,020 with 20% volatility and 1/64 of a year left.
    let mut ticks = vec![];
    let mut calls = vec![];
    for k in (9_000..=11_000).step_by(100) {
        for side in [Call, Put] {
            let p = pick::price(10_020.0, k as f64, 0.2, 1.0 / 64.0, side == Call);
            let paise = (p * 100.0).round() as i32;
            ticks.push((k, side, 100, paise));
            ticks.push((k, side, 101, 1)); // the future must not matter
            if side == Call {
                calls.push((k, paise));
            }
        }
    }
    let day = [Day::from_ticks(date(), None, &ticks).unwrap()];
    let mut a = Ask(vec![]);
    run(&day.iter().collect::<Vec<_>>(), None, RULES, &mut a);
    let near = calls.iter().min_by_key(|c| (c.1 - 5_500).abs()).unwrap().0;
    let above = calls.iter().filter(|c| c.1 >= 5_500).min_by_key(|c| c.1).unwrap().0;
    let below = calls.iter().filter(|c| c.1 <= 5_500).max_by_key(|c| c.1).unwrap().0;
    // 0.2 delta lies 0.84 deviations out: 10,020 x exp(+-0.84 x 0.025) = 10,235 and 9,815.
    let want = [1_002_000, 10_000, 10_200, 9_800, 9_900, near, above, below, 0, 10_000, 10_200, 9_800];
    let got: Vec<_> = a.0.iter().map(|x| x.unwrap_or(0)).collect();
    assert_eq!(got, want);
}

/// Compares the engine with a slow, obvious replay that looks at one tick at a time, on random prices and rules.
#[test]
fn equals_a_plain_replay() {
    let mut seed = 7u64;
    let mut rnd = move |n: u64| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    let mut seen = std::collections::HashSet::new();
    for round in 0..3_000 {
        let mut series = vec![];
        for _ in 0..2 {
            let (mut t, mut p, mut v) = (100u32, 5_000i32, vec![]);
            for _ in 0..700 {
                v.push((t, p));
                t += rnd(3) as u32;
                p = (p + rnd(161) as i32 - 80).max(5);
            }
            series.push(v);
        }
        let buy = rnd(2) == 0;
        let sign = if buy { 1 } else { -1 };
        let (stop, target) = (300 + rnd(1_500) as i32, 300 + rnd(3_000) as i32);
        let (every, step) = (50 + rnd(400) as i32, 50 + rnd(400) as i32);
        let trailing = rnd(2) == 0;
        let order = Order {
            action: if buy { Action::Buy } else { Action::Sell },
            stop: Some(Amount::Paise(stop as u32)),
            target: Some(Amount::Paise(target as u32)),
            trail: trailing.then_some(Trail { every: Amount::Paise(every as u32), step: Amount::Paise(step as u32) }),
            ..SELL
        };
        let limit = 400 + rnd(1_500) as i64;
        let overall = Overall {
            stop: Some(limit),
            target: Some(limit * 2),
            lock: (rnd(2) == 0).then_some(Lock { at: limit / 2, keep: limit / 4, trail: Some((100, 60)) }),
            lot_size: 1,
        };
        let rules = Rules { skip_bad_prints: false, overall, ..RULES };
        let ticks: Vec<_> =
            [Call, Put].iter().zip(&series).flat_map(|(&s, v)| v.iter().map(move |&(t, p)| (50, s, t, p))).collect();
        let mut got: Vec<_> =
            go(rules, &[order, Order { side: Put, ..order }], &ticks).0.trades.iter().map(|t| (t.order.side, exit(*t))).collect();
        got.sort_by_key(|x| x.0);

        // The plain replay.
        let mut done: [Option<(u32, i32, Reason)>; 2] = [None; 2];
        let (mut at, mut last, mut best) = ([1usize; 2], [5_000i32; 2], [0i32; 2]);
        let mut last_sec = [100u32; 2];
        let mut kept: Option<i64> = None;
        'day: for sec in 100..=1_000 {
            for k in 0..2 {
                while at[k] < series[k].len() && series[k][at[k]].0 == sec {
                    let p = series[k][at[k]].1;
                    at[k] += 1;
                    if done[k].is_some() {
                        continue;
                    }
                    (last[k], last_sec[k]) = (p, sec);
                    let gain = sign * (p - 5_000);
                    let moves = if trailing { best[k] / every } else { 0 };
                    if gain <= -stop + moves * step {
                        done[k] = Some((sec, p, if moves > 0 { Reason::Trail } else { Reason::Stop }));
                    } else if gain >= target {
                        done[k] = Some((sec, p, Reason::Target));
                    }
                    best[k] = best[k].max(gain);
                }
            }
            if done.iter().all(|d| d.is_some()) {
                break;
            }
            let total: i64 = (0..2).map(|k| (sign * (last[k] - 5_000)) as i64).sum();
            if let Some(l) = overall.lock.filter(|l| total >= l.at) {
                kept = kept.max(Some(l.keep + (total - l.at) / 100 * 60));
            }
            let reason = if total <= -limit {
                Reason::OverallStop
            } else if total >= limit * 2 {
                Reason::OverallTarget
            } else if kept.is_some_and(|k| total <= k) {
                Reason::OverallLock
            } else {
                continue;
            };
            for k in 0..2 {
                done[k].get_or_insert((last_sec[k], last[k], reason));
            }
            break 'day;
        }
        let want: Vec<_> = (0..2)
            .map(|k| ([Call, Put][k], done[k].unwrap_or((last_sec[k], last[k], Reason::Time))))
            .collect();
        assert_eq!(got, want, "round {round}");
        seen.extend(got.iter().map(|g| format!("{:?}", g.1 .2)));
    }
    assert!(seen.len() == 7, "every kind of exit must occur: {seen:?}");
}
