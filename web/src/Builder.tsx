import { useRef, useState } from 'react'
import { Choice, Many, NumberField, Rule, Select, UnitField } from './fields'
import { LegCard } from './LegCard'
import { fit, newLeg, readSettings, templates } from './start'
import type { Amount, Charges, Index, Lock, Money, Settings } from './types'
import { plural } from './words'

const money = { rupees: '₹', points: 'points' }
const days: [string, string][] = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri'].map((d) => [d, d])
const dtes: [number, string][] = [0, 1, 2, 3, 4].map((d) => [d, String(d)])
const rates: [keyof Charges, string][] = [
  ['stt_sell_percent', 'STT, on sells'],
  ['exchange_percent', 'Exchange fee'],
  ['sebi_percent', 'SEBI fee'],
  ['stamp_buy_percent', 'Stamp duty, on buys'],
  ['gst_percent', 'GST on brokerage and fees'],
]

interface Props {
  settings: Settings
  indexes: Index[]
  onChange: (s: Settings) => void
  /** Replaces everything, as opposed to editing. */
  onOpen: (s: Settings) => void
}

export function Builder({ settings: s, indexes, onChange, onOpen }: Props) {
  const set = (part: Partial<Settings>) => onChange({ ...s, ...part })
  const file = useRef<HTMLInputElement>(null)
  const [problem, setProblem] = useState('')
  // React keeps each leg's own fields only if legs keep their identity when one is removed.
  const [keys, setKeys] = useState<number[]>([])
  const next = useRef(0)
  const legKeys = s.legs.map((_, i) => keys[i] ?? -1 - i)
  const setLegs = (legs: Settings['legs'], k: number[]) => {
    setKeys(k)
    set({ legs })
  }

  const about = indexes.find((i) => i.name === s.index)
  const years: Record<string, string> = {}
  for (let y = Number(about?.first.slice(0, 4)); about && y <= Number(about.last.slice(0, 4)); y++) years[y] = String(y)
  /** Whole years, cut to what the user may test. */
  const period = (from: string, to: string) => ({
    from: about && `${from}-01-01` < about.first ? about.first : `${from}-01-01`,
    to: about && `${to}-12-31` > about.last ? about.last : `${to}-12-31`,
  })
  const overall = s.overall ?? {}
  const setOverall = (part: Settings['overall']) => set({ overall: { ...overall, ...part } })
  const later = s.fill === 'trigger' ? null : s.fill.later
  const charges = Array.isArray(s.charges) ? null : (s.charges ?? {})

  const open = async (f?: File) => {
    const read = f && readSettings(await f.text())
    setProblem(f && !read ? `${f.name} is not a settings file.` : '')
    if (read) onOpen(fit(read, indexes))
  }
  const save = () => {
    const url = URL.createObjectURL(new Blob([JSON.stringify(s, null, 2)], { type: 'application/json' }))
    const a = document.createElement('a')
    a.href = url
    a.download = `${(s.name || 'strategy').replace(/[^\w-]+/g, '_')}.json`
    a.click()
    URL.revokeObjectURL(url)
  }

  return (
    <form onSubmit={(e) => e.preventDefault()}>
      <section className="block">
        <div className="top">
          <label className="field grow">
            <span>Strategy name</span>
            <input type="text" value={s.name ?? ''} maxLength={100} onChange={(e) => set({ name: e.target.value })} />
          </label>
          <label className="field">
            <span>Start from an example</span>
            <select
              value=""
              onChange={(e) => {
                const t = templates[Number(e.target.value)]
                // Dates, charges and lot size are the user's own and stay.
                onOpen({ ...t, index: s.index, from: s.from, to: s.to, lot_size: s.lot_size, charges: s.charges, fill: s.fill })
              }}
            >
              <option value="" disabled>Choose…</option>
              {templates.map((t, i) => <option key={t.name} value={i}>{t.name}</option>)}
            </select>
          </label>
          <div className="files">
            <button type="button" onClick={() => file.current?.click()}>Open file</button>
            <button type="button" onClick={save}>Save file</button>
            <input ref={file} type="file" accept=".json" hidden onChange={(e) => { void open(e.target.files?.[0]); e.target.value = '' }} />
          </div>
        </div>
        {problem && <p className="bad" role="alert">{problem}</p>}
      </section>

      <section className="block">
        <h2>When to trade</h2>
        <div className="row">
          <Select label="Index" value={s.index} options={Object.fromEntries(indexes.map((i) => [i.name, i.name]))} onChange={(index) => onChange(fit({ ...s, index }, indexes))} />
          <Select label="From year" value={s.from.slice(0, 4)} options={years} onChange={(y) => set(period(y, s.to.slice(0, 4) < y ? y : s.to.slice(0, 4)))} />
          <Select label="To year" value={s.to.slice(0, 4)} options={years} onChange={(y) => set(period(s.from.slice(0, 4) > y ? y : s.from.slice(0, 4), y))} />
          <label className="field"><span>First day</span><input type="date" value={s.from} min={about?.first} max={about?.last} onChange={(e) => e.target.value && set({ from: e.target.value })} /></label>
          <label className="field"><span>Last day</span><input type="date" value={s.to} min={about?.first} max={about?.last} onChange={(e) => e.target.value && set({ to: e.target.value })} /></label>
          <label className="field"><span>Entry time</span><input type="time" step={1} value={s.entry} onChange={(e) => e.target.value && set({ entry: e.target.value })} /></label>
          <label className="field"><span>Exit time</span><input type="time" step={1} value={s.exit} onChange={(e) => e.target.value && set({ exit: e.target.value })} /></label>
        </div>
        {about && <p className="hint">You can test {about.name} from {about.first} to {about.last}.</p>}
        <div className="row">
          <Many label="Trading days to expiry (DTE)" all="All" value={s.dte ?? []} options={dtes} onChange={(dte) => set({ dte })} />
          <Many label="Weekdays" all="All" value={s.weekdays ?? []} options={days} onChange={(weekdays) => set({ weekdays })} />
        </div>
        <p className="hint">DTE 0 is the actual expiry day. Holidays and weekends are not counted.</p>
      </section>

      <section className="block">
        <h2>Legs</h2>
        {s.legs.map((leg, i) => (
          <LegCard
            key={legKeys[i]}
            number={i + 1}
            leg={leg}
            onChange={(l) => set({ legs: s.legs.with(i, l) })}
            onCopy={() => setLegs(s.legs.toSpliced(i + 1, 0, structuredClone(leg)), legKeys.toSpliced(i + 1, 0, ++next.current))}
            onRemove={s.legs.length > 1 ? () => setLegs(s.legs.toSpliced(i, 1), legKeys.toSpliced(i, 1)) : undefined}
          />
        ))}
        <button type="button" disabled={s.legs.length >= 20} onClick={() => setLegs([...s.legs, newLeg], [...legKeys, ++next.current])}>Add a leg</button>
      </section>

      <section className="block">
        <h2>Whole strategy</h2>
        <p className="hint">These rules use the combined profit of all legs before charges, and end the day when they are met.</p>
        <div className="rules three">
          <Rule<Money> title="Stop at a loss of" hint="None" value={overall.stop} start={{ points: 40 }} onChange={(stop) => setOverall({ stop })}>
            {(v) => <UnitField label="Overall loss" hideLabel value={v} units={money} onChange={(stop) => setOverall({ stop })} />}
          </Rule>
          <Rule<Money> title="Stop at a profit of" hint="None" value={overall.target} start={{ points: 80 }} onChange={(target) => setOverall({ target })}>
            {(v) => <UnitField label="Overall profit" hideLabel value={v} units={money} onChange={(target) => setOverall({ target })} />}
          </Rule>
          <Rule<Lock> title="Lock profit" hint="Protects part of a gain" value={overall.lock} start={{ at: { points: 40 }, keep: { points: 20 } }} onChange={(lock) => setOverall({ lock })}>
            {(v) => (
              <>
                <UnitField label="When profit reaches" value={v.at} units={money} onChange={(at) => setOverall({ lock: { ...v, at } })} />
                <UnitField label="Keep at least" min={-1e9} value={v.keep} units={money} onChange={(keep) => setOverall({ lock: { ...v, keep } })} />
                <label className="check">
                  <input
                    type="checkbox"
                    checked={!!v.trail}
                    onChange={(e) => setOverall({ lock: { ...v, trail: e.target.checked ? { every: { points: 10 }, step: { points: 5 } } : null } })}
                  />
                  Raise it as profit grows
                </label>
                {v.trail && (
                  <>
                    <UnitField label="For every further" value={v.trail.every} units={money} onChange={(every) => setOverall({ lock: { ...v, trail: { ...v.trail!, every } } })} />
                    <UnitField label="Keep more by" value={v.trail.step} units={money} onChange={(step) => setOverall({ lock: { ...v, trail: { ...v.trail!, step } } })} />
                  </>
                )}
              </>
            )}
          </Rule>
        </div>
      </section>

      <section className="block">
        <h2>Fills, lot size and charges</h2>
        <div className="row">
          <Choice
            label="Orders fill"
            value={later ? 'later' : 'trigger'}
            options={{ later: 'After a delay', trigger: 'At the trigger price' }}
            onChange={(v) => set({ fill: v === 'trigger' ? 'trigger' : { later: { delay: 1, slippage: { points: 0.5 } } } })}
          />
          {later && (
            <>
              <NumberField label="Delay" unit="s" value={later.delay} min={0} max={3600} onChange={(delay) => set({ fill: { later: { ...later, delay } } })} />
              <UnitField<Amount> label="Slippage per order" value={later.slippage} units={{ points: '₹', percent: '%' }} onChange={(slippage) => set({ fill: { later: { ...later, slippage } } })} />
            </>
          )}
        </div>
        <div className="row">
          {Array.isArray(s.lot_size) ? (
            <Fixed what="Lot size" count={s.lot_size.length} onReset={() => set({ lot_size: 1 })} />
          ) : (
            <NumberField label="Lot size" value={s.lot_size ?? 1} min={1} max={100000} onChange={(lot_size) => set({ lot_size })} />
          )}
          {charges ? (
            <>
              <NumberField label="Brokerage per order" unit="₹" step={0.01} min={0} value={charges.brokerage_per_order ?? 0} onChange={(v) => set({ charges: { ...charges, brokerage_per_order: v } })} />
              {rates.map(([k, label]) => (
                <NumberField key={k} label={label} unit="%" step={0.0001} min={0} max={100} value={charges[k] ?? 0} onChange={(v) => set({ charges: { ...charges, [k]: v } })} />
              ))}
            </>
          ) : (
            <Fixed what="Charges" count={(s.charges as unknown[]).length} onReset={() => set({ charges: {} })} />
          )}
        </div>
        <p className="hint">Enter your own broker's rates. With a lot size of 1 and no charges, results are in index points.</p>
      </section>

      <section className="block">
        <h2>Missing prices</h2>
        <div className="row">
          <Choice label="If a leg has no price at entry" value={s.missing_leg ?? 'skip_day'} options={{ skip_day: 'Skip the day', trade_others: 'Trade the other legs' }} onChange={(missing_leg) => set({ missing_leg })} />
          <Choice label="If a day has no index prices" value={s.missing_index ?? 'from_options'} options={{ from_options: 'Work it out from options', skip_day: 'Skip the day' }} onChange={(missing_index) => set({ missing_index })} />
        </div>
      </section>
    </form>
  )
}

/** Values that change by date come from a file and are kept as they are. */
function Fixed({ what, count, onReset }: { what: string; count: number; onReset: () => void }) {
  return (
    <div className="field">
      <span>{what}</span>
      <p className="fixed">Changes by date, {plural(count, 'entry').replace('entrys', 'entries')} from your file <button type="button" className="quiet" onClick={onReset}>Use one value</button></p>
    </div>
  )
}
