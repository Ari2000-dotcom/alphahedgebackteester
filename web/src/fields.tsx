import { type ReactNode, useEffect, useId, useState } from 'react'

interface NumberProps {
  label: string
  value: number
  onChange: (n: number) => void
  min?: number
  max?: number
  step?: number
  unit?: string
  hideLabel?: boolean
}

/** Keeps what is being typed. An empty or impossible entry goes back to the last good number. */
export function NumberField({ label, value, onChange, min, max, step = 1, unit, hideLabel }: NumberProps) {
  const [text, setText] = useState(String(value))
  useEffect(() => setText((t) => (t !== '' && Number(t) === value ? t : String(value))), [value])
  const good = (t: string) => {
    const n = Number(t)
    return t.trim() !== '' && Number.isFinite(n) && (min === undefined || n >= min) && (max === undefined || n <= max) && (step !== 1 || Number.isInteger(n))
  }
  return (
    <label className="field">
      <span className={hideLabel ? 'sr' : undefined}>{label}</span>
      <span className="num">
        <input
          type="number"
          inputMode={step === 1 ? 'numeric' : 'decimal'}
          value={text}
          min={min}
          max={max}
          step={step === 1 ? 1 : 'any'}
          aria-invalid={!good(text)}
          onChange={(e) => {
            setText(e.target.value)
            if (good(e.target.value)) onChange(Number(e.target.value))
          }}
          onBlur={() => setText(String(value))}
        />
        {unit && <i>{unit}</i>}
      </span>
    </label>
  )
}

export function Select<T extends string>(p: { label: string; value: T; options: Record<T, string>; onChange: (v: T) => void; hideLabel?: boolean }) {
  return (
    <label className="field">
      <span className={p.hideLabel ? 'sr' : undefined}>{p.label}</span>
      <select value={p.value} onChange={(e) => p.onChange(e.target.value as T)}>
        {(Object.entries(p.options) as [T, string][]).map(([k, text]) => (
          <option key={k} value={k}>{text}</option>
        ))}
      </select>
    </label>
  )
}

/** One of a few choices, all visible. */
export function Choice<T extends string>(p: { label: string; value: T; options: Record<T, string>; onChange: (v: T) => void }) {
  const name = useId()
  return (
    <fieldset className="field choice">
      <legend>{p.label}</legend>
      <div>
        {(Object.entries(p.options) as [T, string][]).map(([k, text]) => (
          <label key={k} data-v={k}>
            <input type="radio" name={name} checked={p.value === k} onChange={() => p.onChange(k)} />
            <span>{text}</span>
          </label>
        ))}
      </div>
    </fieldset>
  )
}

/** Any number of a few choices. With `all`, nothing chosen means all of them. */
export function Many<T extends string | number>(p: { label: string; all?: string; value: T[]; options: [T, string][]; onChange: (v: T[]) => void }) {
  return (
    <fieldset className="field choice">
      <legend>{p.label}</legend>
      <div>
        {p.all && (
          <label>
            <input type="checkbox" checked={!p.value.length} onChange={() => p.onChange([])} />
            <span>{p.all}</span>
          </label>
        )}
        {p.options.map(([k, text]) => (
          <label key={k}>
            <input
              type="checkbox"
              checked={p.value.includes(k)}
              onChange={(e) => p.onChange(p.options.map((o) => o[0]).filter((o) => (o === k ? e.target.checked : p.value.includes(o))))}
            />
            <span>{text}</span>
          </label>
        ))}
      </div>
    </fieldset>
  )
}

/** A number with its unit, such as {"percent": 50} or {"points": 20}. */
export function UnitField<T extends object>(p: { label: string; value: T; units: Record<string, string>; onChange: (v: T) => void; min?: number; hideLabel?: boolean }) {
  const [[unit, number]] = Object.entries(p.value) as [string, number][]
  const set = (u: string, n: number) => p.onChange({ [u]: n } as T)
  return (
    <div className="unit">
      <NumberField label={p.label} value={number} min={p.min ?? 0} step={0.01} onChange={(n) => set(unit, n)} hideLabel={p.hideLabel} />
      <Select label={`Unit for ${p.label.toLowerCase()}`} hideLabel value={unit} options={p.units} onChange={(u) => set(u, number)} />
    </div>
  )
}

/** A rule that can be switched on and off. */
export function Rule<T>(p: { title: string; hint: string; value: T | null | undefined; start: T; onChange: (v: T | null) => void; children: (v: T) => ReactNode }) {
  return (
    <div className="rule" data-on={!!p.value}>
      <label>
        <input type="checkbox" checked={!!p.value} onChange={(e) => p.onChange(e.target.checked ? p.start : null)} />
        <span>{p.title}</span>
      </label>
      {p.value ? <div className="ruleset">{p.children(p.value)}</div> : <small>{p.hint}</small>}
    </div>
  )
}
