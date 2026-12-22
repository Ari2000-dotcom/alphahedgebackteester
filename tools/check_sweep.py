"""Checks a sweep: random rows of results.csv are rebuilt here, run one by one with `bt run`, and added up again.

usage: python tools/check_sweep.py SWEEP.json SWEEP_OUT_FOLDER [ROWS] [SEED]
"""
import concurrent.futures, copy, csv, datetime as dt, json, os, random, subprocess, sys, tempfile

BT = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', 'target', 'release', 'bt.exe')
paise = lambda t: round(float(t) * 100)


def clock(t):
    return sum(int(x) * m for x, m in zip(t.split(':'), (3600, 60, 1)))


def listed(v):
    """The values of one entry, as (text in results.csv, value)."""
    if 'values' in v:
        out = v['values']
    else:
        a, b, s = (v['range'][k] for k in ('from', 'to', 'step'))
        if isinstance(a, str):
            f = lambda x: str(dt.timedelta(seconds=x)).zfill(8)
            out = [(f(x)[:5] if x % 60 == 0 else f(x)) for x in range(clock(a), clock(b) + 1, clock(s))]
        else:
            out = [round(a + i * s, 6) for i in range(int((b - a) / s + 1e-9) + 1)]
    return {x if isinstance(x, str) else json.dumps(x, separators=(',', ':')): x for x in out}


def change(settings, path, value):
    *way, last = path.split('.')
    places = [settings]
    for key in way:
        nxt = []
        for p in places:
            if isinstance(p, list):
                nxt += p if key == '*' else [p[int(key) - 1]]
            else:
                if p.get(key) is None:
                    p[key] = {}
                nxt.append(p[key])
        places = nxt
    for p in places:
        p[last] = copy.deepcopy(value)


def check(row):
    s = copy.deepcopy(base)
    for v in sweep['vary']:
        for path in v['set']:
            change(s, path, values[v['name']][row[v['name']]])
    with tempfile.TemporaryDirectory() as tmp:
        with open(tmp + '/s.json', 'w') as f:
            json.dump(s, f)
        subprocess.run([os.path.abspath(BT), 'run', tmp + '/s.json', tmp], check=True, capture_output=True)
        with open(tmp + '/days.csv', newline='') as f:
            days = list(csv.DictReader(f))
        with open(tmp + '/trades.csv', newline='') as f:
            trades = list(csv.DictReader(f))
    net, years = {d['date']: 0 for d in days if not d['skipped']}, {}
    for t in trades:
        net[t['date']] += paise(t['net'])
    total = peak = fall = 0
    for date, x in net.items():
        total += x
        peak = max(peak, total)
        fall = max(fall, peak - total)
        years[date[:4]] = years.get(date[:4], 0) + x
    want = dict(days=len(net), skipped=len(days) - len(net), trades=len(trades), gross=sum(paise(t['gross']) for t in trades),
                charges=sum(paise(t['charges']) for t in trades), net=total, drawdown=fall, worst_day=min([0, *net.values()]), **years)
    got = {k: int(row[k]) if k in ('days', 'skipped', 'trades') else paise(row[k]) for k in want}
    empty = [y for y in row if y.isdigit() and y not in years and row[y]]
    return {k: (want[k], got[k]) for k in want if want[k] != got[k]}, empty


with open(sys.argv[1]) as f:
    sweep = json.load(f)
base = sweep['base']
if isinstance(base, str):
    with open(os.path.join(os.path.dirname(sys.argv[1]), base)) as f:
        base = json.load(f)
values = {v['name']: listed(v) for v in sweep['vary']}
with open(os.path.join(sys.argv[2], 'results.csv'), newline='') as f:
    rows = list(csv.DictReader(f))
combos = [tuple(r[n] for n in values) for r in rows]
assert len(set(combos)) == len(rows), 'a combination is listed twice'
random.seed(int(sys.argv[4]) if len(sys.argv) > 4 else 1)
some = random.sample(rows, min(int(sys.argv[3]) if len(sys.argv) > 3 else 15, len(rows)))
with concurrent.futures.ThreadPoolExecutor(2) as pool:
    results = list(pool.map(check, some))
bad = [(r['rank'], x) for r, x in zip(some, results) if x[0] or x[1]]
print(f'{len(some)} of {len(rows)} combinations rebuilt and run one by one: {len(some) - len(bad)} equal, {len(bad)} different')
for b in bad[:10]:
    print('  rank', *b)
sys.exit(bool(bad))
