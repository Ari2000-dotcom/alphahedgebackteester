"""Replays examples/check_rules.json one tick at a time in plain Python, sharing no code with the engine, and compares.

usage: bt run examples/check_rules.json out/check, then python tools/check_rules.py out/check [MARKETDB]
"""
import bisect, csv, sys
from multiprocessing import Pool
import duckdb

ROOT = sys.argv[2] if len(sys.argv) > 2 else 'G:/MarketDB/MarketDB'
OPEN, CLOSE = 34200, 54900


def bad(p, i):
    if i == 0 or i + 1 >= len(p):
        return False
    a, x, b = p[i - 1], p[i], p[i + 1]
    hi, lo = max(a, b), min(a, b)
    return (hi - lo) * 100 <= hi * 15 and ((x * 10 > hi * 13 and x - hi > 1000) or (x * 10 < lo * 7 and lo - x > 1000))


def replay(job):
    date, expiry = job
    con = duckdb.connect()
    con.execute('set threads=1')
    rows = con.execute(f"""select strike, type, date_diff('second', ts::date::timestamp, ts), (price*100)::int
        from read_parquet('{ROOT}/NIFTY/options/NIFTY_{expiry}.parquet') where ts >= '{date}' and ts < date '{date}' + 1""").fetchall()
    book = {}
    for k, t, s, p in rows:
        book.setdefault((k, t), []).append((s, p))
    legs = []
    for side, lots in (('CE', 1), ('PE', 2)):
        best = None
        for (k, t), v in sorted(book.items()):
            i = bisect.bisect_right([x[0] for x in v], OPEN) - 1
            if t == side and i >= 0 and OPEN - v[i][0] <= 60 and (best is None or abs(v[i][1] - 10000) < best[0]):
                best = (abs(v[i][1] - 10000), k)
        if best is None:
            return date, None
        v = book[best[1], side]
        px = [p for _, p in v]
        ticks = [(s, p) for i, (s, p) in enumerate(v) if s >= OPEN and not bad(px, i)]
        if not ticks or ticks[0][0] > OPEN + 60:
            return date, None
        legs.append(dict(side=side, strike=best[1], lots=lots, ticks=ticks, entry=ticks[0], at=1, last=ticks[0], best=0, out=None))
    kept = None
    for sec in range(OPEN, CLOSE + 1):
        moved = False
        for g in legs:
            e = g['entry'][1]
            while g['at'] < len(g['ticks']) and g['ticks'][g['at']][0] == sec:
                p = g['ticks'][g['at']][1]
                g['at'] += 1
                if g['out']:
                    continue
                g['last'], moved = (sec, p), True
                steps = g['best'] // 1000
                if (p - e) * 2 >= e - steps * 1000:           # 50% stop, 5 points tighter per 10 points gained
                    g['out'] = (sec, p, 'TRAIL' if steps else 'SL')
                g['best'] = max(g['best'], e - p)
        live = [g for g in legs if g['entry'][0] <= sec]
        if moved and live:
            total = sum((g['entry'][1] - g['last'][1]) * g['lots'] for g in live)
            if total >= 4000:
                kept = max(kept if kept is not None else -10**9, 1500 + (total - 4000) // 1000 * 1000)
            why = 'OVERALL SL' if total <= -6000 else 'OVERALL TARGET' if total >= 9000 else 'PROFIT LOCK' if kept is not None and total <= kept else None
            if why:
                for g in legs:
                    if not g['out']:
                        g['out'] = (*g['last'], why) if g['entry'][0] <= sec else 'NEVER'
                break
        if all(g['out'] for g in legs):
            break
    out = []
    for g in legs:
        if g['out'] != 'NEVER':
            s, p, why = g['out'] or (*g['last'], 'TIME')
            out.append((g['side'], g['strike'], g['entry'][0], g['entry'][1], s, p, why))
    return date, out


if __name__ == '__main__':
    sec = lambda t: sum(int(x) * m for x, m in zip(t.split(':'), (3600, 60, 1)))
    paise = lambda x: round(float(x) * 100)
    mine = {}
    for r in csv.DictReader(open(sys.argv[1] + '/trades.csv')):
        mine.setdefault(r['date'], []).append((r['type'], int(r['strike']), sec(r['entry_time']), paise(r['entry']), sec(r['exit_time']), paise(r['exit']), r['reason']))
    days = [(r['date'], r['expiry']) for r in csv.DictReader(open(sys.argv[1] + '/days.csv')) if not r['skipped']][::4]
    with Pool(6) as pool:
        got = pool.map(replay, days)
    wrong = [(d, g, mine.get(d)) for d, g in got if g != mine.get(d)]
    kinds = {}
    for d, _ in days:
        for t in mine.get(d, []):
            kinds[t[-1]] = kinds.get(t[-1], 0) + 1
    print(len(days), 'days replayed,', len(days) - len(wrong), 'identical; exits covered', kinds)
    for w in wrong[:6]:
        print(*w, sep='\n   ')
