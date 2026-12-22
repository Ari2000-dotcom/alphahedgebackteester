"""Tests the server with the engine as a separate program (bt-agent), which does what a browser does, with a temporary database. Your own server may stay open.

usage: python tools/check_server.py        (about a minute)
"""
import collections, concurrent.futures as cf, ctypes, http.client, json, os, re, shutil, subprocess, sys, tempfile, time

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
EXE = os.environ.get('BT_EXE_DIR') or os.path.join(ROOT, 'target', 'release')
PORT = 8799
tmp = tempfile.mkdtemp()
failed = []


def check(what, ok, more=''):
    print('ok    ' if ok else 'FAILED', what, more, flush=True)
    if not ok:
        failed.append(what)


def ask(method, path, body=None, cookie=None, key=None, host=None, raw=False):
    c = http.client.HTTPConnection('127.0.0.1', PORT, timeout=60)
    h = {'Host': host or f'127.0.0.1:{PORT}'}
    if body is not None:
        h['Content-Type'] = 'application/json'
    if cookie:
        h['Cookie'] = 'session=' + cookie
    if key:
        h['Authorization'] = 'Bearer ' + key
    c.request(method, path, None if body is None else json.dumps(body), h)
    r = c.getresponse()
    data = r.read()
    c.close()
    if raw:
        return r.status, data
    try:
        return r.status, json.loads(data or b'{}'), r.getheader('Set-Cookie')
    except ValueError:
        return r.status, data, r.getheader('Set-Cookie')


def server(*args):
    log = open(tmp + '/server.log', 'a')
    env = dict(os.environ, BT_BIND=f'127.0.0.1:{PORT}', BT_HOME=tmp, BT_DAILY_GB='2')
    p = subprocess.Popen([EXE + '/bt-server.exe', *args], env=env, stdout=log, stderr=log)
    for _ in range(100):
        time.sleep(0.1)
        if 'open http' in open(tmp + '/server.log').read().split('=====')[-1] or p.poll() is not None:
            break
    return p


def agent(key):
    env = dict(os.environ, BT_KEY=key, BT_SERVER=f'http://127.0.0.1:{PORT}')
    return subprocess.Popen([ROOT + '/target/release/bt-agent.exe'], env=env, stdout=open(tmp + '/agent.log', 'a'), stderr=subprocess.STDOUT)


def written(p):
    """Bytes the process wrote to files or its window; network traffic is counted elsewhere by Windows."""
    n = (ctypes.c_ulonglong * 6)()
    ctypes.windll.kernel32.GetProcessIoCounters(ctypes.c_void_p(int(p._handle)), n)
    return n[4]


def visitor():
    """Opens the website like a new browser and returns the secret from its cookie."""
    return re.search('visitor=(\\w+)', ask('GET', '/api/me')[2]).group(1)


def runs(who):
    return ask('GET', '/api/runs', key=who)[1]


def wait(cookie, run, states=('done', 'failed', 'stopped'), limit=120):
    end = time.time() + limit
    while time.time() < end:
        r = next(r for r in runs(cookie)['runs'] if r['id'] == run)
        if r['status'] in states:
            return r
        time.sleep(0.1)
    raise TimeoutError(r)


procs = []
try:
    procs.append(server())
    admin = re.search('^ {4}(\\w{64})$', open(tmp + '/server.log').read(), re.M).group(1)
    with open(ROOT + '/examples/straddle_later.json') as f:
        base = json.load(f)
    s = dict(base, **{'from': '2024-01-01', 'to': '2024-12-31'})
    access = {'open': True, 'indexes': ['NIFTY'], 'from': '2024-01-01', 'to': '2024-12-31'}
    u, o = visitor(), visitor()

    # The website
    check('everything is open at first', len(ask('GET', '/api/me')[1]['indexes']) == 6)
    check('only the admin decides what is open', {ask('POST', '/api/access', access, key=k)[0] for k in (u, None, 'x' * 64)} == {403})
    check('wrong admin key refused', ask('POST', '/api/login', {'key': u})[0] == 401)
    session = re.search('admin=(\\w+)', ask('POST', '/api/login', {'key': admin})[2]).group(1)
    check('the admin changes it', ask('POST', '/api/access', access, key=admin)[0] == 200 and ask('GET', '/api/me')[1] == {'admin': False, 'indexes': [{'name': 'NIFTY', 'first': '2024-01-01', 'last': '2024-12-31'}]})
    check('each visitor gets a secret of their own', u != o and len(u) == 64)
    check('without a cookie nothing starts', ask('POST', '/api/runs', {'key': 'x', 'settings': s})[0] == 401)
    for what, change in [('earlier', {'from': '2023-12-29'}), ('later', {'to': '2025-01-01'}), ('index', {'index': 'SENSEX'})]:
        r = ask('POST', '/api/runs', {'key': what, 'settings': dict(s, **change)}, key=u)
        check(f'test of what is not open refused ({what})', r[0] == 403, r[1].get('error', ''))
    check('wrong host refused', ask('GET', '/api/runs', key=u, host='evil.example')[0] == 403)

    # Prices, asked for directly with a valid key, without the PC program
    run = ask('POST', '/api/runs', {'key': 'direct', 'settings': dict(s, **{'from': '2024-03-01', 'to': '2024-03-28'})}, key=u)[1]['id']
    status, data = ask('GET', '/agent/job', key=u, raw=True)
    job = json.loads(data)
    day = lambda date, k=u, lease=job['lease'], kind='options', e='2024-03-07': ask('GET', f'/agent/day/{run}/{lease}/{kind}/{date}/{e}', key=k, raw=True)
    good = day('2024-03-05')
    check('day of the test is sent', good[0] == 200 and len(good[1]) > 100_000, f'{len(good[1]) / 1e6:.2f} MB')
    check('allowed year, but not part of this test', day('2024-04-02', e='2024-04-04')[0] == 403)
    check('another year', day('2023-03-01', e='2023-03-02')[0] == 403)
    check("another user with this user's run", day('2024-03-05', k=o)[0] == 409)
    check('made-up run secret', day('2024-03-05', lease='0' * 64)[0] == 409)
    check('no key', day('2024-03-05', k=None)[0] == 401)
    check('strange paths', all(day('2024-03-05', kind=k)[0] == 404 for k in ('futures', 'users', '..%2f..')))
    ask('POST', f'/api/runs/{run}/stop', {}, key=u)
    check('nothing after the test was stopped', day('2024-03-05')[0] == 409)

    # The whole way
    pc = agent(u)
    procs.append(pc)
    run = ask('POST', '/api/runs', {'key': 'year', 'settings': s}, key=u)[1]['id']
    r = wait(u, run)
    check('test runs', r['status'] == 'done', f"{r['totals'] and r['totals']['trades']} trades, {r['seconds']:.1f} s first time {r['error'] or ''}")
    with open(tmp + '/s.json', 'w') as f:
        json.dump(s, f)
    subprocess.run([ROOT + '/target/release/bt.exe', 'run', tmp + '/s.json', tmp + '/own'], check=True, capture_output=True)
    for name in ('trades.csv', 'days.csv'):
        with open(f'{tmp}/own/{name}', 'rb') as f:
            check(f'{name} equal to `bt run`', ask('GET', f'/api/runs/{run}/{name}', key=u, raw=True)[1] == f.read())
    check("another user cannot read or stop it", ask('GET', f'/api/runs/{run}/trades.csv', key=o)[0] == 404 and runs(o)['runs'] == [])
    r = wait(u, ask('POST', '/api/runs', {'key': 'again', 'settings': s}, key=u)[1]['id'])
    received = re.findall('([0-9]+) MB received', open(tmp + '/agent.log').read())
    check('second time comes from RAM', received[-1] == '0', f"{r['seconds']:.1f} s; MB received: {received}")
    size = os.path.getsize(tmp + '/agent.log')
    check('PC program wrote nothing to disk', written(pc) <= size, f'{written(pc)} bytes, its window text is {size}')

    # The PC goes away in the middle
    big = dict(base, **{'from': '2018-01-01', 'to': '2026-12-31'})
    adminpc = agent(admin)
    procs.append(adminpc)
    run = ask('POST', '/api/runs', {'key': 'big', 'settings': big}, key=admin)[1]['id']
    while not next(x for x in runs(admin)['runs'] if x['id'] == run)['done'] > 20:
        time.sleep(0.02)
    adminpc.kill()
    began = time.time()
    r = wait(admin, run, ('waiting', 'done'), 60)
    check('a closed page gives the test back', r['status'] == 'waiting', f'after {time.time() - began:.0f} s')
    procs[0].kill()                       # and so does the server, without any warning
    open(tmp + '/server.log', 'a').write('=====')
    procs[0] = server()
    check('everything is still there after a crash', len(runs(u)['runs']) == 3 and runs(admin)['runs'][0]['status'] == 'waiting')
    adminpc = agent(admin)
    procs.append(adminpc)
    r = wait(admin, run)
    check('and the test finishes', r['status'] == 'done', f"{r['totals']['trades']} trades, {r['seconds']:.1f} s, net {r['totals']['net'] / 100}")

    # Many at once
    with cf.ThreadPoolExecutor(60) as pool:
        same = list(pool.map(lambda _: ask('POST', '/api/runs', {'key': 'click', 'settings': s}, key=o), range(200)))
        check('200 equal clicks make one test', len({x[1]['id'] for x in same}) == 1)
        many = list(pool.map(lambda i: ask('POST', '/api/runs', {'key': f'm{i}', 'settings': s}, key=o)[0], range(200)))
        c = collections.Counter(many)
        check('up to 100 at once are accepted', c[200] == 99 and c[429] == 101, dict(c))
        t = []
        def one(_):
            b = time.perf_counter()
            x = ask('GET', '/api/runs', key=u)[0]
            t.append(time.perf_counter() - b)
            return x
        ok = set(pool.map(one, range(2000))) == {200}
        t.sort()
        check('2,000 page requests, 60 at a time', ok and t[1900] < 0.3, f'95% under {t[1900] * 1000:.0f} ms')

    # What is open changes
    ask('POST', '/api/access', dict(access, **{'from': '2024-06-01'}), key=admin)
    pc = agent(o)
    procs.append(pc)
    r = wait(o, runs(o)['runs'][0]['id'])
    check('waiting tests obey a shorter period', r['status'] == 'failed', r['error'])
    ask('POST', '/api/access', dict(access, open=False), key=admin)
    check('closed means closed', ask('GET', '/api/runs', key=o)[0] == 403 and ask('GET', '/agent/job', key=o)[0] == 403 and ask('GET', '/api/me')[1]['indexes'] == [])
    check('the admin can still test', ask('GET', '/api/runs', key=admin)[0] == 200)
    pc.wait(30)

    # One internet address cannot take everything
    ask('POST', '/api/access', access, key=admin)
    v = visitor()
    run = ask('POST', '/api/runs', {'key': 'q', 'settings': s}, key=v)[1]['id']
    job = json.loads(ask('GET', '/agent/job', key=v, raw=True)[1])

    def price(ip):
        c = http.client.HTTPConnection('127.0.0.1', PORT, timeout=60)
        c.request('GET', f'/agent/day/{run}/{job["lease"]}/options/2024-03-05/2024-03-07', headers={'Host': f'127.0.0.1:{PORT}', 'Authorization': 'Bearer ' + v, 'X-Forwarded-For': ip})
        r = c.getresponse()
        n = len(r.read())
        c.close()
        return r.status, n

    size = price('5.5.5.5')[1]
    with cf.ThreadPoolExecutor(20) as pool:
        got = [x[0] for x in pool.map(lambda _: price('5.5.5.5'), range(int(2e9 / size) + 20))]
    n = 1 + got.count(200)
    check('an address stops at its daily gigabytes', n == int(2e9 / size) and set(got) == {200, 429}, f'{n * size / 1e9:.2f} of 2 GB')
    check('others go on', price('6.6.6.6')[0] == 200)
    for p in procs:
        p.kill()
        p.wait()
    stored = b''
    for name in os.listdir(tmp):
        if name.startswith('app.duckdb'):
            with open(f'{tmp}/{name}', 'rb') as f:
                stored += f.read()
    check('keys are not stored', b'everyone' in stored and not any(k.encode() in stored for k in (admin, u, o, v, session)))
finally:
    for p in procs:
        p.kill()
        p.wait()
    if failed:
        print(open(tmp + '/server.log').read()[-2000:], open(tmp + '/agent.log').read()[-2000:] if os.path.exists(tmp + '/agent.log') else '')
    shutil.rmtree(tmp, ignore_errors=True)
print(f'{len(failed)} failed' if failed else 'all passed')
sys.exit(bool(failed))
