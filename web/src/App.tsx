import { useCallback, useEffect, useRef, useState } from 'react'
import { api } from './api'
import { Admin } from './Admin'
import { Builder } from './Builder'
import { runWaiting, stopHere } from './engine'
import { Runs } from './Runs'
import { fit, loadDraft, saveDraft } from './start'
import type { Me, Run, Settings } from './types'
import { legRules, legTitle, overallRules, plural, warnings } from './words'

type Check = { state: 'busy' } | { state: 'good'; days: number } | { state: 'bad'; why: string }
const text = (e: unknown) => (e instanceof Error ? e.message : String(e))

/** The page is in the address, so Back and bookmarks work. */
function usePage() {
  const read = () => (['#runs', '#admin'].includes(location.hash) ? location.hash.slice(1) : 'strategy')
  const [page, setPage] = useState(read)
  useEffect(() => {
    const on = () => {
      setPage(read())
      scrollTo(0, 0)
    }
    addEventListener('hashchange', on)
    return () => removeEventListener('hashchange', on)
  }, [])
  return page
}

export function App() {
  const [me, setMe] = useState<Me>()
  const [problem, setProblem] = useState('')
  const load = useCallback(async () => {
    try {
      setMe(await api.me())
      setProblem('')
    } catch (e) {
      setProblem(text(e))
      setTimeout(load, 2000)
    }
  }, [])
  useEffect(() => void load(), [load])
  // What can be tested may change with the admin's login, so the page then starts afresh.
  if (me) return <Site key={JSON.stringify(me)} me={me} reload={load} />
  return (
    <>
      <header className="bar"><strong>Options backtester</strong></header>
      {problem && <p className="offline" role="alert">{problem}</p>}
    </>
  )
}

function Site({ me, reload }: { me: Me; reload: () => void }) {
  const page = usePage()
  const indexes = me.indexes
  const [settings, setSettings] = useState(() => fit(loadDraft(), indexes))
  // Changes when other settings are opened, so that every field starts afresh.
  const [opened, setOpened] = useState(0)
  const [runs, setRuns] = useState<Run[]>([])
  // Of those running on this page, fresher than what the server knows.
  const [progress, setProgress] = useState<Record<number, { done: number; all: number }>>({})
  const [check, setCheck] = useState<Check>({ state: 'busy' })
  const [problem, setProblem] = useState('')
  const [offline, setOffline] = useState('')
  const [starting, setStarting] = useState(false)
  const key = useRef(crypto.randomUUID())

  const refresh = useCallback(async () => {
    try {
      const { runs } = await api.runs()
      setRuns(runs)
      setOffline('')
      // Also picks up a backtest that was cut short when the page was closed.
      if (runs.some((r) => r.status === 'waiting')) {
        void runWaiting((id, done, all) => setProgress((p) => ({ ...p, [id]: { done, all } })))
      }
    } catch (e) {
      setOffline(text(e))
    }
  }, [])
  const active = runs.some((r) => r.status === 'waiting' || r.status === 'running')
  useEffect(() => {
    void refresh()
    const t = setInterval(refresh, active ? 500 : 4000)
    return () => clearInterval(t)
  }, [refresh, active])

  useEffect(() => {
    saveDraft(settings)
    setCheck({ state: 'busy' })
    const stop = new AbortController()
    const t = setTimeout(async () => {
      try {
        setCheck({ state: 'good', days: (await api.check(settings, stop.signal)).days })
      } catch (e) {
        if (!stop.signal.aborted) setCheck({ state: 'bad', why: text(e) })
      }
    }, 250)
    return () => {
      clearTimeout(t)
      stop.abort()
    }
  }, [settings, offline])

  const open = (s: Settings) => {
    setSettings(s)
    setOpened((n) => n + 1)
  }
  const run = async () => {
    setStarting(true)
    setProblem('')
    try {
      // The key stays the same until the server has answered, so a retry cannot start a second run.
      await api.start(key.current, settings)
      key.current = crypto.randomUUID()
      await refresh()
      location.hash = 'runs'
    } catch (e) {
      setProblem(text(e))
    } finally {
      setStarting(false)
    }
  }

  const whole = overallRules(settings.overall)
  const warn = warnings(settings)
  return (
    <>
      <header className="bar">
        <strong>Options backtester</strong>
        <nav aria-label="Pages">
          <a href="#strategy" aria-current={page === 'strategy' ? 'page' : undefined}>Strategy</a>
          <a href="#runs" aria-current={page === 'runs' ? 'page' : undefined}>Backtests</a>
          {(me.admin || page === 'admin') && <a href="#admin" aria-current={page === 'admin' ? 'page' : undefined}>Admin</a>}
        </nav>
      </header>
      {offline && <p className="offline" role="alert">{offline}</p>}
      {page === 'admin' ? (
        <main className="narrow">
          <h1>Admin</h1>
          <Admin onChange={reload} />
        </main>
      ) : !indexes.length ? (
        <main className="narrow">
          <h1>Closed</h1>
          <p>Backtesting is not open at the moment. Please come back later.</p>
        </main>
      ) : page === 'runs' ? (
        <main className="narrow">
          <h1>Backtests</h1>
          <Runs
            runs={runs.map((r) => (r.status === 'running' ? { ...r, ...progress[r.id] } : r))}
            onStop={(id) => {
              stopHere(id)
              void api.stop(id).catch(() => {}).then(refresh)
            }}
            onOpen={(s) => {
              open(fit(s, indexes))
              location.hash = 'strategy'
            }}
          />
        </main>
      ) : (
        <main className="split">
          <div>
            <h1>Strategy</h1>
            <Builder key={opened} settings={settings} indexes={indexes} onChange={setSettings} onOpen={open} />
          </div>
          <aside aria-label="Summary">
            <h2>What will be tested</h2>
            <p>{settings.index}, {settings.entry} to {settings.exit}</p>
            <ol>
              {settings.legs.map((l, i) => (
                <li key={i} data-action={l.action}><b>{legTitle(l)}</b><br />{legRules(l)}</li>
              ))}
            </ol>
            {whole && <p>Whole strategy: {whole}.</p>}
            {warn.length > 0 && <p className="warn">{warn.join(' ')} Real results will be worse.</p>}
            <p className={check.state === 'bad' ? 'bad' : 'days'} role="status">
              {check.state === 'good' ? `${plural(check.days, 'trading day')} to test` : check.state === 'bad' ? check.why : 'Checking…'}
            </p>
            <button type="button" className="main" disabled={check.state !== 'good' || starting} onClick={run}>
              {starting ? 'Starting…' : 'Run backtest'}
            </button>
            <p className="hint">Runs in this page, on your own computer. Prices are not saved on it.</p>
            {problem && <p className="bad" role="alert">{problem}</p>}
          </aside>
        </main>
      )}
    </>
  )
}
