//! Runs the legs of a settings file on one day.

use crate::settings::{After, MissingLeg, Reentry, ReentryStrike, Settings};
use anyhow::Result;
use bt_core::{Order, Pick, Reason, Sim, Strategy, Trade};

pub(crate) struct Plan {
    entry: u32,
    step: i32,
    missing: MissingLeg,
    legs: Vec<LegPlan>,
}

struct LegPlan {
    pick: Pick,
    /// The strike is filled in when the order is sent.
    order: Order,
    reentry: Option<Reentry>,
}

impl Plan {
    /// `slots[i]` is the position of leg i's expiry among the loaded ones.
    pub fn new(s: &Settings, slots: &[usize]) -> Result<Self> {
        let legs = s.legs.iter().zip(slots).enumerate().map(|(i, (leg, &expiry))| {
            let (stop, target, trail) = leg.levels()?;
            Ok(LegPlan {
                pick: leg.pick()?,
                order: Order { action: leg.action(), expiry, strike: 0, side: leg.side(), lots: leg.lots, stop, target, trail, leg: i, attempt: 0 },
                reentry: leg.reentry.clone(),
            })
        });
        Ok(Self { entry: s.entry.0, step: s.strike_step()?, missing: s.missing_leg, legs: legs.collect::<Result<_>>()? })
    }

    fn missing(&self, sim: &mut Sim, leg: usize, why: &str) {
        match self.missing {
            MissingLeg::SkipDay => sim.skip_day(&format!("leg {}: {why} at entry", leg + 1)),
            MissingLeg::TradeOthers => sim.note(format!("leg {} not traded: {why} at entry", leg + 1)),
        }
    }
}

impl Strategy for Plan {
    fn on_start(&mut self, sim: &mut Sim) {
        sim.timer(self.entry, 0);
    }

    fn on_timer(&mut self, sim: &mut Sim, _tag: u32) {
        for (i, leg) in self.legs.iter().enumerate() {
            match sim.pick(leg.order.expiry, leg.order.side, leg.pick, self.step) {
                Some(strike) => sim.submit(self.entry, Order { strike, ..leg.order }),
                None => self.missing(sim, i, "no strike could be chosen"),
            }
        }
    }

    fn on_reject(&mut self, sim: &mut Sim, order: &Order) {
        if order.attempt == 0 {
            self.missing(sim, order.leg, "strike has no price");
        } else {
            sim.note(format!("leg {} re-entry {}: strike {} has no price", order.leg + 1, order.attempt, order.strike));
        }
    }

    fn on_close(&mut self, sim: &mut Sim, trade: &Trade) {
        let leg = &self.legs[trade.order.leg];
        let Some(r) = &leg.reentry else { return };
        let after = match trade.reason {
            Reason::Stop | Reason::Trail => After::Stop,
            Reason::Target => After::Target,
            _ => return,
        };
        let at = sim.now() + r.wait;
        if !r.after.contains(&after) || trade.order.attempt >= r.times || at >= sim.close_time() || sim.halted() {
            return;
        }
        let strike = match r.strike {
            ReentryStrike::Same => Some(trade.order.strike),
            ReentryStrike::New => sim.pick(leg.order.expiry, leg.order.side, leg.pick, self.step),
        };
        let attempt = trade.order.attempt + 1;
        match strike {
            Some(strike) => sim.submit(at, Order { strike, attempt, ..leg.order }),
            None => sim.note(format!("leg {} re-entry {attempt}: no strike could be chosen", trade.order.leg + 1)),
        }
    }
}
