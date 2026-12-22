import { NumberField, Choice, Rule, Select, UnitField } from './fields'
import type { After, Amount, Leg, Strike } from './types'
import { expiries } from './words'

const units = { percent: '%', points: 'points' }
const kinds = {
  atm: 'ATM',
  otm: 'Steps from ATM',
  delta: 'Delta near',
  premium: 'Premium near',
  premium_at_least: 'Premium at least',
  premium_at_most: 'Premium at most',
}
type Kind = keyof typeof kinds
const first: Record<Kind, Strike> = {
  atm: 'atm',
  otm: { otm: 2 },
  delta: { delta: 0.25 },
  premium: { premium: 100 },
  premium_at_least: { premium_at_least: 100 },
  premium_at_most: { premium_at_most: 100 },
}

function StrikeField({ value, onChange }: { value: Strike; onChange: (s: Strike) => void }) {
  const kind = (value === 'atm' ? 'atm' : Object.keys(value)[0]) as Kind
  const number = value === 'atm' ? 0 : (Object.values(value)[0] as number)
  const set = (n: number) => onChange({ [kind]: n } as Strike)
  return (
    <>
      <Select label="Strike" value={kind} options={kinds} onChange={(k) => onChange(first[k])} />
      {kind === 'otm' && <NumberField label="Steps (minus is ITM)" value={number} min={-200} max={200} onChange={set} />}
      {kind === 'delta' && <NumberField label="Delta" value={number} min={0.01} max={0.99} step={0.01} onChange={set} />}
      {kind.startsWith('premium') && <NumberField label="Premium" unit="₹" value={number} min={0} step={0.01} onChange={set} />}
    </>
  )
}

interface Props {
  number: number
  leg: Leg
  onChange: (l: Leg) => void
  onCopy: () => void
  onRemove?: () => void
}

export function LegCard({ number, leg, onChange, onCopy, onRemove }: Props) {
  const set = (part: Partial<Leg>) => onChange({ ...leg, ...part })
  const after = leg.reentry?.after ?? ['stop', 'target']
  return (
    <section className="leg" data-action={leg.action} aria-label={`Leg ${number}`}>
      <header>
        <h3>Leg {number}</h3>
        <button type="button" className="quiet" onClick={onCopy}>Copy leg {number}</button>
        {onRemove && <button type="button" className="quiet" onClick={onRemove}>Remove leg {number}</button>}
      </header>
      <div className="row">
        <Choice label="Action" value={leg.action} options={{ sell: 'Sell', buy: 'Buy' }} onChange={(action) => set({ action })} />
        <Choice label="Option" value={leg.type} options={{ CE: 'CE', PE: 'PE' }} onChange={(type) => set({ type })} />
        <NumberField label="Lots" value={leg.lots ?? 1} min={1} max={10000} onChange={(lots) => set({ lots })} />
        <Select
          label="Expiry"
          value={leg.expiry ?? 'nearest'}
          options={Object.fromEntries(Object.entries(expiries).map(([k, v]) => [k, v[0].toUpperCase() + v.slice(1, -7)])) as typeof expiries}
          onChange={(expiry) => set({ expiry })}
        />
        <StrikeField value={leg.strike} onChange={(strike) => set({ strike })} />
      </div>
      <div className="rules">
        <Rule<Amount>
          title="Stop-loss"
          hint="None"
          value={leg.stop}
          start={{ percent: 50 }}
          // A trailing stop cannot exist without a stop.
          onChange={(stop) => set(stop ? { stop } : { stop, trail: null })}
        >
          {(v) => <UnitField label="Stop-loss" hideLabel value={v} units={units} onChange={(stop) => set({ stop })} />}
        </Rule>
        <Rule<Amount> title="Target" hint="None" value={leg.target} start={{ percent: 50 }} onChange={(target) => set({ target })}>
          {(v) => <UnitField label="Target" hideLabel value={v} units={units} onChange={(target) => set({ target })} />}
        </Rule>
        <Rule<NonNullable<Leg['trail']>>
          title="Trailing stop"
          hint="Moves the stop as the leg gains"
          value={leg.trail}
          start={{ every: { percent: 10 }, step: { percent: 5 } }}
          onChange={(trail) => set(trail ? { trail, stop: leg.stop ?? { percent: 50 } } : { trail })}
        >
          {(v) => (
            <>
              <UnitField label="For every gain of" value={v.every} units={units} onChange={(every) => set({ trail: { ...v, every } })} />
              <UnitField label="Move the stop by" value={v.step} units={units} onChange={(step) => set({ trail: { ...v, step } })} />
            </>
          )}
        </Rule>
        <Rule<NonNullable<Leg['reentry']>>
          title="Re-entry"
          hint="Enters again after an exit"
          value={leg.reentry}
          start={{ times: 1 }}
          onChange={(reentry) => set({ reentry })}
        >
          {(v) => (
            <>
              <NumberField label="Times" value={v.times} min={1} max={100} onChange={(times) => set({ reentry: { ...v, times } })} />
              <NumberField label="Wait" unit="s" value={v.wait ?? 1} min={1} max={36000} onChange={(wait) => set({ reentry: { ...v, wait } })} />
              <Select
                label="After"
                value={after.length === 2 ? 'both' : after[0]}
                options={{ both: 'Stop or target', stop: 'Stop only', target: 'Target only' }}
                onChange={(a) => set({ reentry: { ...v, after: a === 'both' ? ['stop', 'target'] : [a as After] } })}
              />
              <Select
                label="Strike"
                value={v.strike ?? 'new'}
                options={{ new: 'Chosen again', same: 'Same as before' }}
                onChange={(strike) => set({ reentry: { ...v, strike } })}
              />
            </>
          )}
        </Rule>
      </div>
    </section>
  )
}
