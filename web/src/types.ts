// The settings file of the engine (crates/bt-strategy/src/settings.rs). The server checks everything.

export type Amount = { percent: number } | { points: number }
export type Money = { rupees: number } | { points: number }
export type Strike =
  | 'atm'
  | { otm: number }
  | { premium: number }
  | { premium_at_least: number }
  | { premium_at_most: number }
  | { delta: number }
export type After = 'stop' | 'target'

export interface Leg {
  action: 'buy' | 'sell'
  type: 'CE' | 'PE'
  lots?: number
  expiry?: 'nearest' | 'next' | 'monthly' | 'next_monthly'
  strike: Strike
  stop?: Amount | null
  target?: Amount | null
  trail?: { every: Amount; step: Amount } | null
  reentry?: { times: number; after?: After[]; strike?: 'new' | 'same'; wait?: number } | null
}

export interface Lock {
  at: Money
  keep: Money
  trail?: { every: Money; step: Money } | null
}

export interface Charges {
  brokerage_per_order?: number
  brokerage_percent?: number | null
  stt_sell_percent?: number
  exchange_percent?: number
  sebi_percent?: number
  stamp_buy_percent?: number
  gst_percent?: number
}

export type Dated<T> = T | { from: string; value: T }[]

export interface Settings {
  name?: string
  index: string
  from: string
  to: string
  dte?: number[]
  weekdays?: string[]
  entry: string
  exit: string
  legs: Leg[]
  overall?: { stop?: Money | null; target?: Money | null; lock?: Lock | null }
  fill: 'trigger' | { later: { delay: number; slippage: Amount } }
  lot_size?: Dated<number>
  charges?: Dated<Charges>
  missing_leg?: 'skip_day' | 'trade_others'
  missing_index?: 'from_options' | 'skip_day'
}

export interface Index {
  name: string
  first: string
  last: string
}

/** Money is in paise. */
export interface Totals {
  days: number
  trades: number
  gross: number
  charges: number
  net: number
  win_percent: number
  drawdown: number
  skipped: Record<string, number>
}

/** What visitors may test. */
export interface Access {
  open: boolean
  indexes: string[]
  from: string
  to: string
  /** Every index there is. */
  all: string[]
}

export interface Me {
  admin: boolean
  /** Only what can be tested. */
  indexes: Index[]
}

export interface Run {
  id: number
  name: string
  status: 'waiting' | 'running' | 'done' | 'failed' | 'stopped'
  error: string | null
  totals: Totals | null
  seconds: number | null
  settings: Settings
  done: number
  all: number
}
