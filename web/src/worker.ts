// One of several copies, each on its own processor core. It fetches the days it is given, replays them in the Rust engine,
// and keeps them compressed in memory for other backtests. Nothing is ever written to disk.
//
// Any number of backtests run side by side: the days of all of them are taken in turn.
import wasmUrl from './engine.wasm?url'

export type ToWorker =
  | { id: number; open: string; data: string; address: string; share: [number, number]; room: number }
  | { id: number; stop: true }
/** Each message names its backtest: some of a stopped one may still arrive later. */
export type FromWorker = { id: number } & (
  | { all: number }
  | { rows: { trades: unknown[]; days: { date: string }[] } }
  | { finished: true }
  /** `broken` means that the engine itself crashed, and this worker cannot go on. */
  | { error: string; broken: boolean }
)

interface Engine {
  memory: WebAssembly.Memory
  take(len: number): number
  answer_at(): number
  answer_len(): number
  open(id: number): void
  put(id: number): void
  day(id: number, i: number): void
  close(id: number): void
}

interface Job {
  id: number
  /** What the engine calls it. */
  no: number
  index: string
  address: string
  room: number
  days: number[]
  /** Days being worked on now. */
  busy: number
  stop: AbortController
}

const engine = WebAssembly.instantiateStreaming(fetch(wasmUrl), {}).then((w) => w.instance.exports as unknown as Engine)
const jobs = new Map<number, Job>()
let count = 0

// Prices, by index, kind, date and expiry.
const kept = new Map<string, Uint8Array>()
const coming = new Map<string, Promise<Uint8Array>>()
let [keptBytes, keptData] = [0, '']

const send = (m: FromWorker) => postMessage(m)
const text = new TextEncoder()

function give(e: Engine, ...parts: Uint8Array[]) {
  let at = e.take(parts.reduce((n, p) => n + p.length, 0))
  for (const p of parts) {
    new Uint8Array(e.memory.buffer).set(p, at)
    at += p.length
  }
}

function answer(e: Engine) {
  const a = JSON.parse(new TextDecoder().decode(new Uint8Array(e.memory.buffer, e.answer_at(), e.answer_len())))
  if (a.error) throw new Error(a.error)
  return a
}

/** Lets a waiting message in, such as one to stop. Unlike a timer it takes no time. */
const pause = () => new Promise<void>((go) => {
  const c = new MessageChannel()
  c.port1.onmessage = () => {
    c.port1.close()
    go()
  }
  c.port2.postMessage(0)
})

async function download(url: string, signal: AbortSignal): Promise<Uint8Array> {
  for (const wait of [1, 3, 8, 0]) {
    let why = 'the connection was lost'
    try {
      const r = await fetch(url, { signal, cache: 'no-store' })
      if (r.ok) return new Uint8Array(await r.arrayBuffer())
      why = (await r.json().catch(() => null))?.error ?? `error ${r.status}`
      if (r.status < 500) throw new Error(why)
    } catch (e) {
      if (signal.aborted || !(e instanceof TypeError)) throw e
    }
    if (!wait) throw new Error(`cannot get prices: ${why}`)
    await new Promise((go) => setTimeout(go, wait * 1000))
  }
  throw new Error('cannot get prices')
}

function keep(job: Job, label: string, day: Uint8Array) {
  if (kept.has(label)) return
  if (keptBytes + day.length > job.room) {
    // Days of this index stay: they would only push each other out.
    for (const [other, d] of kept) {
      if (keptBytes + day.length <= job.room) break
      if (!other.startsWith(job.index + '/') && kept.delete(other)) keptBytes -= d.length
    }
  }
  if (keptBytes + day.length <= job.room) {
    kept.set(label, day)
    keptBytes += day.length
  }
}

/** From memory, or from a download that another backtest has already begun, or from the server. */
async function prices(job: Job, name: string): Promise<Uint8Array> {
  const label = `${job.index}/${name}`
  const other = coming.get(label)
  if (other) {
    try {
      return await other
    } catch {
      // The other backtest was stopped or failed. This one asks for itself.
    }
  }
  const old = kept.get(label)
  if (old) return old
  const mine = download(`${job.address}/${name}`, job.stop.signal)
  coming.set(label, mine)
  try {
    const day = await mine
    keep(job, label, day)
    return day
  } finally {
    if (coming.get(label) === mine) coming.delete(label)
  }
}

function end(e: Engine, job: Job) {
  job.stop.abort()
  jobs.delete(job.id)
  e.close(job.no)
}

async function replay(e: Engine, job: Job, i: number) {
  for (;;) {
    e.day(job.no, i)
    const a = answer(e)
    if (!a.need) return send({ id: job.id, rows: a })
    const got = await Promise.all((a.need as string[]).map(async (name) => [name, await prices(job, name)] as const))
    if (!jobs.has(job.id)) return
    for (const [name, day] of got) {
      give(e, text.encode(name + '\n'), day)
      e.put(job.no)
      answer(e)
    }
  }
}

function fail(e: Engine, job: Job, why: unknown) {
  if (!jobs.has(job.id)) return
  const broken = why instanceof WebAssembly.RuntimeError
  if (!broken) end(e, job)
  send({ id: job.id, error: broken ? 'the engine stopped unexpectedly' : why instanceof Error ? why.message : String(why), broken })
}

/** The backtest whose turn it is: the first with a day left. It then goes to the back of the line. */
function next(): Job | undefined {
  for (const job of jobs.values()) {
    if (job.days.length) {
      jobs.delete(job.id)
      jobs.set(job.id, job)
      return job
    }
  }
}

let loops = 0
async function loop(e: Engine) {
  loops++
  for (let job = next(); job; job = next()) {
    job.busy++
    try {
      await replay(e, job, job.days.shift()!)
    } catch (why) {
      fail(e, job, why)
    }
    job.busy--
    finish(e, job)
    await pause()
  }
  loops--
}

function finish(e: Engine, job: Job) {
  if (jobs.has(job.id) && !job.days.length && !job.busy) {
    end(e, job)
    send({ id: job.id, finished: true })
  }
}

addEventListener('message', async ({ data: m }: MessageEvent<ToWorker>) => {
  const e = await engine
  if ('stop' in m) {
    const job = jobs.get(m.id)
    if (job) end(e, job)
    return
  }
  // Two indexes have the same dates, so the index is part of what a day is kept under.
  const index: string = JSON.parse(m.open).settings.index
  const job: Job = { id: m.id, no: ++count, index, address: m.address, room: m.room, days: [], busy: 0, stop: new AbortController() }
  jobs.set(m.id, job)
  try {
    if (keptData !== m.data) {
      kept.clear()
      ;[keptBytes, keptData] = [0, m.data]
    }
    give(e, text.encode(m.open))
    e.open(job.no)
    const days: string[] = answer(e).days
    if (!m.share[0]) send({ id: m.id, all: days.length })
    // The same dates go to the same copy every time, so that it finds them in its memory.
    job.days = days.map((d, i) => [Date.parse(d) / 864e5, i]).filter(([d]) => d % m.share[1] === m.share[0]).map(([, i]) => i)
  } catch (why) {
    return fail(e, job, why)
  }
  finish(e, job)
  // A few days are on their way while another is being replayed.
  while (loops < 3) void loop(e)
})

// Shows that this PC is still at work. Timers of the page itself nearly stop when another tab is in front.
setInterval(() => postMessage('tick'), 1000)
