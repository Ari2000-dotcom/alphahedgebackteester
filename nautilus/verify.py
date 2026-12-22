"""Runs a settings file in the Rust engine and in NautilusTrader, and compares every trade.

usage: bt verify SETTINGS.json [--days N] [--workers N]

A sample of days spread evenly over the test is replayed (default 60; 0 means all). Fills are compared with a delay of
at least one second, because Nautilus does not allow an order to use a price from before the order existed.
"""
import argparse, bisect, collections, csv, datetime as dt, json, multiprocessing, os, subprocess, sys, tempfile, time

import numpy as np

import market
from strategy import SettingsStrategy, half_up
from nautilus_trader.backtest.engine import BacktestEngine, BacktestEngineConfig
from nautilus_trader.backtest.models import FillModel, LatencyModel
from nautilus_trader.config import LoggingConfig
from nautilus_trader.model.currencies import INR
from nautilus_trader.model.enums import AccountType, OmsType
from nautilus_trader.model.identifiers import InstrumentId, Symbol, TraderId
from nautilus_trader.model.instruments import IndexInstrument
from nautilus_trader.model.objects import Money, Price, Quantity

STEP = dict(NIFTY=50, FINNIFTY=50, BANKNIFTY=100, SENSEX=100, BANKEX=100, MIDCPNIFTY=25)
FIELDS = 'date,leg,n,type,expiry,strike,quantity,entry_time,entry,exit_time,exit,reason,points,gross,charges,net'.split(',')


def expiries(index, date):
    """Actual expiries that could be traded on a date, nearest first, as (expiry, is monthly)."""
    with open(market.CALENDAR, newline='') as f:
        rows = {(r['actual'], r['monthly'] == '1', r['first_traded']) for r in csv.DictReader(f) if r['underlying'] == index}
    return sorted((e, m) for e, m, first in rows if e >= date and first <= date)


def choose(ahead, which):
    monthly = [e for e, m in ahead if m]
    return {'nearest': lambda: ahead[0][0], 'next': lambda: ahead[1][0], 'monthly': lambda: monthly[0], 'next_monthly': lambda: monthly[1]}[which]()


def on(setting, date, default):
    """A value, or the entry of a dated list that applies on a date."""
    if isinstance(setting, list):
        return [x['value'] for x in setting if x['from'] <= date][-1]
    return default if setting is None else setting


def order_charges(c, sells, value):
    """Charges in paise on an order worth `value` paise."""
    part = lambda name: value * c.get(name, 0) / 100
    flat = c.get('brokerage_per_order', 0) * 100
    brokerage = flat
    if c.get('brokerage_percent') is not None:
        brokerage = min(part('brokerage_percent'), flat) if flat > 0 else part('brokerage_percent')
    taxed = brokerage + part('exchange_percent') + part('sebi_percent')
    return half_up(taxed + part('stt_sell_percent' if sells else 'stamp_buy_percent') + taxed * c.get('gst_percent', 0) / 100)


def slippage(settings):
    s = settings['fill']['later']['slippage']
    if 'points' in s:
        return lambda p: np.full_like(p, half_up(s['points'] * 100))
    return lambda p: -(-p * half_up(s['percent'] * 100) // 10_000)      # rounded up


def run_day(job):
    settings, date = job
    index, step = settings['index'], STEP[settings['index']]
    first = SettingsStrategy.seconds(settings['entry']) - 61             # older prices are stale by then
    ahead, spot = expiries(index, date), market.index_day(index, date)
    # Only strikes the legs can reach are needed, unless they are chosen by price.
    steps = [0 if r['strike'] == 'atm' else r['strike'].get('otm') for r in settings['legs']]
    strikes = None
    if spot is not None and None not in steps:
        atm, far = (spot['paise'] + step * 50) // (step * 100) * step, max(map(abs, steps)) * step
        strikes = (atm.min() - far, atm.max() + far)
    loaded, legs = {}, {}
    for key, which in [('nearest', 'nearest')] + [(i, r.get('expiry', 'nearest')) for i, r in enumerate(settings['legs'])]:
        legs[key] = choose(ahead, which)
        if legs[key] not in loaded:
            loaded[legs[key]] = market.chain_day(index, date, legs[key], first, strikes, slippage(settings)) or {}
    start = market.midnight(date)
    engine = BacktestEngine(BacktestEngineConfig(trader_id=TraderId('VERIFY-001'), logging=LoggingConfig(bypass_logging=True), run_analysis=False))
    engine.add_venue(venue=market.VENUE, oms_type=OmsType.HEDGING, account_type=AccountType.MARGIN, base_currency=INR,
                     starting_balances=[Money(1_000_000_000, INR)], fill_model=FillModel(), latency_model=LatencyModel(base_latency_nanos=0))
    index_id = None
    if spot is not None:
        symbol = Symbol(index + '-INDEX')
        index_id = InstrumentId(symbol, market.VENUE)
        instrument = IndexInstrument(instrument_id=index_id, raw_symbol=symbol, currency=INR, price_precision=2, size_precision=0,
                                     price_increment=Price.from_str('0.01'), size_increment=Quantity.from_int(1), ts_event=0, ts_init=0)
        engine.add_instrument(instrument)
        engine.add_data(market.quotes(instrument, start, spot['sec'], spot['paise']), validate=False, sort=False)
    for chain in loaded.values():
        for instrument, ticks in chain.values():
            engine.add_instrument(instrument)
            engine.add_data(ticks, validate=False, sort=False)
    engine.sort_data()
    lot = on(settings.get('lot_size'), date, 1)
    strategy = SettingsStrategy(settings, step, lot, start, index_id, {k: {c: v[0] for c, v in loaded[e].items()} for k, e in legs.items()})
    engine.add_strategy(strategy)
    engine.run()
    clock = lambda s: f'{s // 3600:02}:{s // 60 % 60:02}:{s % 60:02}'
    money = lambda p: f'{p / 100:.2f}'
    charges, rows = on(settings.get('charges'), date, {}), []
    for leg, n, side, strike, t0, p0, t1, p1, why, points, lots in sorted(strategy.trades):
        quantity, sells = lots * lot, settings['legs'][leg - 1]['action'] == 'sell'
        cost = order_charges(charges, sells, p0 * quantity) + order_charges(charges, not sells, p1 * quantity)
        gross = points * quantity
        rows.append(dict(zip(FIELDS, map(str, (date, leg, n, side, legs[leg - 1], strike, quantity, clock(t0), money(p0), clock(t1), money(p1), why,
                                               money(points), money(gross), money(cost), money(gross - cost))))))
    unfinished = bool(strategy.live) and not strategy.skipped
    engine.dispose()
    return date, [] if strategy.skipped else rows, bool(strategy.skipped), unfinished


def main():
    a = argparse.ArgumentParser(prog='bt verify')
    a.add_argument('settings'), a.add_argument('--days', type=int, default=60), a.add_argument('--workers', type=int, default=6)
    a = a.parse_args()
    with open(a.settings, encoding='utf8') as f:
        settings = json.load(f)
    if settings['fill'] == 'trigger':
        settings['fill'] = {'later': {'delay': 1, 'slippage': {'points': 0}}}
        print('fill "trigger" is compared with a 1 second delay instead')
    elif settings['fill']['later']['delay'] < 1:
        settings['fill']['later']['delay'] = 1
        print('a delay of 0 is compared with 1 second instead')
    bt = os.environ.get('BT_EXE') or os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'target', 'release', 'bt.exe')
    with tempfile.TemporaryDirectory() as tmp:
        with open(tmp + '/settings.json', 'w', encoding='utf8') as f:
            json.dump(settings, f)
        done = subprocess.run([os.path.abspath(bt), 'run', tmp + '/settings.json', tmp], capture_output=True, text=True)
        if done.returncode:
            sys.exit(done.stderr)
        with open(tmp + '/days.csv', newline='') as f:
            days = [r for r in csv.DictReader(f) if not r['skipped'].startswith('no ')]
        with open(tmp + '/trades.csv', newline='') as f:
            rust = collections.defaultdict(dict)
            for r in csv.DictReader(f):
                rust[r['date']][r['leg'], r['n']] = r
    if a.days and len(days) > a.days:
        days = [days[i * len(days) // a.days] for i in range(a.days)]
    began = time.perf_counter()
    with multiprocessing.get_context('spawn').Pool(max(1, min(a.workers, len(days)))) as pool:
        results = pool.map(run_day, [(settings, d['date']) for d in days], chunksize=1)
    same, wrong, reasons = 0, [], collections.Counter()
    skipped = {d['date']: bool(d['skipped']) for d in days}
    for date, rows, skip, unfinished in results:
        if skip != skipped[date]:
            wrong.append((date, f'day skipped: Rust {skipped[date]}, Nautilus {skip}'))
            continue
        if unfinished:
            wrong.append((date, 'Nautilus left a position open'))
        theirs = {(r['leg'], r['n']): r for r in rows}
        for key in sorted(rust[date].keys() | theirs.keys()):
            x, y = rust[date].get(key), theirs.get(key)
            if x and y:
                diff = {f: (x[f], y[f]) for f in FIELDS if x[f] != y[f]}
            else:
                diff = 'only in ' + ('Rust' if x else 'Nautilus')
            if diff:
                wrong.append((date, f'leg {key[0]} entry {key[1]}: {diff}'))
            else:
                same += 1
                reasons[x['reason']] += 1
    print(f'{settings.get("name") or a.settings}: {len(days)} days in both engines, {time.perf_counter() - began:.0f} s')
    print(f'identical trades: {same}, differences: {len(wrong)} on {len({w[0] for w in wrong})} days')
    print('exits covered:', ', '.join(f'{k} {v}' for k, v in reasons.most_common()))
    for date, what in wrong[:20]:
        print('  ', date, what)
    return 1 if wrong else 0


if __name__ == '__main__':
    sys.exit(main())
