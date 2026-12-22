import type { Amount, Leg, Money, Settings, Strike } from './types'

const rupee = new Intl.NumberFormat('en-IN', { style: 'currency', currency: 'INR' })
const round = new Intl.NumberFormat('en-IN', { style: 'currency', currency: 'INR', maximumFractionDigits: 0 })
export const paise = (p: number) => rupee.format(p / 100)
export const whole = new Intl.NumberFormat('en-IN')
export const plural = (n: number, one: string) => `${whole.format(n)} ${one}${n === 1 ? '' : 's'}`

export const expiries = { nearest: 'nearest expiry', next: 'next expiry', monthly: 'monthly expiry', next_monthly: 'next monthly expiry' }

const amount = (a: Amount) => ('percent' in a ? `${a.percent}%` : `${a.points} points`)
const money = (m: Money) => ('rupees' in m ? round.format(m.rupees) : `${m.points} points`)

function strike(s: Strike): string {
  if (s === 'atm') return 'ATM'
  if ('otm' in s) return s.otm === 0 ? 'ATM' : s.otm > 0 ? `OTM ${s.otm}` : `ITM ${-s.otm}`
  if ('premium' in s) return `premium near ₹${s.premium}`
  if ('premium_at_least' in s) return `premium ₹${s.premium_at_least} or more`
  if ('premium_at_most' in s) return `premium ₹${s.premium_at_most} or less`
  return `delta ${s.delta}`
}

export function legTitle(l: Leg): string {
  return `${l.action === 'sell' ? 'Sell' : 'Buy'} ${plural(l.lots ?? 1, 'lot')} ${l.type} ${strike(l.strike)}, ${expiries[l.expiry ?? 'nearest']}`
}

export function legRules(l: Leg): string {
  const out = []
  if (l.stop) out.push(`stop ${amount(l.stop)}`)
  if (l.target) out.push(`target ${amount(l.target)}`)
  if (l.trail) out.push(`stop moves ${amount(l.trail.step)} for every ${amount(l.trail.every)} gained`)
  if (l.reentry) out.push(`up to ${l.reentry.times === 1 ? '1 re-entry' : `${l.reentry.times} re-entries`}`)
  return out.length ? out.join(', ') : 'held until the exit time'
}

export function overallRules(o: Settings['overall']): string | null {
  const out = []
  if (o?.stop) out.push(`stop at a loss of ${money(o.stop)}`)
  if (o?.target) out.push(`stop at a profit of ${money(o.target)}`)
  if (o?.lock) out.push(`after ${money(o.lock.at)} profit, keep at least ${money(o.lock.keep)}`)
  return out.length ? out.join('; ') : null
}

/** What makes the result look better than real trading would. */
export function warnings(s: Settings): string[] {
  const out = []
  const slip = s.fill === 'trigger' ? 0 : Object.values(s.fill.later.slippage)[0]
  if (s.fill === 'trigger') out.push('Orders fill at the exact price that triggered them, which real orders cannot do.')
  else if (!slip) out.push('Slippage is zero.')
  const rates = Array.isArray(s.charges) ? s.charges.map((c) => c.value) : [s.charges ?? {}]
  if (rates.every((c) => Object.values(c).every((v) => !v))) out.push('Charges are zero.')
  return out
}
