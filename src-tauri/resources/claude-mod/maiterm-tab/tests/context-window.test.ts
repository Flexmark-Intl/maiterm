// `claude plugin test src-tauri/resources/claude-mod/maiterm-tab`. Not shipped: claude_mod.rs
// embeds only the manifest, hooks.json and register.ts.
import { expect, mock, test } from 'claude-code/testing'
import type { On } from 'claude-code'

// A maiTerm tab whose session Claude Code sizes at `window` (undefined: usage can't say).
function tab(on: On, posted: Record<string, unknown>[], window: number | undefined, env: Record<string, string> = {}, version = '2.1.337') {
  mock.env(on, { MAITERM_TAB_ID: 'tab-1', MAITERM_PORT: '1', MAITERM_AUTH: 'x', ...env })
  on('env.set', () => ({ value: undefined }))
  on('session.version', () => ({ value: { version } }))
  on('session.id', () => ({ value: 'session-1' }))
  on('session.model', () => ({ value: 'claude-sonnet-5-5' }))
  on('session.usage', () => {
    if (window === undefined) throw new Error('no session bound')
    return { value: { startedAt: 0, context: { tokens: 30795, window, percent: 3 } } }
  })
  on('http.fetch', (_$, e) => {
    const ok = (status: number) => ({ value: { status, ok: status < 300, headers: {}, text: '' } })
    if (e.url.includes('/hooks?')) {
      posted.push(JSON.parse(String(e.init?.body)))
      return ok(200)
    }
    return ok(204)
  })
  // What runs beneath the mod: the settings hooks, which decide nothing here.
  on('classic.Stop', () => ({}))
}

test('a turn end tells maiTerm the window Claude Code sizes the model at, with the model', async ($, on) => {
  const posted: Record<string, unknown>[] = []
  tab(on, posted, 1_000_000)
  await $.classic.Stop({})
  const stop = posted.find(p => p.hook_event_name === 'Stop')
  expect(stop?.maiterm_context).toEqual({ model: 'claude-sonnet-5-5', window: 1_000_000 })
})

test('a turn end Claude Code can not size is still sent, just without a window', async ($, on) => {
  const posted: Record<string, unknown>[] = []
  tab(on, posted, undefined)
  await $.classic.Stop({})
  const stop = posted.find(p => p.hook_event_name === 'Stop')
  expect(stop).toBeDefined()
  expect(stop?.maiterm_context).toBeUndefined()
})

// Where Claude compacts on its own: the Overlord measures its checkpoint rules against it.
function settings(on: On, value: Record<string, unknown>) {
  on('settings.read', () => ({ value }))
}

test('a turn end says where Claude compacts: the top-level setting', async ($, on) => {
  const posted: Record<string, unknown>[] = []
  tab(on, posted, 1_000_000)
  settings(on, { autoCompactWindow: 1_000_000 })
  await $.classic.Stop({})
  const stop = posted.find(p => p.hook_event_name === 'Stop')
  expect(stop?.maiterm_context).toEqual({ model: 'claude-sonnet-5-5', window: 1_000_000, compact_window: 1_000_000 })
})

test("the model's own entry (where /autocompact saves) wins over the top-level setting", async ($, on) => {
  const posted: Record<string, unknown>[] = []
  tab(on, posted, 1_000_000)
  settings(on, { autoCompactWindow: 1_000_000, modelSettings: { 'claude-sonnet-5-5': { autoCompactWindow: 'auto' } } })
  await $.classic.Stop({})
  const stop = posted.find(p => p.hook_event_name === 'Stop')
  expect((stop?.maiterm_context as Record<string, unknown>)?.compact_window).toBe('auto')
})

test('nothing set is Claude\'s own size', async ($, on) => {
  const posted: Record<string, unknown>[] = []
  tab(on, posted, 1_000_000)
  settings(on, {})
  await $.classic.Stop({})
  expect((posted.at(-1)?.maiterm_context as Record<string, unknown>)?.compact_window).toBe('auto')
})

test('the env var wins over every setting', async ($, on) => {
  const posted: Record<string, unknown>[] = []
  tab(on, posted, 1_000_000, { CLAUDE_CODE_AUTO_COMPACT_WINDOW: '600k' })
  settings(on, { autoCompactWindow: 1_000_000 })
  await $.classic.Stop({})
  expect((posted.at(-1)?.maiterm_context as Record<string, unknown>)?.compact_window).toBe(600_000)
})

test('an older Claude, which compacts an unset window at the model window, reports nothing', async ($, on) => {
  const posted: Record<string, unknown>[] = []
  tab(on, posted, 1_000_000, {}, '2.1.319')
  settings(on, {})
  await $.classic.Stop({})
  expect(posted.at(-1)?.maiterm_context).toEqual({ model: 'claude-sonnet-5-5', window: 1_000_000 })
})
