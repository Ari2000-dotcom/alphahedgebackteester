"""Compares `bt daily` output with the daily table in market.duckdb (opened read-only).

usage: python tools/check_daily.py OUT_FOLDER [market.duckdb]
"""
import sys
import duckdb

out = sys.argv[1]
db = sys.argv[2] if len(sys.argv) > 2 else r'G:\MarketDB\MarketDB\market.duckdb'
c = duckdb.connect()
c.execute(f"attach '{db}' as m (read_only)")
c.execute(f"""create table mine as select * from read_csv('{out}/*.csv', header=true, columns={{
  'date':'DATE','underlying':'VARCHAR','type':'VARCHAR','expiry':'DATE','strike':'INTEGER',
  'open':'BIGINT','high':'BIGINT','low':'BIGINT','close':'BIGINT','ticks':'BIGINT'}})""")
c.execute("""create table theirs as select date, underlying, type, expiry, coalesce(strike,0) as strike,
  (open*100)::bigint as open, (high*100)::bigint as high, (low*100)::bigint as low, (close*100)::bigint as close, ticks from m.daily""")
c.execute("update mine set strike = coalesce(strike,0)")
c.execute("""create table j as select coalesce(a.date,b.date) as date, coalesce(a.underlying,b.underlying) as underlying,
  coalesce(a.type,b.type) as type, coalesce(a.expiry,b.expiry) as expiry, coalesce(a.strike,b.strike) as strike,
  a.ticks as mt, b.ticks as tt, a.open as mo, b.open as tob, a.high as mh, b.high as th, a.low as ml, b.low as tl, a.close as mc, b.close as tc
  from mine a full join theirs b on a.date=b.date and a.underlying=b.underlying and a.type=b.type
  and a.expiry is not distinct from b.expiry and a.strike=b.strike""")
q = lambda s: c.execute(s).fetchall()
print('rows: mine %d, table %d' % (q('select count(*) from mine')[0][0], q('select count(*) from theirs')[0][0]))
print('ticks: mine %d, table %d' % (q('select sum(ticks) from mine')[0][0], q('select sum(ticks) from theirs')[0][0]))
for name, cond in [('only in mine', 'tt is null'), ('only in table', 'mt is null'), ('ticks differ', 'mt<>tt'),
                   ('high/low differ', 'mh<>th or ml<>tl'), ('open differs', 'mo<>tob'), ('close differs', 'mc<>tc')]:
    print('%-16s %d' % (name, q(f'select count(*) from j where {cond}')[0][0]))
    for row in q(f"""select underlying, type='SPOT' spot, type='FUT' fut, count(*), min(date), max(date) from j where {cond}
                     group by 1,2,3 order by 4 desc limit 6"""):
        print('     ', row)
    for row in q(f'select date,underlying,type,expiry,strike,mt,tt,mo,tob,mh,th,ml,tl,mc,tc from j where {cond} limit 3'):
        print('      e.g.', *row)
