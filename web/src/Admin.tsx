import { useCallback, useEffect, useState } from 'react'
import { api, Problem } from './api'
import { Many, Select } from './fields'
import type { Access } from './types'

const YEARS = Array.from({ length: new Date().getFullYear() - 2018 + 1 }, (_, i) => String(2018 + i))
const options = Object.fromEntries(YEARS.map((y) => [y, y]))
const near = (y: string) => (y < YEARS[0] ? YEARS[0] : y > YEARS.at(-1)! ? YEARS.at(-1)! : y)

function Login({ onDone }: { onDone: () => void }) {
  const [key, setKey] = useState('')
  const [problem, setProblem] = useState('')
  return (
    <form
      className="login"
      onSubmit={async (e) => {
        e.preventDefault()
        setProblem('')
        try {
          await api.login(key)
          onDone()
        } catch (x) {
          setProblem((x as Error).message)
        }
      }}
    >
      <label className="field">
        <span>Admin key</span>
        <input type="password" autoComplete="current-password" required value={key} onChange={(e) => setKey(e.target.value)} />
      </label>
      <button className="main">Log in</button>
      {problem && <p className="bad" role="alert">{problem}</p>}
    </form>
  )
}

/** What visitors may test. `onChange` is called when it may have changed for this page too. */
export function Admin({ onChange }: { onChange: () => void }) {
  // undefined: not known yet. null: not logged in.
  const [a, setA] = useState<Access | null>()
  const [note, setNote] = useState('')
  const load = useCallback(async () => {
    try {
      setA(await api.access())
    } catch (e) {
      if (e instanceof Problem && e.status === 403) setA(null)
      else setNote((e as Error).message)
    }
  }, [])
  useEffect(() => void load(), [load])
  const done = () => void load().then(onChange)
  if (a === null) return <Login onDone={done} />
  if (!a) return <p>{note || 'Loading…'}</p>
  const set = (change: Partial<Access>) => {
    setNote('')
    setA({ ...a, ...change })
  }
  return (
    <form
      className="block"
      onSubmit={async (e) => {
        e.preventDefault()
        try {
          await api.setAccess(a)
          setNote('Saved. It applies at once.')
          onChange()
        } catch (x) {
          setNote((x as Error).message)
        }
      }}
    >
      <h2>What visitors can test</h2>
      <p className="hint">Anyone who opens the website can test this without a login. The prices reach their computer, so open only what you want to share.</p>
      <label className="check">
        <input type="checkbox" checked={a.open} onChange={(e) => set({ open: e.target.checked })} />
        <span>The website is open</span>
      </label>
      <div className="row">
        <Many label="Indexes" value={a.indexes} options={a.all.map((i) => [i, i])} onChange={(indexes) => set({ indexes })} />
        <Select label="From year" value={near(a.from.slice(0, 4))} options={options} onChange={(y) => set({ from: `${y}-01-01` })} />
        <Select label="To year" value={near(a.to.slice(0, 4))} options={options} onChange={(y) => set({ to: `${y}-12-31` })} />
      </div>
      <div className="files">
        <button className="main">Save</button>
        <button type="button" onClick={() => void api.logout().then(done, (x) => setNote(x.message))}>Log out</button>
      </div>
      {note && <p role="status">{note}</p>}
    </form>
  )
}
