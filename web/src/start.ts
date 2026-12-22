import type { Index, Leg, Settings } from './types'

const base: Omit<Settings, 'legs'> = {
  name: 'Short straddle',
  index: 'NIFTY',
  from: '2024-01-01',
  to: '2026-12-31',
  entry: '09:30',
  exit: '15:15',
  fill: { later: { delay: 1, slippage: { points: 0.5 } } },
  lot_size: 1,
}
export const newLeg: Leg = { action: 'sell', type: 'CE', strike: 'atm', stop: { percent: 50 } }
const both = (leg: Omit<Leg, 'type'>): Leg[] => [
  { ...leg, type: 'CE' },
  { ...leg, type: 'PE' },
]

export const templates: Settings[] = [
  { ...base, legs: both({ action: 'sell', strike: 'atm', stop: { percent: 50 } }) },
  { ...base, name: 'Short strangle by delta', legs: both({ action: 'sell', strike: { delta: 0.25 }, stop: { percent: 50 } }) },
  {
    ...base,
    name: 'Iron condor on expiry day',
    dte: [0],
    legs: [...both({ action: 'sell', strike: { otm: 3 } }), ...both({ action: 'buy', strike: { otm: 7 } })],
    overall: { stop: { points: 40 } },
  },
  { ...base, name: 'Long straddle', legs: both({ action: 'buy', strike: 'atm', stop: { percent: 30 }, target: { percent: 60 } }) },
]

const DRAFT = 'draft'
const looksRight = (s: unknown): s is Settings =>
  typeof s === 'object' && s !== null && Array.isArray((s as Settings).legs) && typeof (s as Settings).index === 'string' && !!(s as Settings).fill

export function readSettings(text: string): Settings | null {
  try {
    const s: unknown = JSON.parse(text)
    return looksRight(s) ? s : null
  } catch {
    return null
  }
}

/** Moves settings into what the user may test: another index if needed, and dates inside the period. */
export function fit(s: Settings, indexes: Index[]): Settings {
  const about = indexes.find((i) => i.name === s.index) ?? indexes[0]
  if (!about) return s
  const inside = (d: string) => (d < about.first ? about.first : d > about.last ? about.last : d)
  // A period completely outside becomes the whole allowed one.
  const outside = s.to < about.first || s.from > about.last
  const next = { ...s, index: about.name, from: outside ? about.first : inside(s.from), to: outside ? about.last : inside(s.to) }
  return next.index === s.index && next.from === s.from && next.to === s.to ? s : next
}

export const loadDraft = () => readSettings(localStorage.getItem(DRAFT) ?? '') ?? templates[0]
export const saveDraft = (s: Settings) => localStorage.setItem(DRAFT, JSON.stringify(s))
