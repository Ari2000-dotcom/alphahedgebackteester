import type { Run, Settings } from './types'
import { paise, plural, whole } from './words'

const label = { waiting: 'Waiting', running: 'Running', done: 'Finished', failed: 'Failed', stopped: 'Stopped' }
const when = new Intl.DateTimeFormat('en-IN', { day: 'numeric', month: 'short', hour: '2-digit', minute: '2-digit' })

export function Runs({ runs, onStop, onOpen }: { runs: Run[]; onStop: (id: number) => void; onOpen: (s: Settings) => void }) {
  if (!runs.length) return <p className="hint">Your backtests will appear here.</p>
  return (
    <ul className="runs">
      {runs.map((r) => {
        const skipped = Object.entries(r.totals?.skipped ?? {})
        return (
          <li key={r.id} data-status={r.status}>
            <header>
              <h3>{r.name || 'Unnamed strategy'}</h3>
              <span className="status">{label[r.status]}</span>
            </header>
            <p className="hint">{r.settings.index}, {r.settings.from} to {r.settings.to}. {when.format(r.id)}</p>
            {r.status === 'running' && (
              <>
                <progress value={r.done} max={r.all || 1} aria-label="Days finished" />
                <p>{r.all ? `${whole.format(r.done)} of ${plural(r.all, 'day')}` : 'Getting ready…'}. Keep this page open.</p>
              </>
            )}
            {r.status === 'waiting' && <p>Starting…</p>}
            {r.error && <p className="bad">{r.error}</p>}
            {r.totals && (
              <>
                <dl>
                  <div><dt>Net profit</dt><dd data-sign={Math.sign(r.totals.net)}>{paise(r.totals.net)}</dd></div>
                  <div><dt>Charges</dt><dd>{paise(r.totals.charges)}</dd></div>
                  <div><dt>Largest drawdown</dt><dd>{paise(r.totals.drawdown)}</dd></div>
                  <div><dt>Winning days</dt><dd>{r.totals.win_percent.toFixed(1)}%</dd></div>
                </dl>
                <p className="hint">
                  {plural(r.totals.trades, 'trade')} on {plural(r.totals.days, 'day')} in {(r.seconds ?? 0).toFixed(1)} s on your PC.
                  {skipped.map(([why, n]) => ` ${plural(n, 'day')} skipped: ${why}.`)}
                </p>
              </>
            )}
            <div className="files">
              {r.status === 'done' && (
                <>
                  <a href={`/api/runs/${r.id}/trades.csv`} download>Trades (CSV)</a>
                  <a href={`/api/runs/${r.id}/days.csv`} download>Days (CSV)</a>
                </>
              )}
              {(r.status === 'waiting' || r.status === 'running') && <button type="button" onClick={() => onStop(r.id)}>Stop</button>}
              <button type="button" onClick={() => onOpen(r.settings)}>Edit this strategy</button>
            </div>
          </li>
        )
      })}
    </ul>
  )
}
