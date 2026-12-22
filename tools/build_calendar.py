"""Builds calendar/trading_days.csv and calendar/expiries.csv from MarketDB (read-only). Run again after adding data.

trading_days.csv  days that count for DTE: every day with option prices, plus the days in the _expiries calendars
                  (full special sessions without data, and the coming weeks). Evening Muhurat sessions do not count.
expiries.csv      listed expiry (the name of the file) -> actual expiry
                  holiday   the listed day was a holiday, so it expired on the previous trading day
                  renamed   the exchange moved the contract to another weekday, and it continues under a new date
                  early     the options lost all time value on an earlier weekday, so that was the real expiry
                  no_data   kept as listed, but the data stops before it
"""
import bisect, collections, csv, datetime as dt, glob, os, re, statistics, sys
import duckdb
import pyarrow.parquet as pq

ROOT = (sys.argv[1] if len(sys.argv) > 1 else 'G:/MarketDB/MarketDB').replace('\\', '/')
OUT = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), 'calendar')
iso = dt.date.fromisoformat
# NIFTY weekly options began on 11 Feb 2019, so these expiries did not exist before it.
FIRST_TRADED = {('NIFTY', iso(e)): '2019-02-11' for e in ('2019-02-14', '2019-02-21')}

data = collections.defaultdict(set)                  # (index, listed expiry) -> days with prices
for path in glob.glob(ROOT + '/*/options/*.parquet'):
    name = re.search(r'([A-Z]+)_(\d{4}-\d\d-\d\d)\.parquet$', path)
    f = pq.ParquetFile(path)
    at = f.schema_arrow.names.index('ts')
    for g in range(f.num_row_groups):
        s = f.metadata.row_group(g).column(at).statistics
        a, b = s.min.date(), s.max.date()
        if (b - a).days > 1:                         # days in between are not known from the footer
            data[name[1], iso(name[2])].update(x.as_py().date() for x in f.read_row_group(g, columns=['ts'])['ts'].unique())
        else:
            data[name[1], iso(name[2])].update((a, b))

days = set().union(*data.values())
last_data = max(days)
for path in glob.glob(ROOT + '/_expiries/*_dte_calendar.csv'):
    days |= {iso(r['date']) for r in csv.DictReader(open(path))}
days = sorted(days)

db = duckdb.connect(ROOT + '/market.duckdb', read_only=True)


def expired(index, listed, day):
    """True if, at the strike nearest the index, the call or the put closed almost worthless."""
    row = db.execute("""with s as (select "close" p from daily where underlying=? and type='SPOT' and date=?),
        x as (select strike, max("close") filter (type='CE') c, max("close") filter (type='PE') p from daily
              where underlying=? and expiry=? and date=? and type in ('CE','PE') group by 1)
        select least(c, p) / (select p from s) from x where c is not null and p is not null
        order by abs(strike - (select p from s)) limit 1""", [index, day, index, listed, day]).fetchone()
    return row is not None and row[0] is not None and float(row[0]) < 0.0001


rows = []
for index in sorted({k[0] for k in data}):
    actual, group = {}, collections.defaultdict(set)
    for (i, listed), seen in data.items():
        if i == index:
            a = listed if listed > days[-1] else days[bisect.bisect_right(days, listed) - 1]
            actual[listed] = a
            group[a] |= seen
    moved, early = {}, {}
    for a, seen in group.items():
        if a <= last_data and a not in seen:
            last = max(seen)
            if 0 < (a - last).days <= 7 and any(expired(index, l, last) for l in actual if actual[l] == a):
                early[a] = last
                continue
            after = [b for b, other in group.items() if b != a and abs((b - a).days) <= 7
                     and b.weekday() != a.weekday() and min(other) > max(seen)]
            if after:
                # The one whose prices start soonest: a far monthly contract continues as a monthly, not as a new weekly.
                moved[a] = min(after, key=lambda b: (min(group[b]), abs((b - a).days)))
    for listed, a in sorted(actual.items()):
        end = a
        while end in moved:
            end = moved[end]
        end = early.get(end, end)
        why = 'early' if a in early else 'renamed' if end != a else 'holiday' if a != listed else 'no_data' if a <= last_data and a not in group[a] else ''
        rows.append((index, listed, end, why))

# Monthly = last expiry of the month, unless it is next month's first weekly pulled back by a holiday (30 Apr 2025).
traded = set(days)
monthly = set()
for index in {r[0] for r in rows}:
    real = sorted({r[2] for r in rows if r[0] == index})
    by_month = collections.defaultdict(list)
    for before, e in zip([None] + real, real):
        d = e + dt.timedelta(1)
        pulled = False
        while before and e < days[-1] and d not in traded and (d - e).days <= 4:
            pulled |= d.month != e.month and d.weekday() == before.weekday() != e.weekday()
            d += dt.timedelta(1)
        by_month[e.year, e.month].append((not pulled, e))
    monthly |= {(index, max(v)[1]) for v in by_month.values()}
rows = [r + (int((r[0], r[2]) in monthly), FIRST_TRADED.get((r[0], r[2]), '')) for r in rows]

os.makedirs(OUT, exist_ok=True)
with open(OUT + '/trading_days.csv', 'w', newline='') as f:
    csv.writer(f, lineterminator='\n').writerows([('date',)] + [(d,) for d in days])
with open(OUT + '/expiries.csv', 'w', newline='') as f:
    csv.writer(f, lineterminator='\n').writerows([('underlying', 'listed', 'actual', 'why', 'monthly', 'first_traded')] + rows)
print(len(days), 'trading days', days[0], 'to', days[-1], '|', len(rows), 'expiries', dict(collections.Counter(r[3] for r in rows)))

# A renamed contract is the same contract, so its prices must carry on across the change.
for index, listed, end, why, *_ in rows:
    if why not in ('renamed', 'holiday', 'early'):
        continue
    line = f'{index:<11}{listed} {listed:%a} -> {end} {end:%a}  {why:<8} last {max(data[index, listed])}'
    new = [l for i, l, e, *_ in rows if i == index and e == end and l != listed]
    pairs = db.execute("""with a as (select strike, type, arg_max("close", date) p, max(date) d from daily where underlying=? and expiry=? and type in ('CE','PE') group by all),
        b as (select strike, type, arg_min(open, date) p, min(date) d from daily where underlying=? and list_contains(?, expiry) and type in ('CE','PE') and date > ? group by all)
        select a.p, b.p from a join b using(strike, type) where a.p > 20 and b.d - a.d <= 5""", [index, listed, index, new, max(data[index, listed])]).fetchall() if new else []
    if pairs:
        line += f'  {len(pairs)} contracts, median next/previous price {statistics.median(float(b) / float(a) for a, b in pairs):.2f}'
    print(line)
for r in rows:
    if r[3] == 'no_data':
        print('no data at expiry:', r[0], r[1], 'last', max(data[r[0], r[1]]))
