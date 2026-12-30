import type { EngineInterface, PermissionRequestDecision, Register } from 'claude-code'

// maiTerm's link to the Claude Code session running in one of its tabs.
//
// maiTerm writes this folder into its data directory, and on an ssh host into
// ~/.maiterm/claude-mod, and names it in every tab's CLAUDE_CODE_PLUGIN_DIRS
// (claude_code/claude_mod.rs). It forwards the same hook events maiTerm's settings.json hooks
// send to POST /hooks, with two differences that are the point: every event names its tab
// (`tab_id=`), so nothing has to be inferred from a session id, and it says it came from here
// (`via=mod`), so the server drops the settings hooks' copy of each one. A Claude Code too old for mods never loads this, and its settings hooks
// run exactly as before.

// Tested against 2.1.312; the API is early access and may move between releases.
const MIN_VERSION = [2, 1, 290]
// The first Claude Code seen to compact a 1M session at its ~400k auto-compact window when nothing
// sets one (the installed 2.1.335; up to 2.1.319 the changelog has Sonnet 5 compacting at ~967K).
// Older, an unset window is the model's, and "auto" would make maiTerm checkpoint at 400k.
const COMPACT_DEFAULT_400K_VERSION = [2, 1, 335]

type Link = { tab: string; port: string; auth: string }

let link: Promise<Link | null> | undefined
// Set instead of `link` in a child run (`load`): where maiTerm is, to say only that much.
let nested: Link | undefined

function isAtLeast(version: string, min: number[]): boolean {
  const parts = version.split(/[.-]/).map(n => Number.parseInt(n, 10))
  for (let i = 0; i < min.length; i++) {
    const have = parts[i] ?? 0
    const want = min[i] ?? 0
    if (Number.isNaN(have) || have < want) return false
    if (have > want) return true
  }
  return true
}

async function load($: EngineInterface): Promise<Link | null> {
  const [tab, port, auth] = await Promise.all([
    $.env.get('MAITERM_TAB_ID'),
    $.env.get('MAITERM_PORT'),
    $.env.get('MAITERM_AUTH'),
  ])
  if (!tab || !port || !auth) return null
  const { version } = await $.session.version()
  if (!isAtLeast(version, MIN_VERSION)) return null
  // A `claude -p` the tab's agent runs (a probe, a script) inherits the tab's environment, this
  // mod included, but it is not the tab's agent. Linked, its SessionStart told maiTerm the tab
  // now runs ITS session, and the tab's auto-resume came back as that throwaway run (2026-11-22:
  // an agent's `claude -p "reply with just: ok" --model haiku` probes replaced two tabs' chats).
  // The evidence is the agent's own: its session id, which it leaves in MAITERM_MOD_SESSION for
  // its children, names another session, and nothing draws this one. Both, because a REPL whose
  // mod reloaded and then ran /clear also holds a stale id there for a moment, and it draws.
  // MAITERM_VIA_MOD, inherited too, keeps the settings command hooks beneath quiet as well.
  const owner = await $.env.get('MAITERM_MOD_SESSION')
  if (owner && owner !== (await $.session.id()) && (await $.session.surfaces()).length === 0) {
    nested = { tab, port, auth }
    return null
  }
  // Tells maiTerm's SessionStart/SessionEnd command hooks, which run beneath this mod and
  // inherit this process's environment, that this mod speaks for the tab.
  await $.env.set('MAITERM_VIA_MOD', '1')
  return { tab, port, auth }
}

// Resolved once per module load. A load that fails is retried by the next event rather than
// leaving the tab unlinked for the rest of the session.
function linkOf($: EngineInterface): Promise<Link | null> {
  link ??= load($).catch(() => {
    link = undefined
    return null
  })
  return link
}

// POSTs one hook event; resolves the reply body, or undefined when maiTerm did not answer.
// Never rejects: a hook that throws would be skipped, and its event lost.
async function send($: EngineInterface, to: Link, event: unknown, query = ''): Promise<string | undefined> {
  try {
    const r = await $.http.fetch(
      `http://127.0.0.1:${to.port}/hooks?via=mod&tab_id=${encodeURIComponent(to.tab)}${query}`,
      {
        method: 'POST',
        headers: { 'x-claude-code-ide-authorization': to.auth, 'content-type': 'application/json' },
        body: JSON.stringify(event),
      },
    )
    return r.ok ? r.text : undefined
  } catch {
    return undefined
  }
}

// --- Answers from maiTerm (claude_code/mod_asks.rs) ---------------------------------------
//
// A permission dialog or an AskUserQuestion selector can be answered from maiTerm (the phone,
// the Loom, the Overlord) as well as at the desktop. The hook behind it registers an ask with
// the event it sends, then waits on GET /hooks/ask in short rounds: one fetch dies at about 30 s,
// and a round this short also lets maiTerm tell a waiting hook from a gone one. A key pressed at
// the desktop still wins; Claude then abandons the hook, which aborts its fetch.

let askSeq = 0

function newAskId(): string {
  askSeq += 1
  return `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 10)}-${askSeq}`
}

// Resolves maiTerm's answer once it gives one, or undefined when maiTerm stops holding the ask
// or can't be reached. `isDone` ends the wait between rounds once the prompt is settled.
async function awaitAnswer($: EngineInterface, to: Link, ask: string, isDone: () => boolean): Promise<unknown> {
  const url = `http://127.0.0.1:${to.port}/hooks/ask?id=${encodeURIComponent(ask)}&wait=10`
  while (!isDone()) {
    let r
    try {
      r = await $.http.fetch(url, { headers: { 'x-claude-code-ide-authorization': to.auth } })
    } catch {
      return undefined
    }
    if (r.status === 204) continue
    if (r.status !== 200) return undefined
    try {
      return JSON.parse(r.text)
    } catch {
      return undefined
    }
  }
  return undefined
}

async function cancelAsk($: EngineInterface, to: Link, ask: string): Promise<void> {
  try {
    await $.http.fetch(`http://127.0.0.1:${to.port}/hooks/ask?id=${encodeURIComponent(ask)}&cancel=1`, {
      headers: { 'x-claude-code-ide-authorization': to.auth },
    })
  } catch {
    // Unanswered, the ask is pruned once nothing polls it.
  }
}

// --- Prompts from maiTerm (claude_code/mod_inbox.rs) --------------------------------------
//
// What maiTerm sends this tab's agent between turns (a phone message, a follow-up, an Overlord
// directive, a peer's message) comes through here rather than typed: one loop long-polls GET
// /hooks/inbox, acks each prompt (maiTerm refuses the ack for one it has meanwhile given up on
// and typed instead) and submits it, which starts a turn and leaves the human's draft in the
// box. Only in an interactive session: a `claude -p` an agent runs inherits this
// tab's environment, and must not take its prompts.

// The interactive session's id, kept in the environment because module state isn't: a module
// reloaded mid-session (maiTerm rewrites these files on upgrade) gets no `session.start`, and
// restarts its loop from the next event once this names the session it belongs to. A child
// process inherits the variable but runs another session. (`$.env` takes the name spelled out
// at each call: MAITERM_MOD_SESSION.)

let inboxRunning = false

function startInbox($: EngineInterface, to: Link): void {
  if (inboxRunning) return
  inboxRunning = true
  const base = `http://127.0.0.1:${to.port}/hooks/inbox?tab_id=${encodeURIComponent(to.tab)}`
  const headers = { 'x-claude-code-ide-authorization': to.auth }
  const again = (ms: number) => {
    $.clock.after(ms, () => {
      void round()
    })
  }
  const round = async (): Promise<void> => {
    let r
    try {
      r = await $.http.fetch(`${base}&wait=${linkLost ? 0 : 10}`, { headers })
    } catch {
      linkLost = true
      return again(5000)
    }
    if (r.status === 200 || r.status === 204) await linkAnswered($, to).catch(() => {})
    if (r.status === 204) return again(1)
    if (r.status !== 200) return again(5000)
    let offer: { id?: string; text?: string; relist?: unknown }
    try {
      offer = JSON.parse(r.text)
    } catch {
      return again(1)
    }
    if (Array.isArray(offer.relist)) relistServers($, to, offer.relist)
    if (offer.id && typeof offer.text === 'string') {
      try {
        const id = offer.id
        const ack = await $.http.fetch(`${base}&ack=${encodeURIComponent(id)}`, { headers })
        // Not awaited: it resolves only as the turn starts, and the next prompt shouldn't wait.
        // maiTerm sends only between turns, but one can start first; until this one's turn has,
        // it routes the tab's later prompts here too, so a typed one can't overtake it.
        if (ack.status === 204) {
          void $.prompt
            .submit({ text: offer.text, asUser: true })
            .catch(() => {})
            .then(() => $.http.fetch(`${base}&started=${encodeURIComponent(id)}`, { headers }))
            .catch(() => {})
        }
      } catch {
        // Unacked, maiTerm takes it back.
      }
    }
    again(1)
  }
  again(1)
}

async function ensureInbox($: EngineInterface, to: Link): Promise<void> {
  if (inboxRunning) return
  const [mine, session] = await Promise.all([$.env.get('MAITERM_MOD_SESSION'), $.session.id()])
  if (mine && mine === session) startInbox($, to)
}

// --- MCP servers after a dropped link ------------------------------------------------------
//
// Claude Code retries an MCP server that dropped 5 times over ~30 s, each server on its own
// jittered schedule, then gives up for the life of the session. An ssh tunnel that is down
// longer than that comes back on its port to agents that no longer have maiTerm's tools, or
// those of the servers it serves them: 75 of them after one 36 s drop (2026-12-21). `/mcp
// reconnect all` brings them back and leaves a connected server alone, so the mod runs it: as a
// command, not typed, so a draft in the box stays there. (Not `$.mcp.call`, whose doc says it
// dials a server that is down: it doesn't for one configured with headers, which all of
// maiTerm's are; 2.1.354.)
//
// "Connected" is not "has its tools": when the link drops again while a server that just came back
// is listing them, Claude keeps it connected with none, and `reconnect all` passes over it. Three
// drops in 40 s left 60 agents like that (2026-12-24, 2.1.358). `/mcp reconnect <name>` does bring
// them back, so whatever `all` left missing is then asked for by name.
//
// The poll above is the evidence: it goes through the same link, so its first answer after a
// failure is the link coming back. What to bring back is what THIS session had while the link was
// up, never what maiTerm serves: a server can be disabled in the project, added after the session
// started, or left out of a Hive worker's config.
//
// Claude queues the command until the session is idle, but an Esc drops it from the queue, and
// after one Claude refuses it until somebody sends input. So one that didn't run is tried again as
// a later turn ends. One that ran is not, until the next drop: while it waits for a server that is
// down, Claude draws a panel over the input box and what the human types there is lost, ~30 s of it
// for a server that hangs. That can happen twice, under `all` and by name; then the round by name
// ends. Whatever is still missing at the end is kept for the next drop.
//
// A link that keeps dropping must not be met with a round per return: 61 sessions ran 1,730 of
// these commands in 20 minutes that way, on a host that was already struggling (2026-12-30). So
// each recent round doubles the wait before the next, and every tab waits a little longer than
// its neighbours, whose links all came back in the same second.

// Longer than Claude's longest wait between two tries (~16 s): by then a server that is still
// missing has been given up on.
const RETRIES_SPENT_MS = 20_000
// The most the wait grows to, and how long a round counts as recent.
const LONGEST_WAIT_MS = 300_000
const RECENT_MS = 600_000
// The tabs of a host spread their rounds over this.
const SPREAD_MS = 20_000
// The command returns before the session lists the tools it brought back.
const TOOLS_LISTED_MS = 10_000
// A reconnect by name takes well under a second when the server answers.
const HANGS_MS = 5_000

// maiTerm couldn't be reached at the last poll.
let linkLost = false
// The servers the session had tools from, as of the last poll before any drop still unrepaired, and
// any seen since: a drop while the session is still starting finds only some of them listed.
let hadServers: string[] = []
// The link came back, and those servers aren't known to be back too.
let repairing = false
// The latest return of the link whose RETRIES_SPENT_MS isn't over; a newer one takes over.
let settling: object | undefined
// A reconnect is queued or running, or its outcome isn't in yet.
let reconnectPending = false
// How often the link has come back, and what has run, start to end, since it last did.
let returns = 0
let ranAll = false
let ranByName = new Set<string>()
// Still missing when the last repair ended.
let leftOver: string[] = []
// Rounds that ran something in the last RECENT_MS.
let recentRounds = 0
// Servers whose changed tools the session hasn't read yet; whether a lost link or a repair is what
// keeps it from doing so; and whether it is doing so now.
const toRelist = new Set<string>()
let relistHeld = false
let relisting = false

// This tab's own place in SPREAD_MS: fixed, so a tab's timing can be read off a log.
function spreadOf(tab: string): number {
  let h = 0
  for (let i = 0; i < tab.length; i++) h = (h * 31 + tab.charCodeAt(i)) >>> 0
  return h % SPREAD_MS
}

async function serversWithTools($: EngineInterface): Promise<string[]> {
  const names = (await $.tool.list()).map(t => /^mcp__(.+?)__/.exec(t.name)?.[1])
  return [...new Set(names.filter(n => n !== undefined))]
}

async function linkAnswered($: EngineInterface, to: Link): Promise<void> {
  if (!linkLost) {
    const have = await serversWithTools($)
    leftOver = leftOver.filter(s => !have.includes(s))
    hadServers = [...new Set([...(repairing ? hadServers : leftOver), ...have])]
    if (relistHeld && !repairing) void runRelist($).catch(() => {})
    return
  }
  linkLost = false
  repairing = true
  returns++
  ranAll = false
  ranByName = new Set()
  const mine = {}
  settling = mine
  const wait = Math.min(RETRIES_SPENT_MS * 2 ** recentRounds, LONGEST_WAIT_MS) + spreadOf(to.tab)
  $.clock.after(wait, () => {
    if (settling !== mine) return
    settling = undefined
    void reconnectServers($, to).catch(() => {})
  })
}

// A server's tools changed. On an ssh host maiTerm keeps no stream open per server to say so
// (each is a connection in the one ssh all the host's agents share), and says it here instead: a
// reconnect by name reads the list again.
function relistServers($: EngineInterface, to: Link, servers: unknown[]): void {
  for (const s of servers) if (typeof s === 'string' && /^[\w.-]+$/.test(s) && s !== 'all') toRelist.add(s)
  if (toRelist.size > 0) $.clock.after(spreadOf(to.tab) + 1, () => void runRelist($).catch(() => {}))
}

// One that can't run now stays: a repair in progress brings back only servers that lost their
// tools, so it doesn't stand in for this. Asked again once the link is whole, and as a turn ends.
async function runRelist($: EngineInterface): Promise<void> {
  if (relisting) return
  relistHeld = linkLost || repairing
  if (relistHeld) return
  relisting = true
  try {
    for (const name of [...toRelist]) {
      if (linkLost || !(await runReconnect($, name))) break
      toRelist.delete(name)
    }
    relistHeld = linkLost
  } finally {
    relisting = false
  }
}

// As a turn ends. Not from inside the hook: Claude refuses a command from a hook a turn waits on.
function retryReconnect($: EngineInterface, to: Link): void {
  if (repairing && !settling) $.clock.after(1, () => void reconnectServers($, to).catch(() => {}))
  else if (toRelist.size > 0) $.clock.after(1, () => void runRelist($).catch(() => {}))
}

const pause = ($: EngineInterface, ms: number) => new Promise<void>(done => $.clock.after(ms, () => done()))

// Settles once it has run, which on a working agent is after its turn (true), or been refused or
// dropped (false).
function runReconnect($: EngineInterface, what: string): Promise<boolean> {
  return $.command.run({ command: 'mcp', args: `reconnect ${what}` }).then(() => true, () => false)
}

async function missingServers($: EngineInterface): Promise<string[]> {
  const have = await serversWithTools($)
  return hadServers.filter(s => !have.includes(s))
}

async function reconnectServers($: EngineInterface, to: Link): Promise<void> {
  // The pending one sees that the link dropped meanwhile, and goes round again.
  if (reconnectPending || linkLost) return
  reconnectPending = true
  try {
    while (await reconnectRound($, to));
  } finally {
    reconnectPending = false
  }
}

// True when the link dropped and came back during it, so what ran may have run too early.
async function reconnectRound($: EngineInterface, to: Link): Promise<boolean> {
  const since = returns
  const were = await missingServers($)
  if (were.length === 0) {
    if (!linkLost && !settling) repairing = false
    return false
  }
  recentRounds++
  $.clock.after(RECENT_MS, () => { recentRounds-- })
  let ran = true
  if (!ranAll) {
    ran = await runReconnect($, 'all')
    if (ran) {
      ranAll = returns === since
      await pause($, TOOLS_LISTED_MS)
    }
  }
  let named = false
  for (const server of ran ? await missingServers($) : []) {
    if (linkLost || returns !== since) break
    if (ranByName.has(server)) continue
    let slow = false
    $.clock.after(HANGS_MS, () => { slow = true })
    ran = await runReconnect($, server)
    if (!ran) break
    named = true
    if (returns === since) ranByName.add(server)
    if (!slow) continue
    // It hung, or only waited for a turn to end.
    await pause($, TOOLS_LISTED_MS)
    if ((await missingServers($)).includes(server)) break
  }
  if (named) await pause($, TOOLS_LISTED_MS)
  const still = await missingServers($)
  // Unless the link dropped meanwhile: the repair goes on.
  if (!linkLost && returns === since && (ran || still.length === 0)) {
    repairing = false
    // Those not asked yet go first: one that hangs every time must not keep them from their turn.
    leftOver = [...still.filter(s => !ranByName.has(s)), ...still.filter(s => ranByName.has(s))]
  }
  // For maiTerm's log.
  const query = `tab_id=${encodeURIComponent(to.tab)}&were=${encodeURIComponent(were.join(','))}&still=${encodeURIComponent(still.join(','))}`
  await $.http.fetch(`http://127.0.0.1:${to.port}/hooks/mcp-reconnect?${query}`, {
    headers: { 'x-claude-code-ide-authorization': to.auth },
  }).catch(() => {})
  // One still settling starts its own round when it has.
  return ran && !linkLost && !settling && returns !== since
}

// --- Transcript growth, for an ssh host (mailink/mirror.rs) --------------------------------
//
// On an ssh host maiTerm reads this session's transcript from a local copy it tops up over the
// connection, on each hook event — and a long turn sends none until it ends. So the rows the
// session stores are reported, and maiTerm fetches what was added. Not at once: a stored row
// reaches the file a beat later (seen on nova, 2.1.295: rows stored at :41–:43, the file grew
// at :44, so a report at :43 fetched nothing and the turn's text waited 15 s for the next hook).
// A burst is reported ~1 s after its first row, and again 3 s after that for a slower write. A
// local tab's transcript is read in place: maiTerm answers 410 and no more are sent.

let appendReports: 'idle' | 'pending' | 'off' = 'idle'
// Only the first answer can turn the reports off. A local tab says 410 from the start; an ssh tab
// can be told 410 for a few seconds while its tunnel reconnects (maiTerm re-lists the host's
// tabs one at a time), and stopping then would end the reports for this whole process.
let appendAnswered = false

async function reportAppended($: EngineInterface, to: Link): Promise<void> {
  try {
    const session = await $.session.id()
    const r = await $.http.fetch(
      `http://127.0.0.1:${to.port}/hooks/appended?tab_id=${encodeURIComponent(to.tab)}&session_id=${encodeURIComponent(session)}`,
      { headers: { 'x-claude-code-ide-authorization': to.auth } },
    )
    appendReports = r.status === 410 && !appendAnswered ? 'off' : 'idle'
    appendAnswered = true
  } catch {
    appendReports = 'idle'
  }
}

// `{ maiterm_auth_env: { oauth_token, shadowed_by } }` — presence only, never values (§6.1, §9.1).
// Lets maiTerm verify on remote tabs that an injected `CLAUDE_CODE_OAUTH_TOKEN` survived shell
// startup and was not outranked by a higher-precedence env var on the remote host (§2.2).
// Every `$.env.get` call MUST take a string literal (claude_code/CLAUDE.md): Claude Code's mod
// loader statically rejects dynamic names at load time and refuses the whole mod.
async function authEnvCheck($: EngineInterface): Promise<Record<string, unknown>> {
  try {
    const [tok, bedrock, vertex, foundry, authToken, apiKey] = await Promise.all([
      $.env.get('CLAUDE_CODE_OAUTH_TOKEN'),
      $.env.get('CLAUDE_CODE_USE_BEDROCK'),
      $.env.get('CLAUDE_CODE_USE_VERTEX'),
      $.env.get('CLAUDE_CODE_USE_FOUNDRY'),
      $.env.get('ANTHROPIC_AUTH_TOKEN'),
      $.env.get('ANTHROPIC_API_KEY'),
    ])
    const isTruthy = (v: string | undefined) => {
      const s = v?.trim().toLowerCase()
      return s === '1' || s === 'true'
    }
    const shadowed_by: string[] = []
    if (isTruthy(bedrock)) shadowed_by.push('CLAUDE_CODE_USE_BEDROCK')
    if (isTruthy(vertex)) shadowed_by.push('CLAUDE_CODE_USE_VERTEX')
    if (isTruthy(foundry)) shadowed_by.push('CLAUDE_CODE_USE_FOUNDRY')
    if (authToken && authToken.length > 0) shadowed_by.push('ANTHROPIC_AUTH_TOKEN')
    if (apiKey && apiKey.length > 0) shadowed_by.push('ANTHROPIC_API_KEY')
    return { maiterm_auth_env: { oauth_token: Boolean(tok && tok.length > 0), shadowed_by } }
  } catch {
    return {}
  }
}

// `{ maiterm_context: { model, window?, compact_window? } }` for the session's current model, or
// nothing when Claude can't say. The model rides along so maiTerm applies the window only while
// the transcript still names that model: a `/model` switch otherwise leaves the old window on the
// new one until a turn ends.
//
// `window` is the MODEL's window (1M), which is not where Claude compacts: since 2.1.335 Claude
// compacts at its auto-compact window (~400k on a 1M model unless set), and the Overlord's
// checkpoint rules must measure against that one. Claude's mod API doesn't expose it, so
// `compact_window` is what the settings configure, read as Claude resolves it: the env var, then
// the model's `modelSettings` entry (where `/autocompact` saves), then the top-level setting.
// A number is tokens; "auto" is Claude's own size, which maiTerm fills in. Sent at session start
// too, so a resumed session that sits idle is measured right before its first turn ends.
async function contextOf($: EngineInterface): Promise<Record<string, unknown>> {
  let model: unknown
  try {
    model = await $.session.model()
  } catch {
    return {}
  }
  if (typeof model !== 'string' || !model) return {}
  const ctx: Record<string, unknown> = { model }
  try {
    const window = (await $.session.usage())?.context?.window
    if (typeof window === 'number' && window > 0) ctx.window = window
  } catch {
    // No usage yet (a session start): the compaction window still says something.
  }
  const compact = await compactWindowOf($, model)
  if (compact !== undefined) ctx.compact_window = compact
  return ctx.window === undefined && ctx.compact_window === undefined ? {} : { maiterm_context: ctx }
}

// Claude's own reading of CLAUDE_CODE_AUTO_COMPACT_WINDOW: "400000", "400k", "1m"; under its
// 100k minimum it uses 100k; anything else it ignores.
function envWindow(raw: string | undefined): number | undefined {
  const m = /^\s*(\d+(?:\.\d+)?)\s*([kKmM])?\s*$/.exec(raw ?? '')
  if (!m) return undefined
  const n = Number.parseFloat(m[1]) * (m[2] ? (m[2].toLowerCase() === 'k' ? 1_000 : 1_000_000) : 1)
  return Number.isFinite(n) && n > 0 ? Math.max(100_000, Math.round(n)) : undefined
}

function settingWindow(v: unknown): number | 'auto' | undefined {
  if (v === 'auto') return 'auto'
  return typeof v === 'number' && Number.isFinite(v) && v > 0 ? v : undefined
}

// Undefined when the settings can't be read (an older Claude): maiTerm then keeps the model window.
async function compactWindowOf($: EngineInterface, model: string): Promise<number | 'auto' | undefined> {
  try {
    const env = envWindow(await $.env.get('CLAUDE_CODE_AUTO_COMPACT_WINDOW'))
    if (env !== undefined) return env
    const settings = (await $.settings.read()) as Record<string, unknown> | undefined
    if (!settings || typeof settings !== 'object') return undefined
    // Keyed by the canonical model name, which also matches its `[1m]` spelling.
    const bare = model.replace('[1m]', '')
    const perModel = settings.modelSettings as Record<string, Record<string, unknown> | undefined> | undefined
    const entry = perModel?.[model] ?? perModel?.[bare]
    const own = settingWindow(entry?.autoCompactWindow)
    if (own !== undefined) return own
    const top = settingWindow(settings.autoCompactWindow)
    if (top !== undefined) return top
    const { version } = await $.session.version()
    // An older Claude compacts an unset window at the model's: say nothing, and maiTerm keeps it.
    return isAtLeast(version, COMPACT_DEFAULT_400K_VERSION) ? 'auto' : undefined
  } catch {
    return undefined
  }
}

// The events maiTerm's server reads, forwarded as the settings hooks would have sent them.
// Sent BEFORE `next(e)`: the settings hooks run beneath, so maiTerm hears this copy first
// and knows to drop theirs.
async function relay<E, R>($: EngineInterface, e: E, next: (e: E) => Promise<R>): Promise<R> {
  const to = await linkOf($)
  if (to) {
    await send($, to, e)
    await ensureInbox($, to)
  }
  return next(e)
}

export const register: Register = on => {
  on('session.start', async ($, e, next) => {
    const result = await next(e)
    const to = await linkOf($)
    if (!to) return result
    await $.env.set('MAITERM_MOD_SESSION', e.isInteractive ? await $.session.id() : '')
    if (e.isInteractive) startInbox($, to)
    return result
  })

  on('classic.SessionStart', async ($, e, next) => {
    const to = await linkOf($)
    if (!to) {
      // A child run says only that it is one, with no tab: its settings http hook beneath sends
      // the same SessionStart with no tab either, which maiTerm would otherwise pool for the next
      // `initSession` without a session id to claim (claim_pending_index) — the takeover again.
      // Under a name of its own, so a maiTerm too old to know it ignores it (an unknown event)
      // instead of pooling a tab-less SessionStart: one per-account mod folder on an ssh host
      // serves every maiTerm build that connects there.
      if (nested) {
        const announce = { ...e, hook_event_name: 'MaitermChildRun', child_of_event: 'SessionStart' }
        await send($, { ...nested, tab: '' }, announce, '&nested=1')
      }
      return next(e)
    }
    // A /clear starts a new session in this process (and no `session.start`): the loop runs on.
    // Only then: a reloaded mod runs `session.start` again, which sets it; and a non-empty value
    // is no proof of an interactive process, since a `claude -p` with no input inherits it and
    // runs no `session.start` (it would then take this tab's prompts).
    if (inboxRunning) await $.env.set('MAITERM_MOD_SESSION', e.session_id)
    // The server's reply is the session's standing instructions: the tab and session ids and
    // whatever this tab's features need (the Overlord, tasks, the stack, follow-ups).
    const priming = await send($, to, { ...e, ...(await authEnvCheck($)), ...(await contextOf($)) }, '&prime=1')
    const result = await next(e)
    if (!priming) return result
    return { ...result, additionalContext: [...(result.additionalContext ?? []), priming] }
  })

  on('classic.SessionEnd', relay)
  on('classic.Notification', relay)
  // Each turn's end also carries the context window Claude Code sizes this session's model at.
  // Model ids stopped saying it (no `[1m]` since 2.1.311), and the transcript never did, so this
  // is the only place maiTerm's context gauge can read it rather than guess it from the id.
  on('classic.Stop', async ($, e, next) => {
    const to = await linkOf($)
    if (to) {
      await send($, to, { ...e, ...(await contextOf($)) })
      await ensureInbox($, to)
      retryReconnect($, to)
    }
    return next(e)
  })
  // A turn that ends in an API error (an expired login) sends this instead of Stop. A Claude
  // without the event never fires it; its settings hook is gated the same way (lockfile.rs).
  on('classic.StopFailure', relay)
  // The reply is what this agent should know with its human's message: today, the Chrome tabs
  // its human linked or unlinked since it was last told (browser_link::prompt_context), so it
  // reaches for maiTerm's browser tools without being told where its tab is.
  on('classic.UserPromptSubmit', async ($, e, next) => {
    const to = await linkOf($)
    if (!to) return next(e)
    // Only the tab's own interactive session: a `claude -p` an agent runs in the tab inherits
    // this mod and the tab id, and would be told (and use up) what its parent should hear.
    const [mine, session] = await Promise.all([$.env.get('MAITERM_MOD_SESSION'), $.session.id()])
    const context = await send($, to, e, mine && mine === session ? '&context=1' : '')
    await ensureInbox($, to)
    const result = await next(e)
    if (!context) return result
    return { ...result, additionalContext: [...(result.additionalContext ?? []), context] }
  })
  on('classic.PostToolUse', relay)
  on('classic.PostToolUseFailure', relay)
  // Runs while the dialog is on screen (Claude draws it and raises this together). The decision
  // maiTerm hands back closes the dialog as if its row had been pressed.
  on('classic.PermissionRequest', async ($, e, next) => {
    const to = await linkOf($)
    if (!to) return next(e)
    // AskUserQuestion's own permission is the selector itself, answered through tool.call below.
    if (e.tool_name === 'AskUserQuestion') return relay($, e, next)
    const ask = newAskId()
    await send($, to, e, `&ask=${encodeURIComponent(ask)}`)
    const result = await next(e)
    // A settings hook of the user's own already decided: that stands.
    if (result.decision) return result
    const answer = (await awaitAnswer($, to, ask, () => false)) as { decision?: PermissionRequestDecision } | undefined
    const decision = answer?.decision
    if (!decision) return result
    if (decision.behavior === 'deny' && decision.interrupt && !e.agent_id) {
      // A deny fires no hook, and an interrupted turn sends no Stop, so maiTerm would leave the
      // tab waiting on a dialog that is gone. The turn has stopped and the agent waits on its
      // human, which is what idle_prompt tells maiTerm; sent once the dialog has closed. Only
      // for the main thread's own dialog: a subagent's deny says nothing about whether the
      // main thread is still working, and idle_prompt would release its calls too.
      const session_id = e.session_id
      const cwd = e.cwd
      $.clock.after(300, () => {
        void send($, to, { hook_event_name: 'Notification', notification_type: 'idle_prompt', session_id, cwd })
      })
    }
    return { ...result, decision }
  })
  on('classic.SubagentStop', relay)
  // Claude's idle compaction reaches here as an `auto` compaction, the same as its threshold one.
  // maiTerm tells them apart, and for an idle one it may run its own preparation first: blocked
  // here, the conversation stays as it is and the cache stays warm, and the `/compact` that ends
  // the ritual arrives as `manual`. Anything but a clear block lets the compaction go ahead.
  on('classic.PreCompact', async ($, e, next) => {
    const to = await linkOf($)
    if (!to) return next(e)
    // Only the tab's own interactive session: a `claude -p` an agent runs in the tab inherits
    // this mod and the tab id, and its compaction says nothing about the agent in the tab.
    const [mine, session] = await Promise.all([$.env.get('MAITERM_MOD_SESSION'), $.session.id()])
    const mayPrepare = e.trigger === 'auto' && !e.agent_id && !!mine && mine === session
    const reply = await send($, to, e, mayPrepare ? '&prepare=1' : '')
    await ensureInbox($, to)
    if (mayPrepare) {
      try {
        const answer = reply ? JSON.parse(reply) : undefined
        // Without `next`: the settings hooks' turn comes with the real compaction.
        if (answer?.decision === 'block') return { block: String(answer.reason ?? 'maiTerm is preparing first') }
      } catch {
        // An empty or non-JSON reply decides nothing.
      }
    }
    return next(e)
  })

  // After the row is stored, never ahead of it: this hook sits in the store path. A subagent's
  // rows go to its own file, which maiTerm doesn't copy.
  on('session.append', async ($, e, next) => {
    const stored = await next(e)
    if (appendReports !== 'idle' || e.agentId) return stored
    const to = await linkOf($)
    if (to) {
      appendReports = 'pending'
      // Rows stored meanwhile ride along with this burst's reports.
      $.clock.after(1000, () => {
        void reportAppended($, to).then(() => {
          if (appendReports === 'off') return
          $.clock.after(3000, () => {
            if (appendReports === 'idle') void reportAppended($, to)
          })
        })
      })
    }
    return stored
  })

  // The one event whose reply matters: maiTerm allows a model switch it asked for, which
  // skips Claude's "Switch model?" cache-miss confirm.
  on('classic.PreModelSwitch', async ($, e, next) => {
    const to = await linkOf($)
    if (!to) return next(e)
    const reply = await send($, to, e)
    const result = await next(e)
    try {
      const decision = reply ? JSON.parse(reply)?.hookSpecificOutput : undefined
      if (decision?.permissionDecision === 'allow') {
        return { ...result, permissionDecision: 'allow', permissionDecisionReason: decision.permissionDecisionReason }
      }
    } catch {
      // An empty or non-JSON reply decides nothing.
    }
    return result
  })

  // PreToolUse comes from `tool.call` rather than `classic.PreToolUse`, whose input is the bare
  // tool call: it lacks the session id and, in a subagent, the agent's id, both of which the
  // permission ledger keys on (claude_code/gate.rs). This is the same moment, one level up.
  on('tool.call', async ($, e, next) => {
    const to = await linkOf($)
    if (!to) return next(e)
    const { tool, tool_use_id, agentId, consent: _consent, ...tool_input } = e as Record<string, unknown>
    const isQuestion = e.tool === 'AskUserQuestion'
    const ask = isQuestion ? newAskId() : undefined
    const call = {
      session_id: await $.session.id(),
      cwd: await $.session.cwd(),
      tool_name: tool,
      tool_input,
      tool_use_id,
      ...(agentId ? { agent_id: agentId } : {}),
    }
    await send($, to, { hook_event_name: 'PreToolUse', ...call }, ask ? `&ask=${encodeURIComponent(ask)}` : '')
    if (!ask || e.tool !== 'AskUserQuestion') return next(e)

    // The selector (`next`) and maiTerm race; whichever answers first is the tool's result.
    type First =
      | { from: 'desktop'; r: Awaited<ReturnType<typeof next>> }
      | { from: 'maiterm'; answers: Record<string, string> }
    let settled = false
    const local: Promise<First> = next(e).then(r => {
      settled = true
      return { from: 'desktop', r }
    })
    const remote: Promise<First> = awaitAnswer($, to, ask, () => settled).then(a => {
      const answers = (a as { answers?: Record<string, string> } | undefined)?.answers
      // Nothing from maiTerm: the desktop's answer is the only one coming.
      return answers ? { from: 'maiterm', answers } : local
    })
    const first = await Promise.race([local, remote])
    if (first.from === 'desktop') {
      void cancelAsk($, to, ask)
      return first.r
    }
    settled = true
    const answered = { questions: e.questions, answers: first.answers }
    // Answering with the selector still pending aborts what runs beneath, Claude's PostToolUse
    // for this call with it, and that event is what tells maiTerm the question is over: without
    // it the phone kept drawing an answered question until the turn ended. So its end is
    // reported here.
    await send($, to, { hook_event_name: 'PostToolUse', ...call, tool_response: answered })
    return { result: answered }
  })

  // An agent in a maiTerm tab talks to OTHER agents only where its human said it may: over the
  // mesh (sendToBridgedAgent), whose roster is the workspaces the human linked. Claude's own
  // SendMessage also reaches every other Claude session on the machine (ListAgents), which
  // bypassed that entirely — maiMarketing and maiSoft agents traded messages with no link
  // between their workspaces, unseen by maiTerm. So a send to ANOTHER SESSION is refused, and the
  // model reads the reason as the tool's result. A plugin sending on the tab's behalf is held to
  // the same rule: whoever composed it, it would still be this tab talking past its mesh.
  //
  // Refused only on positive evidence that the recipient is a session (`isOtherSession`), never
  // because it is missing from the session's own agents: that list forgets a finished subagent
  // that SendMessage can still resume, and never holds the lead a teammate answers as
  // `team-lead` (review of 76421ae0). A session this misses is still stopped where it lands —
  // `crossSessionInbound: refuse` on the receiving end.
  on('tool.call', { tool: 'ListAgents' }, async ($, e, next) => {
    const r = await next(e)
    if (await linkOf($)) recordSessions((r as { result?: unknown }).result)
    return r
  })
  on('session.send', async ($, e, next) => {
    if (!(await linkOf($)) || !isOtherSession(e.to) || (await isOwnAgent($, e.to))) return next(e)
    return {
      isDelivered: false,
      reason:
        `maiTerm: "${e.to}" is another Claude session, and messaging other sessions is off in maiTerm tabs — ` +
        'your human decides which agents talk to each other. To reach another agent use sendToBridgedAgent ' +
        '(listBridgedPeers shows who you can reach); if the one you need is not there, ask your human to link ' +
        'its workspace to yours. SendMessage still works for your own subagents.',
    }
  })
}

// Names ListAgents filed under another session (its own machine's, a cloud one, a Remote Control
// one) during this module's life. The listing is the only way a model learns a session's name, so
// a name it can address is a name this saw. Lost on a reload (a deploy rewrites the mod), when the
// model has to list again before it can name one — and the inbound setting covers the gap.
const sessionNames = new Set<string>()
const SESSION_KIND = /session|cloud|remote|peer/i

function recordSessions(result: unknown) {
  const sections = (result as { sections?: { kind?: unknown; rows?: { name?: unknown; ref?: unknown; id?: unknown }[] }[] } | undefined)?.sections
  if (!Array.isArray(sections)) return
  for (const s of sections) {
    if (typeof s.kind !== 'string' || !SESSION_KIND.test(s.kind) || /agent|teammate/i.test(s.kind)) continue
    for (const row of s.rows ?? []) {
      for (const v of [row.name, row.id]) if (typeof v === 'string' && v) sessionNames.add(v)
      if (typeof row.name === 'string' && typeof row.ref === 'string') sessionNames.add(`${row.name} [${row.ref}]`)
    }
  }
}

// An address SendMessage only gives a session — `uds:<socket>` and `bridge:<session id>`, the
// forms its schema documents for one — or a name ListAgents listed as a session.
function isOtherSession(to: string): boolean {
  if (/^(uds|bridge):/.test(to)) return true
  return sessionNames.has(to) || sessionNames.has(to.replace(/\s*\[[^\]]*\]$/, ''))
}

// Is `to` this session's own subagent or teammate (or, from inside one, its parent)? Checked
// first so an own agent that happens to share a listed session's name is still reached.
async function isOwnAgent($: EngineInterface, to: string): Promise<boolean> {
  if (to === 'main') return true
  const agents = await $.agent.list().catch(() => [])
  return agents.some(a =>
    a.id === to || a.name === to || a.teammateId === to || (!!a.teammateId && a.teammateId.split('@')[0] === to),
  )
}
