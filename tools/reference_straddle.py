"""Runs the original straddle_backtest.py logic over all days, for comparison with the Rust engine.

The original file is not changed. Two versions are written:
  original.csv  exactly as in the script
  fixed.csv     same rules, but each row is filtered by date (some row groups hold several days)

usage: python tools/reference_straddle.py OUT_FOLDER [MARKETDB_FOLDER]
"""
import csv, datetime, os, sys
from multiprocessing import Pool

OUT = sys.argv[1] if len(sys.argv) > 1 else 'out'
ROOT = (sys.argv[2] if len(sys.argv) > 2 else 'G:/MarketDB/MarketDB').replace('\\', '/')


def load(fixed):
    text = open(ROOT + '/_tools/straddle_backtest.py', encoding='utf8').read()
    text = text[:text.index("if sys.argv[1] == '--day'")]
    assert "ROOT = 'E:/MarketDB'" in text
    ns = {'__name__': 'reference'}
    exec(compile(text.replace("ROOT = 'E:/MarketDB'", 'ROOT = %r' % ROOT), 'straddle_backtest.py', 'exec'), ns)
    if fixed:
        pq, pc, np, pa, files = ns['pq'], ns['pc'], ns['np'], ns['pa'], ns['files']

        def options_of(day, expiry):
            if expiry not in files:
                f = pq.ParquetFile('%s/NIFTY/options/NIFTY_%s.parquet' % (ROOT, expiry))
                at = f.schema_arrow.names.index('ts')
                files[expiry] = (f, [(s.min.date(), s.max.date()) for s in
                                     (f.metadata.row_group(i).column(at).statistics for i in range(f.num_row_groups))])
            f, spans = files[expiry]
            groups = [i for i, (a, b) in enumerate(spans) if a <= day <= b]
            if not groups:
                return None
            t = f.read_row_groups(groups)
            sec = ns['seconds'](t['ts'], day)
            keep = (sec >= 0) & (sec < 86400)
            if not keep.any():
                return None
            call = pc.equal(t['type'], 'CE').to_numpy(zero_copy_only=False)
            return t['strike'].to_numpy()[keep], call[keep], sec[keep], pc.cast(t['price'], pa.float64()).to_numpy()[keep]
        ns['options_of'] = options_of
    return ns


def work(job):
    fixed, part, parts = job
    ns = load(fixed)
    cal, clock = ns['CAL'], ns['clock']
    rows, skipped = [], []
    for day, expiry in cal[len(cal) * part // parts:len(cal) * (part + 1) // parts]:
        result, why = ns['run_day'](day, expiry)
        if why:
            skipped.append((day, why))
            continue
        for x in result['trades']:
            rows.append((day, expiry, x['side'], x['n'], x['strike'], clock(x['entry_t']), '%.2f' % x['entry'],
                         clock(x['exit_t']), '%.2f' % x['exit'], x['reason'], '%.2f' % x['pnl']))
    return fixed, part, rows, skipped


if __name__ == '__main__':
    os.makedirs(OUT, exist_ok=True)
    parts = 16
    with Pool(6) as pool:
        done = sorted(pool.map(work, [(f, p, parts) for f in (False, True) for p in range(parts)], chunksize=1), key=lambda r: r[:2])
    for fixed, name in ((False, 'original'), (True, 'fixed')):
        rows = [r for d in done if d[0] == fixed for r in d[2]]
        skipped = [r for d in done if d[0] == fixed for r in d[3]]
        for suffix, head, data in (('', 'date,expiry,side,n,strike,entry_time,entry,exit_time,exit,reason,pnl', rows), ('_skipped', 'date,why', skipped)):
            with open(f'{OUT}/{name}{suffix}.csv', 'w', newline='') as f:
                w = csv.writer(f, lineterminator='\n')
                w.writerow(head.split(','))
                w.writerows(data)
        print(name, 'days', len({r[0] for r in rows}), 'trades', len(rows), 'skipped', len(skipped), 'points %.2f' % sum(float(r[-1]) for r in rows))
