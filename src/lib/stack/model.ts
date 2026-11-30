/** Pure helpers for the workspace stack (docs/stack.md) — no Svelte, no Tauri, so they
 *  are unit-testable. The store in `stores/stack.svelte.ts` wires them to live state. */

import type { Service } from '$lib/tauri/types';
import type { StackRuntimeRow } from '$lib/tauri/commands';
import { normalizeTitle } from '$lib/tasks/model';

export type ServiceStatus = 'stopped' | 'starting' | 'running' | 'ready' | 'crashed';

/** Restart-on-crash backoff and ceiling (docs/stack.md §5). */
export const RESTART_BACKOFF_MS = [1000, 2000, 4000, 8000, 16000, 30000];
export const RESTART_CEILING = 5;
export const RESTART_WINDOW_MS = 10 * 60 * 1000;

/** POSIX single-quote. Works in sh/bash/zsh and fish. */
export function shq(s: string): string {
  return `'${s.replace(/'/g, `'\\''`)}'`;
}

/** The line typed into the service tab. `env` prefix rather than `K=V cmd` so fish
 *  works too; `cd` first so a relative command resolves where the human expects. */
export function startLine(service: Pick<Service, 'cwd' | 'env' | 'command'>): string {
  const parts: string[] = [];
  if (service.cwd) parts.push(`cd ${shq(service.cwd)}`);
  const env = service.env ?? [];
  const cmd = env.length
    ? `env ${env.map(([k, v]) => `${k}=${shq(v)}`).join(' ')} ${service.command}`
    : service.command;
  parts.push(cmd);
  return parts.join(' && ');
}

// ── Copies: one service on several checkouts (docs/hive.md §6.9) ───────────────────
//
// A copy is `(service_id, target)`. The target is Rust's string (`stack/target.rs`): `''` is
// the service's own folder — the only copy a service had before copies existed — else
// `checkout:<abs>` or `branch:<name>`. Every runtime map in the store is keyed by the copy
// key, and the own folder's key IS the service id, so a legacy service keys exactly as before.

/** The most copies of one service that run at once (plan decision 7). */
export const MAX_COPIES = 3;

/** The store's (and Rust's `stack::copy_key`) key: the id for the own folder, else `id@target`. */
export function copyKey(serviceId: string, target = ''): string {
  return target ? `${serviceId}@${target}` : serviceId;
}

/** Ids are uuids, so the first `@` splits a key. */
export function parseCopyKey(key: string): { serviceId: string; target: string } {
  const at = key.indexOf('@');
  return at < 0 ? { serviceId: key, target: '' } : { serviceId: key.slice(0, at), target: key.slice(at + 1) };
}

/** What a copy is called before Rust has resolved it (a label it gave wins): the branch, the
 *  checkout's folder, `main` for the own folder. */
export function targetLabel(target: string): string {
  if (!target) return 'main';
  if (target.startsWith('branch:')) return target.slice('branch:'.length);
  if (target.startsWith('checkout:')) return target.slice('checkout:'.length).split('/').filter(Boolean).pop() ?? target;
  return target;
}

/** `web · on session-store@3f2a91c`, or plain `web` for the own folder (docs/hive.md §6.9). */
export function copyTitle(name: string, target: string, copy?: { label?: string | null; commit?: string | null } | null): string {
  if (!target) return name;
  const label = copy?.label || targetLabel(target);
  return `${name} · on ${label}${copy?.commit ? `@${copy.commit}` : ''}`;
}

/** The hidden tab a copy runs in: `web@session-store`; the own folder's is just `web`. */
export function copyTabName(name: string, target: string, label?: string | null): string {
  return target ? `${name}@${label || targetLabel(target)}` : name;
}

/** The placeholders in `text`, as Rust's `placeholders::scan` reads them: `{port}`, `{port2}`,
 *  `{branch}`, `{worker}`, `{instance}`, `{checkout}`, `{port:<svc>}`; every other brace is left alone. */
export function placeholdersIn(text: string): string[] {
  const out: string[] = [];
  let i = 0;
  while (true) {
    const open = text.indexOf('{', i);
    if (open < 0) break;
    const rest = text.slice(open + 1);
    const j = rest.search(/[{}]/);
    if (j < 0) break;
    if (rest[j] === '}') {
      const inner = rest.slice(0, j);
      const named = ['port', 'port2', 'branch', 'worker', 'instance', 'checkout'].includes(inner);
      const portOf = inner.startsWith('port:') && [...inner.slice(5)].length >= 1 && [...inner.slice(5)].length <= 64;
      if (named || portOf) {
        out.push(inner);
        i = open + j + 2;
        continue;
      }
    }
    i = open + 1;
  }
  return out;
}

/** `{port}` anywhere: each copy gets its own port, so several run at once. Without it the
 *  service runs ONE copy at a time (Rust's `Needs::one_copy`). */
export function runsManyCopies(service: Pick<Service, 'command' | 'env'>): boolean {
  return [service.command, ...(service.env ?? []).map(([, v]) => v)].some((t) => placeholdersIn(t).includes('port'));
}

/** `{checkout}` is a path (Application Support has a space), so it is allowed in env values
 *  only, which `startLine` single-quotes; Rust refuses it in a command at resolve time too. */
export function checkoutInCommand(command: string): boolean {
  return placeholdersIn(command).includes('checkout');
}

/** Why a start of `target` may not go ahead given the copies already up, or null. `live` is
 *  the targets of the copies starting or running, with what each is called. */
export function copyRefusal(
  service: Pick<Service, 'name' | 'command' | 'env'>,
  live: { target: string; label: string }[],
  target: string,
): string | null {
  if (live.some((c) => c.target === target)) return null;
  if (live.length === 0) return null;
  if (!runsManyCopies(service)) {
    return `${service.name} runs one copy at a time (its port is fixed; use {port} in its command to run copies) and it is running on ${live.map((c) => c.label).join(', ')}. Move it instead: Run on ▸ in the sidebar, or restartService with on.`;
  }
  if (live.length >= MAX_COPIES) {
    return `${service.name} already runs ${live.length} copies (${live.map((c) => c.label).join(', ')}), the most it may. Stop one first.`;
  }
  return null;
}

/** Which copy a tool means when it may name one (`on`, already resolved to a target) or not:
 *  the named one; else the only copy running; else the own folder when none is. Several
 *  running and none named is refused with their names — never a guess (docs/hive.md §6.9). */
export function pickCopy(live: { target: string; label: string }[], on: string | null): { target: string } | { ambiguous: string[] } {
  if (on !== null) return { target: on };
  if (live.length === 1) return { target: live[0].target };
  if (live.length === 0) return { target: '' };
  return { ambiguous: live.map((c) => c.label) };
}

/** Every copy of a service worth showing: the own folder's always, then each target named by
 *  a runtime row, a tab, or running intent, first seen first. A service that has only ever
 *  run on its own folder has exactly one: `['']`. */
export function copyTargetsOf(
  serviceId: string,
  runtimeKeys: Iterable<string>,
  tabs: Iterable<{ service_id?: string | null; service_target?: string | null }>,
  runningTargets: string[] | undefined,
): string[] {
  const out = [''];
  const add = (t: string | null | undefined) => { if (t && !out.includes(t)) out.push(t); };
  for (const key of runtimeKeys) {
    const p = parseCopyKey(key);
    if (p.serviceId === serviceId) add(p.target);
  }
  for (const t of tabs) if (t.service_id === serviceId) add(t.service_target);
  for (const t of runningTargets ?? []) add(t);
  return out;
}

/** The write that records whether the human wants a copy up, or null when it already says
 *  so: `was_running` for the own folder, as always; `running_targets` for any other. */
export function intentPatch(
  service: Pick<Service, 'was_running' | 'running_targets'>,
  target: string,
  on: boolean,
): Pick<Service, 'was_running'> | Pick<Service, 'running_targets'> | null {
  if (!target) return (service.was_running ?? false) === on ? null : { was_running: on };
  const have = service.running_targets ?? [];
  if (have.includes(target) === on) return null;
  return { running_targets: on ? [...have, target] : have.filter((t) => t !== target) };
}

/** What comes back without anyone asking: on activation (`auto_start` or left running) or at
 *  launch (left running only), the own folder; and in both, every other copy left running. A
 *  shared service is never started here. */
export function dueCopies(
  service: Pick<Service, 'auto_start' | 'was_running' | 'running_targets' | 'shared_from'>,
  when: 'activation' | 'launch',
): { own: boolean; targets: string[] } {
  if (service.shared_from) return { own: false, targets: [] };
  const own = when === 'activation' ? (service.auto_start ?? true) || !!service.was_running : !!service.was_running;
  return { own, targets: (service.running_targets ?? []).filter(Boolean) };
}

/** Which copies to start, in order, when they come back unasked (`dueCopies`): the ones the
 *  human left running first, then the own folder for `auto_start` only while there is room
 *  for it under `copyRefusal`. A copy whose shell survived a window reload is still up, so it
 *  is not started but does take its room. Without that order a one-copy service moved to a
 *  branch came back on its own folder (auto_start won the race) and the branch was refused. A
 *  service that only ever ran on its own folder gets `['']` exactly when `dueCopies` says. */
export function restorePlan(
  service: Pick<Service, 'auto_start' | 'was_running' | 'running_targets' | 'shared_from' | 'command' | 'env'>,
  when: 'activation' | 'launch',
  survived: (target: string) => boolean,
): string[] {
  if (service.shared_from) return [];
  const room = runsManyCopies(service) ? MAX_COPIES : 1;
  const left = [...new Set([...(service.was_running ? [''] : []), ...dueCopies(service, when).targets])];
  const up = left.filter(survived);
  const out: string[] = [];
  for (const t of left) {
    if (survived(t)) continue;
    if (up.length + out.length >= room) break;
    out.push(t);
  }
  const autoOwn = when === 'activation' && (service.auto_start ?? true);
  if (autoOwn && !out.includes('') && !survived('') && up.length + out.length < room) out.push('');
  return out;
}

/** The intent a start of `target` records. A one-copy service is up in one place, so its
 *  intent names that one and clears the rest: two would race at the next launch and bring it
 *  back on the checkout it was moved away from. Null when nothing changes; otherwise only the
 *  fields that do, so the own folder's write is the one it always was. */
export function startIntent(
  service: Pick<Service, 'was_running' | 'running_targets' | 'command' | 'env'>,
  target: string,
): Partial<Pick<Service, 'was_running' | 'running_targets'>> | null {
  if (runsManyCopies(service)) return intentPatch(service, target, true);
  const patch: Partial<Pick<Service, 'was_running' | 'running_targets'>> = {};
  if ((service.was_running ?? false) !== (target === '')) patch.was_running = target === '';
  const have = service.running_targets ?? [];
  const want = target ? [target] : [];
  if (have.length !== want.length || have.some((t, i) => t !== want[i])) patch.running_targets = want;
  return Object.keys(patch).length ? patch : null;
}

/** What Run on ▸ / `restartService { on }` does to put a service on `to` (docs/hive.md §6.9).
 *  A copy "held" is one not stopped: up, starting, or crashed (its restart may still be armed,
 *  and its intent is still set), so a crashed copy is MOVED like a live one rather than left
 *  behind to restart beside the new one. `from` is the row the menu was opened on, if any. */
export function moveVerb(
  service: Pick<Service, 'command' | 'env'>,
  copies: { target: string; live: boolean; status: ServiceStatus }[],
  to: string,
  from: string | null,
): { verb: 'restart' } | { verb: 'retarget'; from: string } | { verb: 'start' } {
  const held = copies.filter((c) => c.live || c.status !== 'stopped');
  if (from !== null && from !== to && held.some((c) => c.target === from)) return { verb: 'retarget', from };
  if (held.some((c) => c.target === to)) return { verb: 'restart' };
  if (held.length > 0 && !runsManyCopies(service)) return { verb: 'retarget', from: (held.find((c) => c.live) ?? held[0]).target };
  return { verb: 'start' };
}

/** The row the store publishes to Rust for a copy (docs/stack.md §6.2). The own folder's row
 *  is exactly what it was before copies existed; another copy's also says where it runs. */
export function publishRow(
  key: string,
  r: { status: ServiceStatus; note: string | null; since: number | null; ptyId?: string | null; pid?: number | null; copy?: { cwd: string; label: string } | null },
): StackRuntimeRow {
  const { serviceId, target } = parseCopyKey(key);
  const row: StackRuntimeRow = { service_id: serviceId, status: r.status, note: r.note, since_ms: r.since };
  if (r.ptyId) row.pty_id = r.ptyId;
  if (r.pid != null) row.pid = r.pid;
  if (target) Object.assign(row, { target, cwd: r.copy?.cwd ?? '', label: r.copy?.label ?? '' });
  return row;
}

/** A service another workspace is running, as the Hive sheet's Stack step weighs it. */
export interface RunningElsewhere {
  name: string;
  workspace: string;
  command: string;
  cwd: string;
  port: number | null;
}

/** What importing a suggested definition into a Hive does (docs/hive.md §3 step 3): with
 *  `{port}` it runs a copy per branch; with a fixed port it runs one copy at a time — unless
 *  another workspace already runs the same command in the same folder on a known port, which
 *  the Hive would fight for, so it is refused and that service named. Rust (`import_stack`)
 *  re-checks the refusal against every window. */
export function importVerdict(
  row: { command: string; cwd: string; env?: [string, string][] },
  running: RunningElsewhere[],
): { kind: 'copies' | 'fixed' | 'refused'; detail: string } {
  if (runsManyCopies({ command: row.command, env: row.env ?? [] })) return { kind: 'copies', detail: 'a copy per branch, each on its own port' };
  const clash = running.find((r) => r.port != null && r.command.trim() === row.command.trim() && r.cwd === row.cwd);
  if (clash) {
    return { kind: 'refused', detail: `${clash.name} in ${clash.workspace} runs this on :${clash.port}. Add {port} to the command, or use the running one.` };
  }
  return { kind: 'fixed', detail: 'fixed port: runs on one branch at a time' };
}

/** A suggestion for the Hive sheet, as `suggest_stack` makes it. */
export interface StackOffer {
  name: string;
  command: string;
  cwd: string;
  source: string;
}

/** The running service and the suggestion are the same service: same command in the same
 *  folder, or the same name (which could not both be imported anyway). */
export function sameService(a: { name: string; command: string; cwd: string }, b: { name: string; command: string; cwd: string }): boolean {
  return (a.command.trim() === b.command.trim() && a.cwd === b.cwd) || normalizeTitle(a.name) === normalizeTitle(b.name);
}

/** Whether a service another workspace runs should be used from there by default (docs/hive.md
 *  §3 step 3, §6.8). Only infrastructure: one that is the repo's own code — it matches a
 *  suggestion from package.json, a Procfile or a recipe file, anything but compose — has to run
 *  per branch, and a reference could never be moved to one. */
export function sharesByDefault(running: { name: string; command: string; cwd: string }, offers: StackOffer[]): boolean {
  return !offers.some((o) => o.source !== 'compose' && sameService(running, o));
}

// ── Who may edit a definition (Hive spike 15) ──────────────────────────────────────

/** `updateService` fields that rewrite what runs. An agent sets them only on a service an
 *  agent defined; on the human's it may only report `port`, `url`, `ready` and `note`. */
export const DEFINITION_FIELDS = ['name', 'command', 'cwd', 'env', 'auto_start', 'restart', 'ready_pattern'] as const;

/** The human wrote it and no agent ever has: what a Hive worker may run, and what agents
 *  may not rewrite. */
export function isHumanDefined(service: Pick<Service, 'origin' | 'agent_edited'>): boolean {
  return service.origin !== 'agent' && !service.agent_edited;
}

/** The definition fields an agent's `updateService` call is refused, in the tool's order
 *  (empty when it may make them). */
export function refusedAgentEdits(service: Pick<Service, 'origin' | 'agent_edited'>, args: Record<string, unknown>): string[] {
  if (!isHumanDefined(service)) return [];
  return DEFINITION_FIELDS.filter((f) => args[f] !== undefined);
}

/** SIGINT (130) and a clean exit both mean "it stopped"; anything else crashed. */
export function exitIsCrash(code: number): boolean {
  return code !== 0 && code !== 130;
}

/** Whether another automatic restart is allowed: fewer than RESTART_CEILING inside the
 *  window. Pure, so it is testable without a clock. */
export function restartAllowed(restarts: number[], now: number): boolean {
  return restarts.filter((t) => now - t < RESTART_WINDOW_MS).length < RESTART_CEILING;
}

/** Delay before the next automatic restart, growing with the recent count. */
export function restartDelay(recentRestarts: number): number {
  return RESTART_BACKOFF_MS[Math.min(recentRestarts, RESTART_BACKOFF_MS.length - 1)];
}

// ── Endpoint detection (docs/stack.md §9) ──────────────────────────────────────────
//
// maiTerm reads a service's own output for the address it is serving on, so a port
// reaches the sidebar without an agent in the loop. Deliberately NOT socket sniffing:
// the PID is known, but asking the OS means a subprocess on a timer, permissions, and
// a process that opens three ports and a helper that opens two more.

/** Hosts a server prints to mean "every interface", which a browser cannot follow.
 *  Rewritten so the stored URL is one a human can actually click. */
const BROWSABLE: Record<string, string> = {
  '0.0.0.0': 'localhost',
  '[::]': 'localhost',
  '[::1]': 'localhost',
};

/** The host is restricted to loopback ON PURPOSE: a start-up banner routinely also
 *  carries a docs link or a network address, and only the loopback one is the thing
 *  this service is serving. */
const LOOPBACK = String.raw`localhost|127\.0\.0\.1|0\.0\.0\.0|\[::1\]|\[::\]`;

/** `http://localhost:5173/`, `➜  Local:   https://127.0.0.1:8443/` — what nearly every
 *  dev server prints. ANSI is stripped before this runs. */
const URL_RE = new RegExp(String.raw`\b(https?)://(${LOOPBACK})(?::(\d{1,5}))?`, 'i');
const URL_GLOBAL_RE = new RegExp(URL_RE.source, 'gi');

/** A line naming a port it did NOT get. Vite prints `Port 5173 is in use, trying another
 *  one...` and Next `⚠ Port 3000 is in use, trying 3001 instead.` — both BEFORE binding the
 *  port they actually take, so believing the first number in the output records the wrong
 *  one and then disarms the scan that would have found the right one. */
const REJECT_RE = /\b(?:in use|already|EADDRINUSE|unavailable|failed|failure|error|cannot|could not|couldn't|can't|retry|retrying|trying|instead)\b/i;

/** A serving verb is REQUIRED before a bare port. Without it `--port 5173` in a command
 *  line matches — and the pty echoes back the very line maiTerm typed to start the
 *  service, so the scan would otherwise match the start line against itself before the
 *  process has bound anything. `\bport\b` will not match inside "support". */
const PORT_WORD_RE = /\b(?:listening|serving|bound|available|accessible)\b[^\n]{0,40}?\bport\b\s*[:=]?\s*(\d{2,5})\b/i;

/** `listening on 0.0.0.0:4000`, `serving at :3000`. Same rule, same reason — and a bare
 *  `:3000` also matches a duration ("in 3:42") and a great deal else besides. */
const HOST_PORT_RE = /\b(?:listening|serving|bound)\b\s*(?:on|at)?\s*(?:[a-z0-9.\-]*|\[[0-9a-f:]*\]):(\d{2,5})\b/i;

export interface DetectedEndpoint {
  port: number;
  /** Only when the service announced a scheme — a bare port is not launchable. */
  url: string | null;
}

function validPort(n: number): boolean {
  return Number.isInteger(n) && n > 0 && n <= 65535;
}

function urlsInLine(line: string): DetectedEndpoint[] {
  const out: DetectedEndpoint[] = [];
  for (const m of line.matchAll(URL_GLOBAL_RE)) {
    const scheme = m[1].toLowerCase();
    const host = BROWSABLE[m[2].toLowerCase()] ?? m[2].toLowerCase();
    const port = m[3] ? Number(m[3]) : scheme === 'https' ? 443 : 80;
    if (!validPort(port)) continue;
    const implicit = port === (scheme === 'https' ? 443 : 80);
    out.push({ port, url: implicit ? `${scheme}://${host}` : `${scheme}://${host}:${port}` });
  }
  return out;
}

/** The endpoint a chunk of (ANSI-stripped) service output announces, or null.
 *
 *  Line by line, because a conflict warning and the real address routinely arrive in one
 *  chunk and only the line carrying the number decides whether to believe it. Two passes,
 *  so a URL anywhere in the chunk beats a bare port anywhere else: the URL carries the
 *  scheme, which is what makes it openable. */
export function detectEndpoint(text: string): DetectedEndpoint | null {
  const lines = text.split('\n').filter((l) => !REJECT_RE.test(l));
  for (const line of lines) {
    const hit = urlsInLine(line)[0];
    if (hit) return hit;
  }
  for (const line of lines) {
    for (const re of [PORT_WORD_RE, HOST_PORT_RE]) {
      const p = re.exec(line);
      if (p) {
        const port = Number(p[1]);
        if (validPort(port)) return { port, url: null };
      }
    }
  }
  return null;
}

/** Find a launchable loopback URL in `text` whose port matches `port`.
 *  Unlike `detectEndpoint`, scans every non-rejected line (and every URL on a line) so an
 *  earlier loopback URL on another port (e.g. a proxy target) cannot shadow the service's own. */
export function detectUrlForPort(text: string, port: number): string | null {
  if (!validPort(port)) return null;
  const lines = text.split('\n').filter((l) => !REJECT_RE.test(l));
  for (const line of lines) {
    for (const hit of urlsInLine(line)) {
      if (hit.port === port && hit.url) return hit.url;
    }
  }
  return null;
}

/** Whether an endpoint is something "Open in browser" can actually open. */
export function launchableUrl(service: Pick<Service, 'url'>): string | null {
  const url = service.url ?? null;
  return url && /^https?:\/\//i.test(url) ? url : null;
}

export interface ReadyPatternMatch {
  port: number | null;
  url: string | null;
}

function enclosingLines(text: string, index: number, length: number): string {
  const start = text.lastIndexOf('\n', index) + 1;
  const endPos = length > 0 ? index + length - 1 : index;
  const endIdx = text.indexOf('\n', endPos);
  if (endIdx !== -1 && endIdx < start) return '';
  return endIdx === -1 ? text.slice(start) : text.slice(start, endIdx);
}

/** Match a user/agent-supplied `ready_pattern` against an ANSI-stripped output probe and
 *  recover both port and launchable URL. Line-oriented detectors (`detectUrlForPort` /
 *  `detectEndpoint`) always run on full enclosing line(s) — never on a partial `m[0]` slice —
 *  so a pattern that stops before `:PORT` cannot truncate the URL to port 80/443 or drop
 *  `REJECT_RE` context on the same line. */
export function matchReadyPattern(pattern: RegExp, probe: string): ReadyPatternMatch | null {
  const m = pattern.exec(probe);
  if (!m) return null;
  const matchedLines = enclosingLines(probe, m.index, m[0].length);
  const rawGrouped = m.groups?.port ? Number(m.groups.port) : null;
  const grouped = rawGrouped !== null && validPort(rawGrouped) ? rawGrouped : null;
  if (grouped !== null) {
    const url = detectUrlForPort(matchedLines, grouped) ?? detectUrlForPort(probe, grouped);
    return { port: grouped, url };
  }
  const detected = detectEndpoint(matchedLines) ?? detectEndpoint(probe);
  if (!detected) return { port: null, url: null };
  const url = detected.url ?? detectUrlForPort(probe, detected.port);
  return { port: detected.port, url };
}

// ── Pre-start port conflict detection (b9c7d3ab) ───────────────────────────────────────

/** Extract an explicitly declared fixed port from a service's env or command line when no
 *  port was persisted or booked via `{port}`. Conservative: returns null unless a concrete
 *  port number is plainly named. */
export function portFromCommandOrEnv(command: string, env: [string, string][] = []): number | null {
  for (const [k, v] of env) {
    if (k === 'PORT' && /^\d+$/.test(v.trim())) {
      const p = Number(v.trim());
      if (validPort(p)) return p;
    }
  }
  const envPrefix = command.match(/(?:^|\s)PORT=(\d+)(?:\s|$)/);
  if (envPrefix) {
    const p = Number(envPrefix[1]);
    if (validPort(p)) return p;
  }
  const longPort = command.match(/(?:^|\s)--port(?:=|\s+)(\d+)(?:\s|$)/);
  if (longPort) {
    const p = Number(longPort[1]);
    if (validPort(p)) return p;
  }
  // Match standalone bind-address tokens (`php -S 127.0.0.1:8080`, `gunicorn -b 0.0.0.0:8000`,
  // `manage.py runserver 127.0.0.1:8000`, `--bind=127.0.0.1:1313`), never upstream/dependency URLs
  // (`DATABASE_URL=postgres://localhost:5432/dev`, `API_URL=http://localhost:4000`, `--proxy http://localhost:8000`).
  const words = shellWords(command);
  const UPSTREAM_FLAGS = new Set([
    '--proxy', '--target', '--upstream', '--backend', '--to', '--connect', '--database', '--db', '--redis', '--mysql',
  ]);
  for (let i = 0; i < words.length; i++) {
    const w = words[i];
    const bindFlagMatch = w.match(/^(?:--bind|--listen|--addr|--address|--host|-S|-b|-l)=(?:127\.0\.0\.1|localhost|0\.0\.0\.0|\[::1?\]):(\d+)$/);
    if (bindFlagMatch) {
      const p = Number(bindFlagMatch[1]);
      if (validPort(p)) return p;
      continue;
    }
    const bareMatch = w.match(/^(?:127\.0\.0\.1|localhost|0\.0\.0\.0|\[::1?\]):(\d+)$/);
    if (bareMatch) {
      const prev = i > 0 ? words[i - 1].toLowerCase() : '';
      if (!UPSTREAM_FLAGS.has(prev)) {
        const p = Number(bareMatch[1]);
        if (validPort(p)) return p;
      }
    }
  }
  const shortPort = command.match(/(?:^|\s)(?:-P|-p)\s+(\d+)(?:\s|$)/);
  if (shortPort) {
    const exec = commandExecutable(command);
    if (exec && /^(mysqld|mysqld_safe|postgres|postmaster|redis-server|uvicorn|gunicorn|rails|puma|http-server|serve|vite)$/.test(exec)) {
      const p = Number(shortPort[1]);
      if (validPort(p)) return p;
    }
  }
  return null;
}

/** Whether the resolved copy specifies a concrete port explicitly (via `{port}`, command flags,
 *  or env), rather than only carrying a previously observed `service.port`. */
export function hasExplicitPort(
  resolved: { port: number | null; command: string; env: [string, string][] },
): boolean {
  if (resolved.port != null && validPort(resolved.port)) return true;
  return portFromCommandOrEnv(resolved.command, resolved.env) != null;
}

const AUTO_PORT_RUNNERS = new Set([
  'vite', 'next', 'nuxt', 'astro', 'npm', 'pnpm', 'yarn', 'bun', 'npx', 'pnpx', 'storybook', 'parcel', 'svelte-kit',
]);

/** Whether a command is an auto-incrementing dev server / package runner that picks the next free
 *  port on its own when no explicit port or `--strictPort` flag is set. Used so a stale persisted
 *  `service.port` (e.g. Vite's 5173) does not block a second workspace from auto-starting on 5174. */
export function isAutoPortCommand(command: string): boolean {
  if (/(?:^|\s)--strict-?[pP]ort(?:\s|$)/.test(command)) return false;
  const bin = commandExecutable(command);
  return bin != null && AUTO_PORT_RUNNERS.has(bin);
}

/** The port a copy is expected to bind on start, used to check for an existing listener
 *  before launching (preventing crash-loops when an old daemon or foreign process holds it).
 *  Explicit ports (`{port}` booking or command/env flags) ALWAYS beat a stale persisted
 *  `service.port` so editing a service to a new port works immediately. */
export function expectedPortOf(
  service: Pick<Service, 'port' | 'command' | 'env'>,
  resolved: { port: number | null; command: string; env: [string, string][] },
  target = '',
): number | null {
  if (resolved.port != null && validPort(resolved.port)) return resolved.port;
  const explicit = portFromCommandOrEnv(resolved.command, resolved.env);
  if (explicit != null) return explicit;
  if (!target && service.port != null && validPort(service.port)) return service.port;
  return null;
}

/** Simple shell-word splitter for matching service commands against `ps` output. */
function shellWords(s: string): string[] {
  const out: string[] = [];
  let cur = '';
  let quote: '"' | "'" | null = null;
  for (let i = 0; i < s.length; i++) {
    const ch = s[i];
    if (quote) {
      if (ch === quote) quote = null;
      else cur += ch;
    } else if (ch === '"' || ch === "'") {
      quote = ch;
    } else if (/\s/.test(ch)) {
      if (cur) { out.push(cur); cur = ''; }
    } else {
      cur += ch;
    }
  }
  if (cur) out.push(cur);
  return out;
}

function basenameLower(token: string): string {
  const slash = Math.max(token.lastIndexOf('/'), token.lastIndexOf('\\'));
  const base = (slash >= 0 ? token.slice(slash + 1) : token).replace(/^-+/, '');
  return base.toLowerCase();
}

const WRAPPER_BINS = new Set(['env', 'exec', 'nohup', 'nice', 'command', 'sudo']);

/** Leading executable basename of a shell command, skipping leading VAR=VAL assignments and
 *  wrapper commands (`env`, `exec`, `nohup`, …). */
export function commandExecutable(command: string): string | null {
  const words = shellWords(command);
  let i = 0;
  while (i < words.length) {
    const w = words[i];
    if (/^[A-Za-z_][A-Za-z0-9_]*=/.test(w)) { i++; continue; }
    const b = basenameLower(w);
    if (WRAPPER_BINS.has(b)) {
      i++;
      while (i < words.length && words[i].startsWith('-')) i++;
      continue;
    }
    return b || null;
  }
  return null;
}

/** Canonical daemon family so wrapper-to-daemon launches (`mysqld_safe` → `mysqld`,
 *  `pg_ctl` → `postgres`, `php-fpm8.3` → `php-fpm`, `python3.12` → `python`) match cleanly. */
function canonicalDaemon(name: string): string {
  if (name === 'mysqld_safe' || name === 'mariadbd' || name === 'mysqld') return 'mysqld';
  if (name === 'pg_ctl' || name === 'postmaster' || name === 'postgres') return 'postgres';
  if (/^php-fpm[\d.]*$/.test(name)) return 'php-fpm';
  if (/^python[\d.]*$/.test(name)) return 'python';
  return name;
}

/** Extract distinctive path/config flag values (`--datadir`, `--defaults-file`, `-D`, `-c`) so
 *  two different instances of the same daemon (e.g. brew's mysqld vs a project's mysqld) are
 *  not mistaken for each other. */
function distinctiveFlagValues(command: string): Map<string, string> {
  const words = shellWords(command);
  const out = new Map<string, string>();
  for (let i = 0; i < words.length; i++) {
    const w = words[i];
    for (const flag of ['--datadir', '--defaults-file', '--config', '--socket']) {
      if (w.startsWith(`${flag}=`)) out.set(flag, w.slice(flag.length + 1).replace(/\/+$/, ''));
      else if (w === flag && i + 1 < words.length) out.set(flag, words[++i].replace(/\/+$/, ''));
    }
    if ((w === '-D' || w === '-c') && i + 1 < words.length) {
      out.set(w, words[++i].replace(/\/+$/, ''));
    }
  }
  return out;
}

/** Whether a live process listening on the service's port looks like a leftover copy of THIS
 *  service (offer Adopt / Stop & start) rather than an unrelated program (show clear notice). */
export function listenerMatchesService(
  serviceCommand: string,
  serviceCwd: string,
  listener: { pid: number; process: string; command: string },
): boolean {
  if (listener.pid <= 1) return false;
  const listenerBin = basenameLower(listener.command ? (shellWords(listener.command)[0] ?? listener.process) : listener.process);
  if (!listenerBin || listenerBin === 'aiterm' || listenerBin === 'maiterm' || listenerBin === 'ssh') return false;

  const svcBin = commandExecutable(serviceCommand);
  if (svcBin && canonicalDaemon(svcBin) === canonicalDaemon(listenerBin)) {
    const svcFlags = distinctiveFlagValues(serviceCommand);
    const lisFlags = distinctiveFlagValues(listener.command);
    for (const [flag, val] of svcFlags) {
      const other = lisFlags.get(flag);
      if (other && other !== val) return false;
    }
    return true;
  }

  // Wrapper runners (`npm run dev`, `pnpm dev`, `make dev`, etc.) whose child command line
  // explicitly references this service's working directory (e.g. `/repo/node_modules/.bin/vite`).
  const normCwd = serviceCwd.trim().replace(/\/+$/, '');
  if (normCwd.split('/').filter(Boolean).length >= 2 && listener.command) {
    const idx = listener.command.indexOf(normCwd);
    if (idx !== -1) {
      const after = listener.command[idx + normCwd.length];
      if (!after || after === '/' || /\s|['"]/.test(after)) return true;
    }
  }

  return false;
}

/** Human-readable one-line note for a pre-start port conflict. */
export function portConflictNote(
  port: number,
  listener: { pid: number; process: string },
  kind: 'leftover' | 'foreign',
): string {
  const proc = listener.process || 'another process';
  if (kind === 'leftover') {
    return `port ${port} already held by leftover ${proc} (pid ${listener.pid}) — adopt or stop it`;
  }
  return listener.pid > 0
    ? `port ${port} in use by ${proc} (pid ${listener.pid}), not started by maiTerm`
    : `port ${port} in use by ${proc}, not started by maiTerm`;
}


