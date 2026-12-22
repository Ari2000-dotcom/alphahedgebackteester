import type { Access, Me, Run, Settings } from './types'

export class Problem extends Error {
  constructor(
    message: string,
    /** 0 if there was no answer. */
    readonly status: number,
  ) {
    super(message)
  }
}

async function ask(path: string, body?: unknown, signal?: AbortSignal): Promise<Response> {
  let answer: Response
  try {
    answer = await fetch(path, {
      signal,
      ...(body === undefined ? {} : { method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }),
    })
  } catch (e) {
    if (signal?.aborted) throw e
    throw new Problem('The server is not answering. Trying again…', 0)
  }
  if (answer.ok) return answer
  const data = await answer.json().catch(() => null)
  throw new Problem(data?.error ?? `The server answered with error ${answer.status}.`, answer.status)
}

const call = async <T,>(path: string, body?: unknown, signal?: AbortSignal) => (await ask('/api' + path, body, signal)).json() as Promise<T>

export const api = {
  me: () => call<Me>('/me'),
  login: (key: string) => call<object>('/login', { key }),
  logout: () => call<object>('/logout', {}),
  check: (s: Settings, signal: AbortSignal) => call<{ days: number }>('/check', s, signal),
  runs: () => call<{ runs: Run[] }>('/runs'),
  start: (key: string, settings: Settings) => call<{ id: number }>('/runs', { key, settings }),
  stop: (id: number) => call<object>(`/runs/${id}/stop`, {}),
  access: () => call<Access>('/access'),
  setAccess: (a: Access) => call<object>('/access', a),

  // For the engine.
  /** The next backtest as text, or nothing. */
  job: async () => (await ask('/agent/job')).text(),
  progress: (p: object) => ask('/agent/progress', p),
  result: (r: object) => ask('/agent/result', r),
}
