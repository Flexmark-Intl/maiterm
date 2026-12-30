// `claude plugin test src-tauri/resources/claude-mod/maiterm-tab`. Not shipped (see session-send.test.ts).
import { expect, mock, test } from 'claude-code/testing'
import type { On } from 'claude-code'

const ALL = ['Bash', 'mcp__maiterm__listTasks', 'mcp__maiterm__openFile', 'mcp__linear__search']

// A maiTerm tab whose link can be cut: every fetch fails while `up` is false. `tools` is what the
// session has. The reconnect command doesn't change it, as Claude lists the tools only some time
// after the command has returned. `refuse` is Claude after an Esc; `hold`, a turn that is running. `byName` is
// a server connected without its tools: only a reconnect that names it brings them back. `hangs` is
// one whose reconnect ends when the test calls `giveUp`, and fails.
// `relist` is what the next poll is told to list again. The default tab's own delay (`spreadOf`)
// is 0 ms.
function inMaitermTab(on: On, tab = 'tab-11338') {
  const s = {
    up: true, polls: 0, tools: ALL, refuse: false, hold: undefined as Promise<void> | undefined,
    byName: false, hangs: '', giveUp: () => {}, ran: [] as string[], reports: [] as string[],
    relist: undefined as unknown,
  }
  mock.env(on, { MAITERM_TAB_ID: tab, MAITERM_PORT: '1', MAITERM_AUTH: 'x' })
  const clock = mock.clock(on)
  on('env.set', () => ({ value: undefined }))
  on('session.version', () => ({ value: { version: '2.1.354' } }))
  on('session.id', () => ({ value: 'session-1' }))
  on('session.start', () => ({ cwd: '/tmp' }) as never)
  on('classic.Stop', () => ({}) as never)
  on('tool.list', () => ({ value: s.tools.map(name => ({ name })) }) as never)
  on('command.run', async (_$, e) => {
    s.ran.push(`${e.command} ${e.args}`)
    if (s.refuse) throw new Error('the session was stopped and nobody has sent input since')
    await s.hold
    const named = /^reconnect (.+)$/.exec(String(e.args))?.[1]
    if (s.hangs && named === s.hangs) await new Promise<void>(done => { s.giveUp = done })
    else if (s.byName) s.tools = [...s.tools, ...ALL.filter(t => t.startsWith(`mcp__${named}__`))]
    return { text: '' } as never
  })
  on('http.fetch', (_$, e) => {
    if (!s.up) throw new Error('ECONNREFUSED')
    const url = String(e.url)
    const reply = (status: number, text = '') => ({ value: { status, text, headers: {}, ok: status < 300 } }) as never
    const report = /\/hooks\/mcp-reconnect\?.*(were=.*)/.exec(url)
    if (report) s.reports.push(decodeURIComponent(report[1] ?? ''))
    if (url.includes('/hooks/inbox') && s.relist) {
      const text = JSON.stringify({ relist: s.relist })
      s.relist = undefined
      return reply(200, text)
    }
    if (url.includes('/hooks/inbox')) s.polls++
    // Not a parked poll: answered 503 the loop waits 5 s, so the mocked clock doesn't spin on it.
    return reply(url.includes('/hooks/inbox') && s.polls % 2 === 0 ? 503 : 204)
  })
  return { s, clock }
}

const start = { source: 'startup', isInteractive: true, cwd: '/tmp' } as never
const stop = {} as never

type Clock = { advance(ms: number): Promise<void> }

async function drop(s: { up: boolean; polls: number }, clock: Clock, ms: number) {
  await clock.advance(20)
  expect(s.polls > 0).toBe(true)
  s.up = false
  await clock.advance(ms)
  s.up = true
}

// Up to 5 s for the next answered poll (10 when it hits the 503), then 20 s: the command has been
// asked for, and its outcome, 10 s later, is not in.
const ASKED_MS = 27_000
// After a second drop soon after the first: the wait has doubled.
const ASKED_AGAIN_MS = ASKED_MS + 20_000

test('servers Claude gave up on are reconnected once the link is back, and maiTerm is told', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['Bash']
  await clock.advance(15_000)
  expect(s.ran).toEqual([])
  await clock.advance(ASKED_MS - 15_000)
  expect(s.ran).toEqual(['mcp reconnect all'])
  expect(s.reports).toEqual([])
  s.tools = ALL
  await clock.advance(10_000)
  expect(s.reports).toEqual(['were=maiterm,linear&still='])
  await $.classic.Stop(stop)
  await clock.advance(60_000)
  expect(s.ran.length).toBe(1)
})

test('one missing server is enough', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['mcp__maiterm__listTasks']
  await clock.advance(ASKED_MS)
  expect(s.ran).toEqual(['mcp reconnect all'])
})

test('a drop Claude recovered from by itself runs nothing', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 6_000)
  await clock.advance(60_000)
  expect(s.ran).toEqual([])
})

test('a server gone before the drop (disabled by the human) is not brought back', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await clock.advance(20)
  s.tools = ['mcp__maiterm__listTasks']
  await clock.advance(20_000)
  await drop(s, clock, 60_000)
  await clock.advance(60_000)
  expect(s.ran).toEqual([])
})

test('refused after an Esc, it is tried again as a later turn ends', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = []
  s.refuse = true
  await clock.advance(ASKED_MS + 60_000)
  expect(s.ran.length).toBe(1)
  s.refuse = false
  await $.classic.Stop(stop)
  await clock.advance(5_000)
  expect(s.ran.length).toBe(2)
  s.tools = ALL
  await clock.advance(10_000)
  expect(s.reports).toEqual(['were=maiterm,linear&still=maiterm,linear', 'were=maiterm,linear&still='])
})

test('refused, then a turn that ends seconds later: that turn already retries', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = []
  s.refuse = true
  await clock.advance(ASKED_MS)
  s.refuse = false
  await $.classic.Stop(stop)
  await clock.advance(1_000)
  expect(s.ran.length).toBe(2)
})

test('a command that ran is not repeated for a server that stays away, until the next drop', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['mcp__maiterm__listTasks']
  await clock.advance(ASKED_MS + 15_000)
  await $.classic.Stop(stop)
  await clock.advance(15_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect linear'])
  expect(s.reports).toEqual(['were=linear&still=linear'])
  await drop(s, clock, 60_000)
  s.tools = []
  await clock.advance(ASKED_AGAIN_MS)
  expect(s.ran.length).toBe(3)
})

test('a command that ran while the link was down again does not end the repair', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  let endTurn = () => {}
  s.hold = new Promise<void>(done => { endTurn = done })
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = []
  await clock.advance(ASKED_MS)
  s.up = false
  await clock.advance(20_000)
  endTurn()
  s.hold = undefined
  await clock.advance(1_000)
  s.up = true
  await clock.advance(ASKED_AGAIN_MS + 5_000)
  expect(s.ran.filter(c => c === 'mcp reconnect all').length).toBe(2)
})

test('drops during one long turn queue one command', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  let endTurn = () => {}
  s.hold = new Promise<void>(done => { endTurn = done })
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = []
  await clock.advance(ASKED_MS)
  await drop(s, clock, 60_000)
  await clock.advance(ASKED_MS)
  expect(s.ran.length).toBe(1)
  endTurn()
  s.tools = ALL
  await clock.advance(15_000)
  expect(s.reports).toEqual(['were=maiterm,linear&still='])
})

test('a server that came back connected but without its tools is reconnected by name', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['Bash']
  s.byName = true
  await clock.advance(ASKED_MS + 25_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect maiterm', 'mcp reconnect linear'])
  expect(s.reports).toEqual(['were=maiterm,linear&still='])
  await $.classic.Stop(stop)
  await clock.advance(60_000)
  expect(s.ran.length).toBe(3)
})

test('the first server that hangs ends the round by name', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['Bash']
  s.byName = true
  s.hangs = 'maiterm'
  await clock.advance(ASKED_MS + 40_000)
  s.giveUp()
  await clock.advance(30_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect maiterm'])
  expect(s.reports).toEqual(['were=maiterm,linear&still=maiterm,linear'])
})

test('a server that hangs every time is asked for last after the next drop', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['Bash']
  s.byName = true
  s.hangs = 'maiterm'
  await clock.advance(ASKED_MS + 40_000)
  s.giveUp()
  await clock.advance(60_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect maiterm'])
  await drop(s, clock, 60_000)
  await clock.advance(ASKED_MS + 30_000)
  expect(s.ran.slice(2)).toEqual(['mcp reconnect all', 'mcp reconnect linear', 'mcp reconnect maiterm'])
  s.giveUp()
  await clock.advance(60_000)
  expect(s.reports[1]).toBe('were=linear,maiterm&still=maiterm')
})

test('a server that waited for a turn and lists its tools late is not taken for one that hangs', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  let endTurn = () => {}
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['Bash']
  await clock.advance(ASKED_MS)
  s.hold = new Promise<void>(done => { endTurn = done })
  await clock.advance(30_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect maiterm'])
  endTurn()
  s.hold = undefined
  await clock.advance(3_000)
  s.tools = ['Bash', 'mcp__maiterm__listTasks']
  s.byName = true
  await clock.advance(40_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect maiterm', 'mcp reconnect linear'])
  expect(s.reports).toEqual(['were=maiterm,linear&still='])
})

test('a drop while a reconnect by name waits for a turn is repaired too', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  let endTurn = () => {}
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['mcp__maiterm__listTasks']
  s.byName = true
  await clock.advance(ASKED_MS)
  s.hold = new Promise<void>(done => { endTurn = done })
  await clock.advance(15_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect linear'])
  await drop(s, clock, 60_000)
  s.tools = []
  await clock.advance(ASKED_MS + 5_000)
  endTurn()
  s.hold = undefined
  await clock.advance(60_000)
  expect(s.ran.slice(2)).toEqual(['mcp reconnect all', 'mcp reconnect maiterm'])
  expect(s.reports.at(-1)).toBe('were=maiterm&still=')
})

test('a reconnect that was running as the link dropped and came back does not count for it', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['mcp__maiterm__listTasks']
  s.byName = true
  s.hangs = 'linear'
  await clock.advance(ASKED_MS + 15_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect linear'])
  await drop(s, clock, 6_000)
  await clock.advance(5_000)
  s.hangs = ''
  s.giveUp()
  await clock.advance(80_000)
  expect(s.ran.slice(2)).toEqual(['mcp reconnect all', 'mcp reconnect linear'])
  expect(s.reports.at(-1)).toBe('were=linear&still=')
})

test('a reconnect by name that is refused is tried again as a later turn ends', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['mcp__maiterm__listTasks']
  await clock.advance(ASKED_MS)
  s.refuse = true
  await clock.advance(25_000)
  expect(s.ran).toEqual(['mcp reconnect all', 'mcp reconnect linear'])
  s.refuse = false
  s.byName = true
  await $.classic.Stop(stop)
  await clock.advance(25_000)
  // `all` ran already.
  expect(s.ran.slice(2)).toEqual(['mcp reconnect linear'])
  expect(s.reports[1]).toBe('were=linear&still=')
})

test('a server first seen after a drop at startup counts for the next one', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  s.tools = ['mcp__maiterm__listTasks']
  await $.session.start(start)
  await drop(s, clock, 6_000)
  await clock.advance(6_000)
  s.tools = ALL
  await clock.advance(11_000)
  await drop(s, clock, 6_000)
  s.tools = ['mcp__maiterm__listTasks']
  await clock.advance(ASKED_MS + 25_000)
  expect(s.ran[0]).toBe('mcp reconnect all')
  expect(s.reports).toEqual(['were=linear&still=linear'])
})

test('a link that keeps dropping is met with longer and longer waits', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  s.byName = true
  const waits: number[] = []
  for (let n = 0; n < 4; n++) {
    s.tools = ALL
    await clock.advance(20_000)
    await drop(s, clock, 6_000)
    s.tools = ['mcp__maiterm__listTasks']
    const before = s.ran.length
    let waited = 0
    while (s.ran.length === before && waited < 400_000) {
      await clock.advance(5_000)
      waited += 5_000
    }
    waits.push(waited)
    // This round's own end.
    await clock.advance(25_000)
  }
  // 20, 40, 80 and 160 s, each up to 10 s after the link came back.
  for (const [n, base] of [20_000, 40_000, 80_000, 160_000].entries()) {
    expect(waits[n]! >= base && waits[n]! <= base + 15_000).toBe(true)
  }
})

test('tabs whose links return together do not reconnect together', async ($, on) => {
  // This one's own delay is 14.3 s.
  const { s, clock } = inMaitermTab(on, 'late-tab-0')
  await $.session.start(start)
  await drop(s, clock, 60_000)
  s.tools = ['Bash']
  await clock.advance(ASKED_MS)
  const early = s.ran.length
  await clock.advance(20_000)
  expect(early).toBe(0)
  expect(s.ran[0]).toBe('mcp reconnect all')
})

test('a server whose tools changed is reconnected by name, once, and nothing else is run', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await clock.advance(20)
  s.relist = ['linear', 'all', 'x; rm', 7]
  await clock.advance(20_000)
  expect(s.ran).toEqual(['mcp reconnect linear'])
})

test('a changed server that could not be read again is, once the link is whole or a turn ends', async ($, on) => {
  const { s, clock } = inMaitermTab(on)
  await $.session.start(start)
  await clock.advance(20)
  s.refuse = true
  s.relist = ['linear']
  await clock.advance(20_000)
  expect(s.ran).toEqual(['mcp reconnect linear'])
  s.refuse = false
  await $.classic.Stop(stop)
  await clock.advance(1_000)
  expect(s.ran.length).toBe(2)
  // Told just as the link came back: nothing is missing, so the repair itself runs nothing.
  await drop(s, clock, 6_000)
  s.relist = ['linear']
  await clock.advance(10_000)
  expect(s.ran.length).toBe(2)
  await clock.advance(40_000)
  expect(s.ran.length).toBe(3)
  await $.classic.Stop(stop)
  await clock.advance(20_000)
  expect(s.ran.length).toBe(3)
})
