"""The rules of a settings file as a NautilusTrader strategy.

Written separately from the Rust engine on purpose, so that agreement means something. Prices are whole paise.
MarketDB times are whole seconds: timers run half a second later, after every price of that second.
An order fills at the next recorded price at least `delay` seconds after the decision; Nautilus does the filling.
"""
import math

import market
from nautilus_trader.model.enums import OrderSide
from nautilus_trader.model.objects import Quantity
from nautilus_trader.trading.strategy import Strategy

SECOND = market.SECOND
STALE = 60


def half_up(x):
    return math.floor(x + 0.5)


def scaled(amount, price):
    """A {"percent"} or {"points"} amount in ten-thousandths of a paise."""
    if 'percent' in amount:
        return price * half_up(amount['percent'] * 100)
    return half_up(amount['points'] * 100) * 10_000


def implied_delta(forward, strike, price, call):
    """Size of the delta, from the option's own price. Newton-free: halves the range of total volatility."""
    n = lambda x: 0.5 * math.erfc(-x / math.sqrt(2))
    value = price if call else price + forward - strike
    if value <= max(forward - strike, 0):
        d = 1.0 if forward > strike else 0.0
    else:
        low, high = 1e-6, 10.0
        while high - low > 1e-12:
            v = (low + high) / 2
            d1 = math.log(forward / strike) / v + v / 2
            if forward * n(d1) - strike * n(d1 - v) < value:
                low = v
            else:
                high = v
        d = n(math.log(forward / strike) / low + low / 2)
    return d if call else 1 - d


class Leg:
    """One position, or an order for one."""

    def __init__(self, number, rule, instrument, strike, attempt):
        self.number, self.rule, self.instrument, self.strike, self.attempt = number, rule, instrument, strike, attempt
        self.sells = rule['action'] == 'sell'
        self.lots = rule.get('lots', 1)
        self.entry = self.why = self.mark = self.position = None
        self.pending = None                     # (opening?, first second in which it may fill)
        self.moves = 0

    def gain(self, price):
        return self.entry - price if self.sells else price - self.entry


class SettingsStrategy(Strategy):
    def __init__(self, settings, step, lot_size, midnight, index_id, chains):
        """`chains[i]` holds leg i's contracts: {(strike, is call): instrument}. index_id is None without index prices."""
        super().__init__()
        self.rules, self.step, self.lot_size = settings['legs'], step, lot_size
        self.midnight, self.index_id, self.chains = midnight, index_id, chains
        self.nearest = chains['nearest']
        self.entry_time, self.exit_time = (self.seconds(settings[k]) for k in ('entry', 'exit'))
        self.delay = settings['fill']['later']['delay']
        self.skip_missing = settings.get('missing_leg', 'skip_day') == 'skip_day'
        o = settings.get('overall') or {}
        money = lambda m: half_up((m['rupees'] if 'rupees' in m else m['points'] * lot_size) * 100)
        self.overall_stop = money(o['stop']) if o.get('stop') else None
        self.overall_target = money(o['target']) if o.get('target') else None
        lock = o.get('lock')
        self.lock = lock and dict(at=money(lock['at']), keep=money(lock['keep']),
                                  trail=lock.get('trail') and (money(lock['trail']['every']), money(lock['trail']['step'])))
        self.watching = any(x is not None for x in (self.overall_stop, self.overall_target, self.lock))
        self.live, self.by_order = [], {}
        self.realised, self.kept, self.halted, self.checked = 0, None, False, None
        self.trades, self.skipped, self.names = [], None, 0

    @staticmethod
    def seconds(text):
        return sum(int(x) * m for x, m in zip(text.split(':'), (3600, 60, 1)))

    @property
    def now(self):
        return (self.clock.timestamp_ns() - self.midnight) // SECOND

    def at(self, second, action):
        self.names += 1
        self.clock.set_time_alert_ns(f'timer-{self.names}', self.midnight + second * SECOND + SECOND // 2, lambda _: action())

    def on_start(self):
        self.at(self.entry_time, self.enter)
        self.at(self.exit_time, self.square_off)
        self.at(86340, self.finish)

    # Choosing strikes

    def latest(self, instrument_id):
        tick = self.cache.quote_tick(instrument_id)
        if tick is None or self.now - (tick.ts_event - self.midnight) // SECOND > STALE:
            return None
        return market.recorded(tick)

    def prices(self, chain, call):
        for (strike, c), i in sorted(chain.items()):
            if c == call and (p := self.latest(i.id)) is not None:
                yield strike, p

    def forward(self, chain):
        puts = dict(self.prices(chain, False))
        both = [(abs(p - puts[k]), k * 100 + p - puts[k]) for k, p in self.prices(chain, True) if k in puts]
        return min(both)[1] if both else None

    def pick(self, number):
        rule, chain = self.rules[number], self.chains[number]
        call, strike = rule['type'] == 'CE', rule['strike']
        if strike == 'atm' or 'otm' in strike:
            level = self.latest(self.index_id) if self.index_id else self.forward(self.nearest)
            if level is None:
                return None
            steps = 0 if strike == 'atm' else strike['otm']
            return (level + self.step * 50) // (self.step * 100) * self.step + (steps if call else -steps) * self.step
        (how, want), = strike.items()
        found = list(self.prices(chain, call))
        if how == 'delta':
            f = self.forward(chain)
            if f is None:
                return None
            miss = {k: abs(implied_delta(f, k * 100, p, call) - want) for k, p in found}
        else:
            want = half_up(want * 100)
            fits = {'premium': lambda p: True, 'premium_at_least': lambda p: p >= want, 'premium_at_most': lambda p: p <= want}[how]
            miss = {k: abs(p - want) for k, p in found if fits(p)}
        return min(miss, key=lambda k: (miss[k], k)) if miss else None

    # Entering and leaving

    def missing(self):
        if self.skip_missing:
            self.skipped = True

    def enter(self):
        for number in range(len(self.rules)):
            strike = self.pick(number)
            if strike is None:
                self.missing()
            else:
                self.order(number, strike, 0)

    def order(self, number, strike, attempt):
        if self.halted:
            return
        instrument = self.chains[number].get((strike, self.rules[number]['type'] == 'CE'))
        if instrument is None:
            if attempt == 0:
                self.missing()
            return
        leg = Leg(number, self.rules[number], instrument, strike, attempt)
        leg.pending = (True, self.now + self.delay)
        self.live.append(leg)
        self.subscribe_quote_ticks(instrument.id)

    def leave(self, leg, why):
        leg.why, leg.pending = why, (False, self.now + self.delay)

    def submit(self, leg):
        opening, _ = leg.pending
        leg.pending = None
        side = OrderSide.SELL if leg.sells == opening else OrderSide.BUY
        order = self.order_factory.market(leg.instrument.id, side, Quantity.from_int(leg.lots))
        self.by_order[order.client_order_id] = (leg, opening)
        self.submit_order(order, position_id=leg.position)

    def drop(self, leg):
        self.live.remove(leg)
        if leg.attempt == 0:
            self.missing()

    def on_quote_tick(self, tick):
        second, price = (tick.ts_event - self.midnight) // SECOND, market.recorded(tick)
        for leg in [x for x in self.live if x.instrument.id == tick.instrument_id]:
            if leg.pending and second >= leg.pending[1]:
                if leg.pending[0] and (second - leg.pending[1] > STALE or second >= self.exit_time):
                    self.drop(leg)
                else:
                    leg.tick = (second, price)
                    self.submit(leg)
                continue
            if leg.entry is None:
                continue
            leg.mark = price
            leg.tick = (second, price)
            self.check_later(second)
            if leg.why is None and second <= self.exit_time:
                self.levels(leg, price)

    def levels(self, leg, price):
        """Stop, target and trailing stop of one position."""
        r, gain = leg.rule, leg.gain(price) * 10_000
        trail = r.get('trail')
        if r.get('stop'):
            room = scaled(r['stop'], leg.entry) - (leg.moves * scaled(trail['step'], leg.entry) if trail else 0)
            if gain <= -room:
                return self.leave(leg, 'TRAIL' if leg.moves else 'SL')
        if r.get('target') and gain >= scaled(r['target'], leg.entry):
            return self.leave(leg, 'TARGET')
        if trail:
            leg.moves = max(leg.moves, gain // max(scaled(trail['every'], leg.entry), 1))

    def square_off(self):
        for leg in self.live:
            if leg.entry is not None and leg.why is None:
                self.leave(leg, 'TIME')

    def finish(self):
        """What never saw another price: exits happen at the last one, entries not at all."""
        for leg in list(self.live):
            if leg.pending and leg.pending[0]:
                self.drop(leg)
            elif leg.pending:
                self.submit(leg)

    def on_order_filled(self, event):
        leg, opening = self.by_order[event.client_order_id]
        price = round(event.last_px.as_double() * 100)
        if opening:
            leg.entry, leg.entry_second, leg.mark, leg.position = price, leg.tick[0], leg.tick[1], event.position_id
            if self.halted:
                self.leave(leg, 'OVERALL SL')
            return
        self.live.remove(leg)
        second = leg.tick[0]
        self.realised += leg.gain(price) * leg.lots
        self.trades.append((leg.number + 1, leg.attempt, leg.rule['type'], leg.strike, leg.entry_second, leg.entry, second, price, leg.why,
                            leg.gain(price), leg.lots))
        self.check_later(self.now)
        again = leg.rule.get('reentry')
        after = {'SL': 'stop', 'TRAIL': 'stop', 'TARGET': 'target'}.get(leg.why)
        if not again or after not in again.get('after', ('stop', 'target')) or leg.attempt >= again['times']:
            return
        send = self.now + again.get('wait', 1)
        if send < self.exit_time:
            self.at(self.now, lambda: self.reenter(leg, again, send))

    def reenter(self, leg, again, send):
        if self.halted:
            return
        strike = leg.strike if again.get('strike', 'new') == 'same' else self.pick(leg.number)
        if strike is not None:
            self.at(send, lambda: self.order(leg.number, strike, leg.attempt + 1))

    # Combined profit

    def check_later(self, second):
        if self.watching and not self.halted and self.checked != second:
            self.checked = second
            self.at(second, self.check)

    def check(self):
        if self.halted:
            return
        running = sum(x.gain(x.mark) * x.lots for x in self.live if x.entry is not None)
        total = (self.realised + running) * self.lot_size
        why = None
        if self.overall_stop is not None and total <= -self.overall_stop:
            why = 'OVERALL SL'
        elif self.overall_target is not None and total >= self.overall_target:
            why = 'OVERALL TARGET'
        elif self.lock:
            if total >= self.lock['at']:
                every, step = self.lock['trail'] or (1, 0)
                keep = self.lock['keep'] + (total - self.lock['at']) // every * step
                self.kept = keep if self.kept is None else max(self.kept, keep)
            if self.kept is not None and total <= self.kept:
                why = 'PROFIT LOCK'
        if why:
            self.halted = True
            for leg in self.live:
                if leg.entry is not None and leg.why is None:
                    self.leave(leg, why)
