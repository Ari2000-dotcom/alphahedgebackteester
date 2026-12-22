"""Compares two trade files field by field. usage: python tools/compare_trades.py A.csv B.csv [--days-of-b]"""
import collections, csv, sys

def read(path):
    rows = list(csv.DictReader(open(path, newline='')))
    # `bt run` files use other names for the same things.
    if rows and 'type' in rows[0]:
        rows = [{'date': r['date'], 'expiry': r['expiry'], 'side': r['type'], 'pnl': r['points'],
                 **{k: r[k] for k in ('n', 'strike', 'entry_time', 'entry', 'exit_time', 'exit', 'reason')}} for r in rows]
    table = {(r['date'], r['side'], r['n']): r for r in rows}
    assert len(table) == len(rows), path + ' repeats a trade'
    return table

a, b = read(sys.argv[1]), read(sys.argv[2])
if '--days-of-b' in sys.argv:       # B covers only some days
    days = {k[0] for k in b}
    a = {k: r for k, r in a.items() if k[0] in days}
both = a.keys() & b.keys()
wrong = [(k, {f: (a[k][f], b[k][f]) for f in a[k] if a[k][f] != b[k][f]}) for k in sorted(both) if a[k] != b[k]]
print(f'A {len(a)} trades, B {len(b)}, identical {len(both) - len(wrong)}, different {len(wrong)}, only A {len(a.keys() - b.keys())}, only B {len(b.keys() - a.keys())}')
days = {k[0] for k, _ in wrong} | {k[0] for k in a.keys() ^ b.keys()}
points = lambda t: sum(float(r['pnl']) for r in t.values())
print(f'points: A {points(a):.2f}, B {points(b):.2f}; days affected {len(days)}: {sorted(days)[:60]}')
for k, d in wrong[:8]:
    print('  differs', *k, d)
for name, one, two in (('A', a, b), ('B', b, a)):
    for k in sorted(one.keys() - two.keys())[:4]:
        print('  only', name, *one[k].values())
