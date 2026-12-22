"""Feeds MarketDB days into NautilusTrader. MarketDB is only read."""
import csv, datetime as dt, os

import numpy as np
import pyarrow as pa
import pyarrow.compute as pc
import pyarrow.parquet as pq
from nautilus_trader.model.currencies import INR
from nautilus_trader.model.data import QuoteTick
from nautilus_trader.model.enums import AssetClass, OptionKind
from nautilus_trader.model.identifiers import InstrumentId, Symbol, Venue
from nautilus_trader.model.instruments import OptionContract
from nautilus_trader.model.objects import Price, Quantity

ROOT = os.environ.get('BT_DATA', 'G:/MarketDB/MarketDB').replace('\\', '/')
CALENDAR = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'calendar', 'expiries.csv')
VENUE = Venue('NSE')
SECOND = 1_000_000_000
# There are no real sizes in MarketDB; large ones keep Nautilus from adding slippage for size.
SIZE = 1_000_000


def listed_names(index, expiry):
    """File names that hold a contract, by its actual expiry date."""
    with open(CALENDAR, newline='') as f:
        return [r['listed'] for r in csv.DictReader(f) if r['underlying'] == index and r['actual'] == expiry]


def read(path, date):
    """Rows of one day. A row group can hold several days, so rows are filtered by date."""
    f = pq.ParquetFile(path)
    at = f.schema_arrow.names.index('ts')
    day = dt.date.fromisoformat(date)
    groups = [g for g in range(f.num_row_groups)
              if (s := f.metadata.row_group(g).column(at).statistics).min.date() <= day <= s.max.date()]
    if not groups:
        return None
    t = f.read_row_groups(groups, use_threads=False)
    ms = t['ts'].cast(pa.int64()).to_numpy() - (day - dt.date(1970, 1, 1)).days * 86_400_000
    keep = (ms >= 0) & (ms < 86_400_000)
    paise = np.rint(pc.cast(t['price'], pa.float64()).to_numpy() * 100).astype(np.int64)
    out = {'sec': ms[keep] // 1000, 'paise': paise[keep]}
    if 'strike' in t.column_names:
        out['strike'] = t['strike'].to_numpy()[keep]
        out['call'] = pc.equal(t['type'], 'CE').to_numpy(zero_copy_only=False)[keep]
    return out


def good(p):
    """False for a single price far from both neighbours; the same rule as the Rust engine."""
    ok = np.ones(len(p), bool)
    if len(p) > 2:
        a, x, b = p[:-2], p[1:-1], p[2:]
        hi, lo = np.maximum(a, b), np.minimum(a, b)
        ok[1:-1] = ~(((hi - lo) * 100 <= hi * 15) & (((x * 10 > hi * 13) & (x - hi > 1000)) | ((x * 10 < lo * 7) & (lo - x > 1000))))
    return ok


def midnight(date):
    return (dt.date.fromisoformat(date) - dt.date(1970, 1, 1)).days * 86400 * SECOND


def quotes(instrument, start, sec, paise, slippage=lambda p: 0 * p):
    """Bid and ask are the recorded price made worse by the slippage, so Nautilus itself charges it on every fill.
    The recorded price travels in the ask size (see `recorded`), because it cannot always be worked back from bid and ask."""
    worse = slippage(paise)
    bid, ask = np.maximum(paise - worse, 0) / 100, (paise + worse) / 100
    ts = (start + sec * SECOND).astype(np.uint64)
    return QuoteTick.from_raw_arrays_to_list(instrument.id, 2, 0, bid, ask, np.full(len(bid), SIZE, dtype=np.float64),
                                             (SIZE + paise).astype(np.float64), ts, ts)


def recorded(tick):
    """The MarketDB price of a tick, in paise."""
    return round(tick.ask_size.as_double()) - SIZE


def option(index, expiry, strike, call, start):
    symbol = Symbol(f'{index}-{expiry}-{strike}-{"CE" if call else "PE"}')
    return OptionContract(
        instrument_id=InstrumentId(symbol, VENUE), raw_symbol=symbol, asset_class=AssetClass.INDEX, currency=INR, price_precision=2,
        price_increment=Price.from_str('0.05'), multiplier=Quantity.from_int(1), lot_size=Quantity.from_int(1), underlying=index,
        option_kind=OptionKind.CALL if call else OptionKind.PUT, strike_price=Price.from_int(strike), activation_ns=0,
        expiration_ns=midnight(expiry) + 86399 * SECOND, ts_event=0, ts_init=0)


def index_day(index, date):
    """Index prices in time order, or None."""
    path = f'{ROOT}/{index}/spot/{index}_SPOT_{date[:4]}.parquet'
    t = read(path, date) if os.path.exists(path) else None
    if t is None or not len(t['sec']):
        return None
    order = np.argsort(t['sec'], kind='stable')
    return {k: v[order] for k, v in t.items()}


def chain_day(index, date, expiry, first_second, strikes=None, slippage=lambda p: 0 * p):
    """{(strike, is call): (instrument, ticks)} from `first_second` on, for strikes in the given (low, high) range or all."""
    start, chain = midnight(date), {}
    parts = []
    for name in listed_names(index, expiry):
        path = f'{ROOT}/{index}/options/{index}_{name}.parquet'
        t = read(path, date) if os.path.exists(path) else None
        if t is not None:
            parts.append(t)
    if not parts:
        return None
    t = {k: np.concatenate([p[k] for p in parts]) for k in parts[0]}
    if strikes:
        keep = (t['strike'] >= strikes[0]) & (t['strike'] <= strikes[1])
        t = {k: v[keep] for k, v in t.items()}
    order = np.lexsort((t['sec'], ~t['call'], t['strike']))
    t = {k: v[order] for k, v in t.items()}
    cuts = np.flatnonzero((np.diff(t['strike']) != 0) | (np.diff(t['call'].astype(np.int8)) != 0)) + 1
    for a, b in zip(np.r_[0, cuts], np.r_[cuts, len(t['sec'])]):
        if a == b:
            continue
        sec, paise = t['sec'][a:b], t['paise'][a:b]
        ok = good(paise) & (sec >= first_second)
        if ok.any():
            strike, call = int(t['strike'][a]), bool(t['call'][a])
            instrument = option(index, expiry, strike, call, start)
            chain[strike, call] = (instrument, quotes(instrument, start, sec[ok], paise[ok], slippage))
    return chain
