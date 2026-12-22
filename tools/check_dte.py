"""Compares `bt dte` with the hand-checked calendars in MarketDB. usage: python tools/check_dte.py [MARKETDB]"""
import csv, os, subprocess, sys
root = sys.argv[1] if len(sys.argv) > 1 else 'G:/MarketDB/MarketDB'
for index in ('NIFTY', 'SENSEX'):
    text = subprocess.run([os.path.abspath('target/release/bt.exe'), 'dte', index], capture_output=True, text=True, check=True).stdout
    mine = {r['date']: (r['expiry'], r['dte']) for r in csv.DictReader(text.splitlines())}
    theirs = {r['date']: (r['expiry'], r['dte']) for r in csv.DictReader(open(f'{root}/_expiries/{index.lower()}_dte_calendar.csv'))}
    wrong = [(d, theirs[d], mine.get(d)) for d in theirs if theirs[d] != mine.get(d)]
    print(index, len(theirs), 'days,', len(theirs) - len(wrong), 'agree', wrong[:20])
