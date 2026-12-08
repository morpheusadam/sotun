import { describe, expect, it } from 'vitest'
import { failureText, parseDevEvent, startLiveReload, type LiveReloadEnv } from './liveReload'

type Listener = (e: { data: string }) => void

function fakeEnv(status: { ok?: boolean; type?: string; body?: unknown } = {}) {
  const listeners: Record<string, Listener> = {}
  const calls = { reload: 0, shown: [] as (string | null)[], closed: 0, opened: [] as string[] }
  const env: LiveReloadEnv = {
    fetchStatus: async () =>
      new Response(JSON.stringify(status.body ?? { dev: true, last: null }), {
        status: status.ok === false ? 404 : 200,
        headers: { 'content-type': status.type ?? 'application/json' },
      }),
    open: (url) => {
      calls.opened.push(url)
      return {
        addEventListener: (name, fn) => {
          listeners[name] = fn
        },
        close: () => {
          calls.closed++
        },
      }
    },
    reload: () => {
      calls.reload++
    },
    showFailure: (t) => calls.shown.push(t),
    lang: () => 'en',
  }
  return { env, listeners, calls }
}

const failed = (seq: number) =>
  JSON.stringify({
    type: 'failed',
    seq,
    error: {
      code: 'definition.invalid',
      detail: '1 problem',
      errors: [{ path: 'crm/models/deal.yaml', code: 'definition.unknown_type', message: 'no such type', hint: 'use string' }],
    },
  })

describe('parseDevEvent', () => {
  it('reads the three event kinds and ignores everything else', () => {
    expect(parseDevEvent('{"type":"reloaded","seq":3,"changes":[],"warnings":[]}')).toEqual({ type: 'reloaded', seq: 3 })
    expect(parseDevEvent('{"type":"unchanged","seq":4}')).toEqual({ type: 'unchanged', seq: 4 })
    const f = parseDevEvent(failed(5))
    expect(f).toMatchObject({ type: 'failed', seq: 5, summary: '1 problem' })
    expect(parseDevEvent('not json')).toBeNull()
    expect(parseDevEvent('{"type":"other"}')).toBeNull()
    expect(parseDevEvent('42')).toBeNull()
  })
  it('lists each problem with its path, code and hint', () => {
    const f = parseDevEvent(failed(1))
    if (f?.type !== 'failed') throw new Error('expected failed')
    const text = failureText(f, 'en')
    expect(text).toContain('previous definitions are still serving')
    expect(text).toContain('crm/models/deal.yaml  [definition.unknown_type]  no such type (use string)')
    expect(failureText(f, 'fa')).toContain('تعریف')
  })
})

describe('startLiveReload', () => {
  it('stays inert when the server is not a dev server', async () => {
    for (const s of [{ ok: false }, { type: 'text/html' }, { body: { dev: false } }]) {
      const { env, calls } = fakeEnv(s)
      await startLiveReload(env)
      expect(calls.opened).toEqual([])
    }
  })
  it('reloads on a newer reloaded event and not on the replayed one', async () => {
    const { env, listeners, calls } = fakeEnv({ body: { dev: true, last: { seq: 2 } } })
    await startLiveReload(env)
    expect(calls.opened).toEqual(['/__dev/events'])
    listeners.reloaded({ data: '{"type":"reloaded","seq":2}' })
    expect(calls.reload).toBe(0)
    listeners.reloaded({ data: '{"type":"reloaded","seq":3}' })
    expect(calls.reload).toBe(1)
  })
  it('shows a failure banner and clears it on the next unchanged event', async () => {
    const { env, listeners, calls } = fakeEnv()
    const stop = await startLiveReload(env)
    listeners.failed({ data: failed(1) })
    expect(calls.shown[0]).toContain('definition.unknown_type')
    listeners.unchanged({ data: '{"type":"unchanged","seq":2}' })
    expect(calls.shown[1]).toBeNull()
    stop()
    expect(calls.closed).toBe(1)
  })
  it('reloads when the dev server was restarted (a different run id), even for an old event number', async () => {
    const { env, listeners, calls } = fakeEnv({ body: { dev: true, run: 100, last: { seq: 7 } } })
    await startLiveReload(env)
    // Same process: the replayed event changes nothing.
    listeners.unchanged({ data: '{"type":"unchanged","seq":7,"run":100}' })
    expect(calls.reload).toBe(0)
    // Restarted process: numbers start at 1 again, the page is stale.
    listeners.unchanged({ data: '{"type":"unchanged","seq":1,"run":200}' })
    expect(calls.reload).toBe(1)
  })
  it('keeps working against a server that sends no run id', async () => {
    const { env, listeners, calls } = fakeEnv({ body: { dev: true, last: { seq: 1 } } })
    await startLiveReload(env)
    listeners.reloaded({ data: '{"type":"reloaded","seq":2,"run":5}' })
    expect(calls.reload).toBe(1)
  })
})

describe('parseDevEvent run id', () => {
  it('carries the run id when the server sends one', () => {
    expect(parseDevEvent('{"type":"unchanged","seq":4,"run":9}')).toEqual({ type: 'unchanged', seq: 4, run: 9 })
    expect(parseDevEvent('{"type":"unchanged","seq":4,"run":"x"}')).toEqual({ type: 'unchanged', seq: 4 })
  })
})
