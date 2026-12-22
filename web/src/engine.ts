// Runs the backtests of this visitor on their own processor: takes them from the server, spreads their days over the
// workers, and sends back the results. All of them run side by side.
import { api, Problem } from './api'
import type { FromWorker, ToWorker } from './worker'

// One core stays free for the rest of the PC.
const COUNT = Math.min(16, Math.max(1, (navigator.hardwareConcurrency || 4) - 1))
/** Memory for prices, of all workers together: a quarter of what the PC has, at most 1.5 GB. */
const ROOM = Math.min(1.5e9, (((navigator as { deviceMemory?: number }).deviceMemory ?? 4) * 1e9) / 4)

type OnProgress = (id: number, done: number, all: number) => void

interface Active {
  hear: (m: FromWorker) => void
  /** Gives up without a result. The server hands the backtest out again unless it is over. */
  drop: () => void
  beat: () => void
}

let workers: Worker[] = []
const active = new Map<number, Active>()

const tell = (m: ToWorker) => workers.forEach((w) => w.postMessage(m))

function start() {
  let ticks = 0
  workers = Array.from({ length: COUNT }, (_, i) => {
    const w = new Worker(new URL('./worker.ts', import.meta.url), { type: 'module' })
    w.onmessage = ({ data: m }: MessageEvent<FromWorker | 'tick'>) => {
      if (m !== 'tick') return active.get(m.id)?.hear(m)
      // Every second, or less often when there are many.
      if (!i && ++ticks % Math.min(5, Math.ceil(active.size / 10) || 1) === 0) for (const a of active.values()) a.beat()
    }
    w.onerror = () => {
      for (const id of [...active.keys()]) {
        active.get(id)?.hear({ id, error: 'the engine could not run in this browser; try the newest Chrome, Edge or Firefox', broken: true })
      }
    }
    return w
  })
}

/** After a crash. The other backtests begin again a little later, when the server sees that they stopped. */
function restart() {
  for (const w of workers) w.terminate()
  workers = []
  for (const a of [...active.values()]) a.drop()
}

async function work(open: string, onProgress: OnProgress) {
  const { id, lease, data }: { id: number; lease: string; data: string } = JSON.parse(open)
  if (!workers.length) start()
  const began = performance.now()
  const rows: { trades: unknown[]; days: { date: string }[] }[] = []
  let all = 0
  const dropped = Symbol()
  let result: object
  try {
    await new Promise<void>((done, fail) => {
      let left = COUNT
      const drop = () => fail(dropped)
      active.set(id, {
        drop,
        beat: () => {
          // The server may say that this backtest is over. Without any answer, go on: the network may come back.
          api.progress({ id, lease, done: rows.length, all }).catch((e) => {
            if (e instanceof Problem && [401, 403, 409].includes(e.status)) drop()
          })
        },
        hear: (m) => {
          if ('error' in m) {
            fail(new Error(m.error))
            active.delete(id)
            if (m.broken) restart()
          } else if ('all' in m) all = m.all
          else if ('rows' in m) rows.push(m.rows)
          else if (!--left) done()
          onProgress(id, rows.length, all)
        },
      })
      const address = `${location.origin}/agent/day/${id}/${lease}`
      workers.forEach((w, i) => w.postMessage({ id, open, data, address, share: [i, COUNT], room: ROOM / COUNT } satisfies ToWorker))
    })
    rows.sort((a, b) => (a.days[0].date < b.days[0].date ? -1 : 1))
    result = { Ok: { trades: rows.flatMap((r) => r.trades), days: rows.flatMap((r) => r.days) } }
  } catch (e) {
    tell({ id, stop: true })
    if (e === dropped) return
    result = { Err: e instanceof Error ? e.message : String(e) }
  } finally {
    active.delete(id)
  }
  const outcome = { id, lease, seconds: (performance.now() - began) / 1000, result }
  for (const wait of [1, 2, 5, 10, 0]) {
    try {
      return void (await api.result(outcome))
    } catch (e) {
      if (e instanceof Problem && e.status >= 400 && e.status < 500) return
      if (wait) await new Promise((go) => setTimeout(go, wait * 1000))
    }
  }
}

let taking = false

/** Starts everything that is not running yet. Harmless to call at any time. */
export async function runWaiting(onProgress: OnProgress) {
  if (taking) return
  taking = true
  try {
    for (let job = await api.job(); job; job = await api.job()) void work(job, onProgress)
  } catch {
    // No connection. The page tries again when it refreshes its list.
  } finally {
    taking = false
  }
}

export function stopHere(id: number) {
  active.get(id)?.drop()
}
