"""Packs the MarketDB files that are newer than, or missing from, an existing pack. MarketDB and the pack are only read.

usage: python deploy/make_update.py [MARKETDB_FOLDER PACK_FOLDER OUT_FOLDER]
Unpack the original pack first and this update after it; setup-marketdb.ps1 does both.
"""
import glob, hashlib, os, sys, tarfile

root, pack, out = sys.argv[1:] if len(sys.argv) > 1 else ('G:/MarketDB/MarketDB', 'G:/MarketDB/_vps_pack', os.path.join(os.path.dirname(os.path.abspath(__file__)), 'marketdb'))
packed = {}
for p in sorted(glob.glob(pack + '/*.tar')):
    with tarfile.open(p) as t:
        packed.update({m.name.replace('\\', '/').removeprefix('./'): (m.size, int(m.mtime)) for m in t if m.isfile()})
assert packed, 'the pack is empty'
top = next(iter(packed)).split('/')[0]
todo, live = [], set()
for folder, dirs, files in os.walk(root):
    dirs[:] = [d for d in dirs if not d.startswith('_backup')]
    for f in files:
        if f == 'market.duckdb':        # made again on the VPS, because it holds full paths
            continue
        path = os.path.join(folder, f)
        name = f'{top}/' + os.path.relpath(path, root).replace('\\', '/')
        live.add(name)
        s = os.stat(path)
        size, when = packed.get(name, (-1, 0))
        if size != s.st_size or abs(when - s.st_mtime) > 2:
            todo.append((name, path))
gone = sorted(packed.keys() - live)
if gone:
    print('WARNING: in the pack but no longer in MarketDB:', *gone, sep='\n  ')
if not todo:
    sys.exit('the pack is already up to date')
os.makedirs(out, exist_ok=True)
tar = os.path.join(out, 'marketdb_update.tar')
with tarfile.open(tar + '.tmp', 'w', format=tarfile.PAX_FORMAT) as t:
    for name, path in sorted(todo):
        t.add(path, name)
os.replace(tar + '.tmp', tar)
with open(tar, 'rb') as f:
    digest = hashlib.file_digest(f, 'sha256').hexdigest()
with open(os.path.join(out, 'marketdb_update.sha256'), 'w', newline='\n') as f:
    f.write(f'{digest}  marketdb_update.tar\n')
print(f'{len(todo)} files, {os.path.getsize(tar) / 1e6:.0f} MB: {tar}')
