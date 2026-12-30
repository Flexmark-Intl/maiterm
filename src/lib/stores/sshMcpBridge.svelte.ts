/**
 * SSH MCP Bridge — manages reverse SSH tunnels to expose local MCP tools
 * to Claude Code instances running on remote servers.
 *
 * Flow:
 * 1. TerminalPane detects SSH session (via getPtyInfo foreground_command)
 * 2. enableBridge() called → spawns reverse tunnel → writes lockfile via background SSH
 * 3. Claude Code on remote discovers lockfile → connects through tunnel → local MCP
 * 4. On tab close → disableBridge() → decrements ref count → kills tunnel if last
 */

import { remoteCodexAlias } from '$lib/tauri/codexShell';
import claudeRelay from '../../../src-tauri/resources/claude-h2.cjs?raw';
import * as commands from '$lib/tauri/commands';
import { splitWords, sshBridgeKey } from '$lib/utils/shellWords';
import { preferencesStore } from '$lib/stores/preferences.svelte';
import { dispatch } from '$lib/stores/notificationDispatch';
import { error as logError, info as logInfo } from '@tauri-apps/plugin-log';
import { setVariable } from '$lib/stores/triggers.svelte';
import { agentStateStore } from '$lib/stores/agentState.svelte';
import * as remoteAccount from '$lib/utils/remoteAccountToken';
import { countedListen as listen } from '$lib/utils/listenCounter';
import { AGENT_UPLOAD_DIR } from '$lib/utils/scpUpload';
import type { UnlistenFn } from '@tauri-apps/api/event';

/**
 * 'reconnecting' is a tunnel that died underneath a bridged tab and is being rebuilt
 * automatically (see queueReconnect). It short-circuits nothing: enableBridge treats it
 * like 'failed' and proceeds, so the scheduler and the term-title loop can both act on it.
 */
export type BridgeStatus = 'connected' | 'pending' | 'reconnecting' | 'failed';

export interface BridgeState {
  hostKey: string;
  remotePort: number;
  status: BridgeStatus;
  error?: string;
  /** The PTY the tab owned when bridged — what a later rebuild probes before spending a connection. */
  ptyId?: string;
}

/** Reactive map of tabId → bridge state. Svelte 5 $state for reactivity in TerminalTabs. */
let bridgeStates = $state<Map<string, BridgeState>>(new Map());

/** Per-tab event listeners for tunnel-down events from Rust. */
const tunnelListeners = new Map<string, UnlistenFn>();

/**
 * Remote ports for which we've already injected `export MAITERM_TAB_ID/PORT` into
 * the live shell, keyed by tabId. The env vars persist for the whole ssh session,
 * so injecting once is enough. Without this, a bridge whose remote setup keeps
 * timing out stays in 'failed' state and the term-title retry loop re-injects the
 * export line into the user's interactive shell on every prompt — visible spam.
 * Keyed by port so a genuine reconnect (new tunnel port) re-injects.
 */
const injectedEnvPort = new Map<string, number>();

/**
 * Tabs whose tunnel died, grouped by the host they were bridged to, waiting on an
 * automatic rebuild. A tunnel-down used to just clear the tab's state and stop; the
 * only thing that could bring the bridge back was the term-title retry loop, which is
 * driven by terminal output — and an IDLE agent tab produces none. So the tabs most
 * likely to be bridged were exactly the ones that could never recover on their own:
 * on 2026-09-08 a display-sleep reap took 27 tabs down across four hosts, 3 came back
 * (because their tabs happened to be reloaded), and nothing was attempted for the rest.
 */
interface DownHost {
  /** tabId → the PTY it owned when the tunnel dropped; gates the rebuild (see prune). */
  tabs: Map<string, string | undefined>;
  attempt: number;
  timer?: ReturnType<typeof setTimeout>;
  running: boolean;
}
const downHosts = new Map<string, DownHost>();

/**
 * Backoff schedule, ~4.6 minutes end to end. The first wait is deliberately ≥5s rather
 * than immediate: the far sshd still holds our old `-R` listener until it notices the
 * client is gone, and asking for that port back too soon fails "taken" and walks us onto
 * a different one — which a RUNNING agent, with MAITERM_PORT already fixed in its
 * environment, can never follow (its MCP would stay dead for the session's whole life).
 * A short pause is what lets the same port come back. Jittered per host so hosts that
 * died together do not re-authenticate in lockstep.
 */
const RECONNECT_DELAYS_MS = [5_000, 10_000, 20_000, 40_000, 80_000, 120_000];
/** Gap between tabs on one host during a pass — keeps N setup connections out of one second. */
const RECONNECT_TAB_STAGGER_MS = 300;

/**
 * Start listening for tunnel-down events from Rust for this tab.
 */
async function listenForTunnelDown(tabId: string): Promise<void> {
  // Already listening?
  if (tunnelListeners.has(tabId)) return;
  const unlisten = await listen(`ssh-tunnel-down-${tabId}`, () => {
    logInfo(`Received ssh-tunnel-down for tab ${tabId}`);
    // Drop the listener now; a successful rebuild registers a fresh one.
    cleanupListener(tabId);
    queueReconnect(tabId);
  });
  tunnelListeners.set(tabId, unlisten);
}

/** Park a tab whose tunnel died and make sure its host has a rebuild scheduled. */
function queueReconnect(tabId: string): void {
  const st = bridgeStates.get(tabId);
  if (!st) return;
  // The port may change on rebuild; a stale "already injected" record would then skip
  // the correction on a tab that needs it.
  injectedEnvPort.delete(tabId);
  bridgeStates = new Map(bridgeStates.set(tabId, { ...st, remotePort: 0, status: 'reconnecting', error: undefined }));
  const key = sshBridgeKey(st.hostKey);
  let host = downHosts.get(key);
  if (!host) {
    host = { tabs: new Map(), attempt: 0, running: false };
    downHosts.set(key, host);
  }
  host.tabs.set(tabId, st.ptyId);
  // An exhausted entry (see the give-up branch) getting a fresh tunnel-down means some
  // other path brought a tunnel back up and it died again — the host is reachable, so
  // it earns a fresh budget rather than one attempt and an immediate give-up.
  if (host.attempt >= RECONNECT_DELAYS_MS.length) host.attempt = 0;
  // One timer per host: the tunnel-down events for its tabs arrive within milliseconds.
  if (!host.timer && !host.running) scheduleHostReconnect(key);
}

function scheduleHostReconnect(hostKey: string, overrideDelayMs?: number): void {
  const host = downHosts.get(hostKey);
  if (!host) return;
  clearTimeout(host.timer);
  const base = overrideDelayMs ?? RECONNECT_DELAYS_MS[Math.min(host.attempt, RECONNECT_DELAYS_MS.length - 1)];
  const jittered = Math.round(base * (0.8 + Math.random() * 0.4));
  host.timer = setTimeout(() => {
    host.timer = undefined;
    void attemptHostReconnect(hostKey);
  }, jittered);
}

/**
 * A torn-down tab (logout, close, hop to another host) must leave every host's retry
 * set at once. Left in, it would be rebuilt against the host it was on when its tunnel
 * died — the title loop re-creates its state under the NEW host within seconds, and a
 * rebuild keyed on the old one then holds a tunnel to host1 for a shell sitting on
 * host2, writes host1's ~/.aiterm with this tab's identity, and shows a green bolt over
 * an agent that has no MCP at all.
 */
function forgetDownTab(tabId: string): void {
  for (const [hostKey, host] of downHosts) {
    if (!host.tabs.delete(tabId)) continue;
    if (host.tabs.size === 0 && !host.running) {
      clearTimeout(host.timer);
      downHosts.delete(hostKey);
    }
  }
}

async function attemptHostReconnect(hostKey: string): Promise<void> {
  const host = downHosts.get(hostKey);
  if (!host || host.running) return;
  host.running = true;
  try {
    // Prune before spending a connection: a tab healed by another path (the title loop
    // got there first), torn down meanwhile (logout / close — disableBridge removed its
    // state), or whose interactive ssh went with the tunnel. That last one matters most:
    // bridging follows the shell, so with no remote shell there is nothing to bridge, and
    // when the user reconnects, the title-driven path bridges the new session fresh.
    for (const [tabId, ptyId] of [...host.tabs]) {
      const st = bridgeStates.get(tabId);
      // A tab whose state now names a different host has moved on; whatever bridged it
      // there owns it. Rebuilding it here would re-point it at the host it left.
      if (!st || sshBridgeKey(st.hostKey) !== hostKey || st.status === 'connected') { host.tabs.delete(tabId); continue; }
      if (st.status !== 'pending' && ptyId && !(await isRemoteShellForeground(ptyId))) {
        // A replacement master may have inherited this tab. Release its
        // reference too, unless another path took over during the probe.
        if (bridgeStates.get(tabId) !== st) continue;
        await disableBridge(tabId);
        logInfo(`SSH MCP bridge: not reconnecting tab ${tabId} — its ssh session is gone`);
      }
    }
    if (host.tabs.size === 0) { downHosts.delete(hostKey); return; }

    host.attempt += 1;
    logInfo(`SSH MCP bridge: reconnect attempt ${host.attempt}/${RECONNECT_DELAYS_MS.length} to ${hostKey} for ${host.tabs.size} tab(s)`);
    // Sequential, not parallel: the first tab re-establishes the tunnel (one ssh auth) and
    // the rest join it through Rust's alive-pid fast path. Each still runs its own remote
    // setup connection, so stagger them — sshd's MaxStartups counts unauthenticated
    // connections per burst, and tripping it is how eca dropped us on Aug 25.
    let first = true;
    for (const [tabId, ptyId] of host.tabs) {
      if (!first) await new Promise(r => setTimeout(r, RECONNECT_TAB_STAGGER_MS));
      first = false;
      // Re-check right before spending the connection: an earlier tab's await is a window
      // in which this one can be torn down or re-bridged elsewhere.
      const args = bridgeStates.get(tabId)?.hostKey;
      if (!args || sshBridgeKey(args) !== hostKey) continue;
      // freshSsh=false: we did not watch this shell connect, so nothing is typed into it —
      // the remote already carries its env, and on an agent tab a write would land in chat.
      try { await enableBridge(tabId, args, ptyId); } catch { /* recorded as 'failed' */ }
      // A failed tunnel is shared by the whole group. Wait for the next
      // scheduled round instead of doing a full port walk per remaining tab.
      // A failed setup on a live tunnel only affects this tab.
      if (bridgeStates.get(tabId)?.status === 'failed' && !await commands.getSshTunnel(args).catch(() => null)) {
        break;
      }
    }

    // Count successes explicitly. Emptiness is NOT success: as each tab's ssh dies its
    // prompt-return calls disableBridge, which pulls it out of this set — so a host whose
    // every tab was torn down looks identical to one that fully recovered. On 2026-09-08
    // that logged "reconnected root@tokenserver" one line after "failed … Timeout", with
    // zero tabs actually re-bridged.
    let connected = 0;
    for (const tabId of [...host.tabs.keys()]) {
      const s = bridgeStates.get(tabId);
      if (!s || sshBridgeKey(s.hostKey) !== hostKey) { host.tabs.delete(tabId); continue; }
      if (s.status === 'connected') { host.tabs.delete(tabId); connected += 1; }
    }
    if (host.tabs.size === 0) {
      logInfo(connected > 0
        ? `SSH MCP bridge: reconnected ${hostKey} (${connected} tab(s))`
        : `SSH MCP bridge: nothing left to reconnect on ${hostKey} — its tabs were torn down`);
      downHosts.delete(hostKey);
      return;
    }
    if (host.attempt < RECONNECT_DELAYS_MS.length) {
      // enableBridgeInner leaves a lost attempt as 'failed'; while we still mean to retry,
      // show it as what it is rather than flashing red on every pass.
      for (const tabId of host.tabs.keys()) {
        const s = bridgeStates.get(tabId);
        if (s && sshBridgeKey(s.hostKey) === hostKey) bridgeStates.set(tabId, { ...s, status: 'reconnecting' });
      }
      bridgeStates = new Map(bridgeStates);
      scheduleHostReconnect(hostKey);
      return;
    }
    // Out of attempts. Leave the tabs 'failed' — the honest state — and say so ONCE per
    // host: enableBridgeInner suppresses its per-attempt toast for retries precisely so
    // that this is the only notification a host that will not come back produces.
    //
    // The entry itself STAYS, exhausted (no timer, attempt at the cap). It is the only
    // registry the display-wake edge reads: deleting it here would mean six attempts
    // burned during a long sleep leave the tabs exactly where they were before this
    // scheduler existed, with nothing for the wake to pull forward. A wake resets the
    // budget; so does a fresh tunnel-down (see queueReconnect).
    // A shared failure can end the round before some tabs get a turn.
    // Finish those indicators too, leaving independent pending starts alone.
    for (const tabId of host.tabs.keys()) {
      const s = bridgeStates.get(tabId);
      if (s?.status === 'reconnecting' && sshBridgeKey(s.hostKey) === hostKey) {
        bridgeStates.set(tabId, { ...s, status: 'failed' });
      }
    }
    bridgeStates = new Map(bridgeStates);
    const [firstTab] = host.tabs.keys();
    dispatch('MCP bridge down',
      `Could not reconnect to ${hostKey} after ${host.attempt} attempts — ${host.tabs.size} tab(s) affected`,
      'error', { tabId: firstTab });
  } finally {
    host.running = false;
  }
}

/**
 * Pull every host still waiting on a backoff timer forward to now. Called on the
 * display-wake edge: a reap that landed while the displays were dark was almost
 * certainly this machine stalling under App Nap, not the peer dying, so once we are
 * back there is nothing left to wait out. Hosts are staggered a little so that four
 * re-authentications do not land in the same second.
 */
export function retryDownBridgesNow(reason: string): void {
  let i = 0;
  for (const [hostKey, host] of downHosts) {
    if (host.running) continue;
    host.attempt = 0;
    scheduleHostReconnect(hostKey, 1_000 + i * 1_500);
    i += 1;
  }
  if (i > 0) logInfo(`SSH MCP bridge: ${reason} — retrying ${i} down host(s) now`);
}

function cleanupListener(tabId: string): void {
  const unlisten = tunnelListeners.get(tabId);
  if (unlisten) {
    unlisten();
    tunnelListeners.delete(tabId);
  }
}

/**
 * Extract host_key (user@host with non-standard flags) from a cleaned SSH command.
 * Input is already cleaned by cleanSshCommand() — e.g. "user@host" or "-p 2222 user@host"
 */
function extractHostKey(sshArgs: string): string {
  return sshArgs.trim();
}

/**
 * Whether this maiTerm has another (non-failed) bridged tab on the same host.
 * All tabs on one host share ONE reverse tunnel/port, so an env-less agent can't be
 * disambiguated — the shared `~/.aiterm` fallback would hand it a sibling tab's
 * identity (see buildSetupScript). Gates that file: write it only on a sole-tab host.
 * `excludeTabId` skips self (already in bridgeStates as 'pending' at the call site).
 */
function isSharedHost(hostKey: string, excludeTabId: string): boolean {
  for (const [id, state] of bridgeStates) {
    if (id === excludeTabId) continue;
    if (sshBridgeKey(state.hostKey) === sshBridgeKey(hostKey) && state.status !== 'failed') return true;
  }
  return false;
}

export { isInteractiveSshSession } from '$lib/tauri/commands';

/**
 * True when the tab's PTY currently has an interactive ssh session in the
 * foreground — the precondition for writing bridge setup / env-var commands
 * to the PTY. Writing when ssh has exited dumps the script into the LOCAL
 * shell, which clobbers local ~/.claude.json / ~/.claude/settings.json /
 * ~/.aiterm with remote-tunnel ports that are dead on this machine.
 */
export async function isRemoteShellForeground(ptyId: string): Promise<boolean> {
  try {
    // Foreground-only probe (no cwd lookup) — this runs right before the env-var
    // injection, which races the user's first keystrokes at the remote prompt.
    // ALWAYS fresh: this is the guard that keeps the export out of the LOCAL
    // shell, and the failure it prevents is caused by a *stale positive* — a
    // cached snapshot still showing the ssh that just exited. Reading that from
    // the 800ms poll cache is precisely how a remote-port export lands locally.
    const cmd = await commands.getPtyForeground(ptyId, true);
    return !!cmd && commands.isInteractiveSshSession(cmd);
  } catch {
    return false;
  }
}

/**
 * Setup-script lines that put the maiterm-tab mod (claude_code/claude_mod.rs) in
 * `REMOTE_CLAUDE_MOD_DIR`, which an ssh tab's shell names in CLAUDE_CODE_PLUGIN_DIRS
 * (`buildSshCommand`, the typed export). One folder per ACCOUNT, the same bytes from every
 * maiTerm of a build, like the rest of this script's per-account files.
 *
 * Each file is replaced only when its contents changed: a running Claude reloads the mod on
 * every write to that folder, and this script runs on every connect. Each is written OUTSIDE
 * the folder first (`.incoming.$$` in its parent, so two tabs' setups can't collide, and an
 * unchanged file costs the watched folder nothing), compared, and moved in whole only if it
 * differs.
 */
function claudeModFiles(files: [string, string][]): string[] {
  const out = ['__mod="$HOME/.maiterm/claude-mod/maiterm-tab"', 'mkdir -p "$__mod"', '__in="$HOME/.maiterm/claude-mod/.incoming.$$"'];
  for (const [rel, contents] of files) {
    // Our own constant paths; anything that could escape the quoting is not ours.
    if (!/^[A-Za-z0-9._/-]+$/.test(rel) || rel.includes('..')) continue;
    if (contents.includes('\nMAITERMMODEOF')) continue;
    const body = contents.endsWith('\n') ? contents : contents + '\n';
    const dir = rel.includes('/') ? rel.slice(0, rel.lastIndexOf('/')) : '';
    out.push(
      `mkdir -p "$__mod/${dir}"`,
      `cat > "$__in" << 'MAITERMMODEOF'\n${body}MAITERMMODEOF`,
      `if cmp -s "$__in" "$__mod/${rel}"; then rm -f "$__in"; else mv -f "$__in" "$__mod/${rel}"; fi`,
    );
  }
  return out;
}

// ── Proxied MCP servers on the host (docs/mcp-proxy.md §6) ──────────────────────────────────
//
// Placeholder entries like the `maiterm` one, merged by name and NEVER deleted: the account may
// be shared with other people's maiTerms, and a marker can't say which maiTerm wants an entry
// (it is the same for every maiTerm of a flavor), so removing one this maiTerm dropped would take
// it from a teammate still using it. One no longer served answers as an empty server. A name
// already held by an entry without the marker is the human's own and is left alone. An unchanged
// file is not rewritten.
const pythonProxy =
  'import json,sys,os\n' +
  'x=json.load(sys.stdin)\n' +
  'p=os.path.expanduser("~/.claude.json")\n' +
  'd=json.load(open(p)) if os.path.exists(p) else {}\n' +
  'm=d.setdefault("mcpServers",{})\n' +
  'mk=lambda e:(e.get("headers") or {}).get("x-maiterm-proxy") if isinstance(e,dict) else None\n' +
  'n0=json.dumps(m,sort_keys=True)\n' +
  'for n,e in x["set"].items():\n' +
  ' c=m.get(n)\n' +
  ' if c is None or mk(c):m[n]=e\n' +
  'if json.dumps(m,sort_keys=True)!=n0:open(p,"w").write(json.dumps(d,indent=2))';
const jqProxy =
  '.mcpServers |= (. // {})' +
  ' | reduce ($x.set|to_entries[]) as $w (.; if (.mcpServers[$w.key] == null) or (.mcpServers[$w.key].headers["x-maiterm-proxy"] != null) then .mcpServers[$w.key] = $w.value else . end)';

function escapeProxy(p: commands.MaitermSkillScripts['mcp_proxy'] | undefined): string {
  return JSON.stringify(p ?? { set: {} }).replace(/'/g, "'\\''");
}

/** The merge lines, reading `$__proxy`. Only an existing ~/.claude.json is touched: a host where
 *  Claude was never set up gets nothing. */
function proxyMergeLines(): string[] {
  return [
    'if command -v python3 >/dev/null 2>&1; then',
    "printf '%s' \"$__proxy\" | python3 -c '" + pythonProxy + "'",
    'elif command -v jq >/dev/null 2>&1; then',
    '[ -f ~/.claude.json ] && ' + "jq --argjson x \"$__proxy\" '" + jqProxy + "' ~/.claude.json > ~/.claude.json.tmp && mv ~/.claude.json.tmp ~/.claude.json",
    'fi',
  ];
}

/** One original SSH command per live route, even across alternate spellings. */
function connectedHosts(): string[] {
  const hosts = new Map<string, string>();
  for (const b of bridgeStates.values()) {
    if (b.status === 'connected') hosts.set(sshBridgeKey(b.hostKey), b.hostKey);
  }
  return [...hosts.values()];
}

/**
 * Merge the current proxied servers into every host bridged now (`mcp-proxy-entries-changed`),
 * so a server added or switched on in maiTerm reaches ssh hosts at once rather than at their
 * next reconnect. Each host once, however many of its tabs are bridged. Idempotent, so another
 * window doing the same is harmless.
 */
export async function refreshProxyEntries(): Promise<void> {
  const hosts = connectedHosts();
  if (hosts.length === 0) return;
  const claudeOn = preferencesStore.claudeCodeIde && preferencesStore.claudeCodeIdeSsh;
  const geminiOn = preferencesStore.geminiIde && preferencesStore.geminiIdeSsh;
  if (!claudeOn && !geminiOn) return;
  const parts: string[] = [];
  if (claudeOn) {
    const scripts = await commands.getMaitermSkillScripts();
    parts.push([`__proxy='${escapeProxy(scripts.mcp_proxy)}'`, ...proxyMergeLines()].join('\n'));
  }
  if (geminiOn) {
    parts.push(await commands.buildAgyProxyRefreshScript());
  }
  const script = parts.join('\n');
  await Promise.all(hosts.map(async (host) => {
    // The host key IS the ssh args (`extractHostKey`), so a bridge this window adopted from
    // another (a tab moved between windows) is reachable as well as one it set up itself.
    try {
      await commands.sshRunSetup(host, script);
    } catch (e) {
      logError(`SSH MCP bridge: proxied MCP entries on ${host}: ${e}`);
    }
  }));
}

/**
 * The remote settings writes this window has in flight per host: a connect's setup,
 * Deshittify and Agent Defaults scripts, or a refresh. They all read-modify-write the same
 * files there, so a refresh waits for what is in flight before it runs; otherwise it could
 * drop the hooks a connect just wrote, or land before a connect's run built from an older
 * record. Never rejects.
 */
const hostWrites = new Map<string, Promise<unknown>>();

/** Codex reads its screen choice at startup. The tunnel can be ready before
 * Agent Defaults has finished updating the remote config. */
export async function waitForCodexDefaults(tabId: string): Promise<void> {
  const bridge = bridgeStates.get(tabId);
  if (bridge) await hostWrites.get(sshBridgeKey(bridge.hostKey));
}

function noteHostWrites(args: string, work: Promise<unknown>): void {
  const hostKey = sshBridgeKey(args);
  // Joined with what is already there: two tabs connecting to one host both count.
  const done = Promise.all([hostWrites.get(hostKey), work.then(() => {}, () => {})]).then(() => {});
  hostWrites.set(hostKey, done);
  void done.then(() => { if (hostWrites.get(hostKey) === done) hostWrites.delete(hostKey); });
}

/**
 * Give every host bridged now the Agent Defaults as recorded (`agent-defaults-changed`), so a
 * setting ticked or changed in Preferences reaches hosts at once rather than at their next
 * connect (docs/agent-defaults.md §2.1). On each host it runs after the writes this window
 * already has in flight there (`hostWrites`). Runs are serialized: changes made while one is
 * in flight are covered by ONE more run, which builds its script from the record at that
 * time, so within this window the last change lands last. Not ordered against another
 * window's writes, nor against a connect whose setup scripts haven't started yet (it counts
 * from `noteHostWrites`, after its tunnel is up), nor against a connect that starts while a
 * refresh is running: each is a
 * few seconds' window, and the next connect or change sets the host right. An unticked
 * setting or the section switched off gives an empty script: nothing runs, and hosts keep
 * what they have.
 */
let agentDefaultsRun: Promise<void> | null = null;
let agentDefaultsAgain = false;

export function refreshAgentDefaults(): Promise<void> {
  if (agentDefaultsRun) {
    agentDefaultsAgain = true;
    return agentDefaultsRun;
  }
  agentDefaultsRun = (async () => {
    do {
      agentDefaultsAgain = false;
      const hosts = connectedHosts();
      if (hosts.length === 0) continue;
      let script: string;
      try {
        script = await commands.buildAgentDefaultsSetupScript();
      } catch (e) {
        logError(`SSH MCP bridge: Agent Defaults script: ${e}`);
        continue;
      }
      if (!script.trim()) continue;
      await Promise.all(hosts.map((host) => {
        const before = hostWrites.get(sshBridgeKey(host));
        const run = (async () => {
          await before;
          try {
            await commands.sshRunSetup(host, script);
          } catch (e) {
            logError(`SSH MCP bridge: Agent Defaults on ${host}: ${e}`);
          }
        })();
        noteHostWrites(host, run);
        return run;
      }));
    } while (agentDefaultsAgain);
  })().finally(() => { agentDefaultsRun = null; });
  return agentDefaultsRun;
}

/**
 * Build a shell script for background SSH execution.
 * This runs as a non-interactive command, not through the user's PTY.
 * Sets up: lockfile, MCP entry in ~/.claude.json, hooks in ~/.claude/settings.json.
 */
function buildSetupScript(
  remotePort: number,
  authToken: string,
  tabId: string,
  scripts: commands.MaitermSkillScripts,
  sharedHost: boolean,
): string {
  const lockContent = JSON.stringify({
    pid: 0,  // Background SSH — no persistent PID on remote
    transport: 'ws',
    authToken,
    serverPort: remotePort,
    ideName: 'maiTerm',
    ideVersion: '1.0',
    workspaceFolders: [],
  });

  // Escape single quotes for shell
  const escapedLockContent = lockContent.replace(/'/g, "'\\''");

  // MCP entry for ~/.claude.json registration. EVERY VALUE IS UNEXPANDED ON PURPOSE.
  //
  // ~/.claude.json holds ONE `mcpServers.maiterm` entry per remote ACCOUNT, shared by every
  // tab bridged to that host — and, since nothing arbitrates it, by every maiTerm on every
  // machine that bridges to that account. Any concrete value here belongs to whoever wrote
  // last: a baked tab id hands one tab's identity to its siblings, and a baked port and token
  // point the whole account at one instance's tunnel, so when that tunnel goes, so does
  // everyone's MCP.
  //
  // Written as placeholders instead, the entry is the same bytes from every instance and
  // overwriting it is a no-op. Each agent resolves it from its own shell environment, which
  // is per-tab and cannot be clobbered by anyone. Verified on a live remote: the `url`
  // expands as well as the headers, the connection uses the expanded port (not just the
  // display), and a wrong `${MAITERM_AUTH}` is rejected — so both are really in play.
  //
  // The cost is that an env-less shell (tmux, su, an ssh the user typed themselves) sends the
  // literal placeholder and cannot connect at all, where before it reached whichever maiTerm
  // wrote last. That is a downgrade only in appearance: on a contended account the port it
  // used to reach was frequently a dead one belonging to another machine.
  const mcpEntry = JSON.stringify({
    type: 'sse',
    url: 'http://127.0.0.1:${MAITERM_PORT}/sse',
    headers: {
      'x-claude-code-ide-authorization': '${MAITERM_AUTH}',
      'x-maiterm-tab': '${MAITERM_TAB_ID}',
    },
  });
  // Escape for single-quoted shell string
  const escapedMcpEntry = mcpEntry.replace(/'/g, "'\\''");

  const escapedProxy = escapeProxy(scripts.mcp_proxy);

  // ── Hooks registration ──
  // Build hooks data for ~/.claude/settings.json on the remote. Like the MCP entry above,
  // this file is a per-ACCOUNT singleton, so every hook here is a COMMAND hook reading
  // $MAITERM_PORT / $MAITERM_AUTH / $MAITERM_TAB_ID rather than an http hook naming a port.
  //
  // Command hooks are the only kind that can: an http hook's url and headers do NOT expand
  // ${VAR} (a header resolves to an empty string — silent and destructive), which is why the
  // hooks half of this file looked unfixable. A command hook runs in the tab's own shell and
  // simply reads the environment, so the file becomes the same bytes from every instance.
  //
  // Two things fall out. `?tab_id=` is now on EVERY event, not just SessionStart — an http
  // hook could never carry it — so events no longer have to be matched to a tab through the
  // pending pool. And there are no http hooks left to allow, so `allowedHttpHookUrls` (which
  // was itself contended, being a single list each instance rewrote) disappears.
  //
  // Kept in the foreground rather than backgrounded with `&`: the server returns nothing for
  // these events, so a reply is not what we are waiting for, but ORDER matters — tab state is
  // derived from the sequence (UserPromptSubmit → PreToolUse → PostToolUse → Stop), and
  // detached curls can finish out of order. The cost over an http hook is a fork, against a
  // POST both kinds have to make anyway.
  const hookPost =
    "curl -s -o /dev/null --connect-timeout 2 --max-time 4 " +
    "-H \"x-claude-code-ide-authorization: $MAITERM_AUTH\" -H 'content-type: application/json' ";
  const hooksUrlExpr = "\"http://127.0.0.1:$MAITERM_PORT/hooks?tab_id=$MAITERM_TAB_ID\"";

  // Every hook starts the same way: recover the identity from ~/.aiterm when the shell has
  // none (tmux/su), then fall through silently unless we know BOTH which maiTerm to reach and
  // which tab is asking. Without the port there is nowhere to send it; without the tab id the
  // event cannot be attributed, and a misattributed event is worse than a missing one.
  const recoverEnv = "{ [ -z \"$MAITERM_TAB_ID\" ] && [ -f ~/.aiterm ] && . ~/.aiterm; } 2>/dev/null; ";
  const knowsWhere = "[ -n \"$MAITERM_PORT\" ] && [ -n \"$MAITERM_TAB_ID\" ] && { ";
  const hookGate = recoverEnv + knowsWhere;
  // Where the maiterm-tab mod runs (the bridge copies it here and the tab's shell points
  // CLAUDE_CODE_PLUGIN_DIRS at it), it sends every one of these events itself, ahead of these
  // hooks, and the server drops their copies (hooks_handler: the same event, from the mod,
  // moments ago). So the others keep posting — should the mod stop, nothing goes missing —
  // and only SessionStart stands down under it, as the local one does (lockfile.rs): its reply
  // is the priming, which the mod already put in the session's context.
  const sessionGate = recoverEnv + "[ -z \"$MAITERM_VIA_MOD\" ] && " + knowsWhere;

  // The generic event hook: forward stdin verbatim, ignore the reply.
  // `--data-binary @-` streams the payload straight through — nothing here needs to read it.
  const eventCmd = hookGate + hookPost + "--data-binary @- " + hooksUrlExpr + " 2>/dev/null; } || true";

  // PreModelSwitch is the other event whose reply matters: the server answers `allow`, which
  // skips Claude's "Switch model?" confirm, and Claude reads it from this hook's stdout. So the
  // generic hook without `-o /dev/null`. An unreachable server prints nothing, and Claude simply
  // asks as it always did. Keeps the POST marker, so the settings merge still knows it as ours.
  const replyCmd =
    hookGate +
    "curl -s --connect-timeout 2 --max-time 4 " +
    "-H \"x-claude-code-ide-authorization: $MAITERM_AUTH\" -H 'content-type: application/json' " +
    "--data-binary @- " + hooksUrlExpr + " 2>/dev/null; } || true";

  // SessionStart is the one event whose REPLY matters, so it cannot use the generic hook: it
  // asks for `&prime=1` and echoes what comes back, which is how the standing instructions the
  // server tailors to this tab reach the model. Everything else gets StatusCode::OK and an
  // empty body.
  //
  // It captures stdin ONCE (`cat` is not re-readable) and re-uses it for both the session-id
  // extraction and the POST. Mirrors the local hook in lockfile.rs build_our_hooks — keep the
  // two in step. --max-time is mandatory here above all: this URL IS a reverse tunnel, and a
  // zombie tunnel port accepts the connect then never answers.
  // NOTE: no apostrophes inside the single-quoted echo string — one would close the quote.
  // Uses double-quoted JS strings so `${}` is not read as template interpolation.
  const sessionStartCmd =
    sessionGate +
    "MAITERM_IN=$(cat); " +
    "MAITERM_SID=$(printf '%s' \"$MAITERM_IN\" | sed -n 's/.*\"session_id\" *: *\"\\([^\"]*\\)\".*/\\1/p' | head -1); " +
    // §6.1: report env presence only (never values) so maiTerm can catch a dropped token or a
    // higher-precedence env var on the remote host outranking CLAUDE_CODE_OAUTH_TOKEN.
    "MAITERM_AE=\"tok=0\"; [ -n \"${CLAUDE_CODE_OAUTH_TOKEN:-}\" ] && MAITERM_AE=\"tok=1\"; " +
    "case \"${CLAUDE_CODE_USE_BEDROCK:-}\" in 1|[tT][rR][uU][eE]) MAITERM_AE=\"$MAITERM_AE,CLAUDE_CODE_USE_BEDROCK\";; esac; " +
    "case \"${CLAUDE_CODE_USE_VERTEX:-}\" in 1|[tT][rR][uU][eE]) MAITERM_AE=\"$MAITERM_AE,CLAUDE_CODE_USE_VERTEX\";; esac; " +
    "case \"${CLAUDE_CODE_USE_FOUNDRY:-}\" in 1|[tT][rR][uU][eE]) MAITERM_AE=\"$MAITERM_AE,CLAUDE_CODE_USE_FOUNDRY\";; esac; " +
    "[ -n \"${ANTHROPIC_AUTH_TOKEN:-}\" ] && MAITERM_AE=\"$MAITERM_AE,ANTHROPIC_AUTH_TOKEN\"; " +
    "[ -n \"${ANTHROPIC_API_KEY:-}\" ] && MAITERM_AE=\"$MAITERM_AE,ANTHROPIC_API_KEY\"; " +
    "MAITERM_PRIME=$(curl -s --connect-timeout 2 --max-time 4 " +
    "-H \"x-claude-code-ide-authorization: $MAITERM_AUTH\" -H 'content-type: application/json' " +
    "--data-binary \"$MAITERM_IN\" " +
    "\"http://127.0.0.1:$MAITERM_PORT/hooks?tab_id=$MAITERM_TAB_ID&prime=1&auth_env=$MAITERM_AE\" 2>/dev/null); " +
    "printf '%s%s\\n' 'Your maiTerm tab ID is '\"$MAITERM_TAB_ID\"'. Your session ID is '\"$MAITERM_SID\"'. " +
    "maiTerm already knows this tab and session; you do NOT need to initialize. Only if a maiTerm tool answers that it does not know your tab, call the maiterm initSession tool with this tabId and sessionId to re-bind.' \"$MAITERM_PRIME\"; " +
    "} || true";

  // SessionEnd needs no special case any more. It used to be the only other hook that ran in
  // the tab's shell, because only such a hook can say WHICH tab ended — the thing that lets the
  // server clear the right mapping when a reload clone shares the original's session id. Now
  // every event carries its tab, so the generic hook says it for all of them.
  // NOTE: keep all of these pure ASCII (they are decoded by the remote python3 under the ssh locale).
  const commandHook = (command: string) => ({ matcher: "", hooks: [{ type: "command", command, timeout: 5 }] });
  const eventHook = commandHook(eventCmd);

  const hooksData = JSON.stringify({
    hooks: {
      SessionStart: [commandHook(sessionStartCmd)],
      SessionEnd: [eventHook],
      Notification: [eventHook],
      Stop: [eventHook],
      UserPromptSubmit: [eventHook],
      PreToolUse: [eventHook],
      PostToolUse: [eventHook],
      // Mirrors lockfile.rs build_our_hooks: what the permission-prompt ledger needs — which
      // call asks, and the ends that would otherwise leave a call in flight forever.
      PermissionRequest: [eventHook],
      PostToolUseFailure: [eventHook],
      PreModelSwitch: [commandHook(replyCmd)],
      SubagentStop: [eventHook],
      PreCompact: [eventHook],
      // A turn that ends in an API error (an expired login) sends this instead of Stop.
      StopFailure: [eventHook],
    },
  });
  const escapedHooksData = hooksData.replace(/'/g, "'\\''");

  // Python script to merge hooks into ~/.claude/settings.json.
  // Removes ALL maiTerm-related hook entries (stale or current), then adds only ours.
  //
  // That sweep used to be how one instance destroyed another's config rather than merely
  // overwriting it. It is safe now for the reason the rest of this file is: what we add back
  // is byte-identical to what any other maiTerm would add, so removing theirs and writing ours
  // leaves the file exactly as it was. It still earns its keep against hooks from OLD builds,
  // which named a port and are now dead weight.
  //
  // allowedHttpHookUrls is stripped and not rewritten: with no http hooks left there is
  // nothing to allow, and the list was itself a contended singleton — one array that every
  // instance rewrote with its own port. Drop the key when it empties rather than leaving [].
  // No single quotes in the python code (shell wraps it in single quotes).
  const pythonHooks =
    'import json,sys,os,re\n' +
    'h=json.load(sys.stdin)\n' +
    'p=os.path.expanduser("~/.claude/settings.json")\n' +
    's=json.load(open(p)) if os.path.exists(p) else {}\n' +
    'def is_aiterm(e):\n' +
    ' for hk in e.get("hooks",[]):\n' +
    '  u=hk.get("url","")\n' +
    '  if re.search(r"127\\.0\\.0\\.1:\\d+/hooks",u):return True\n' +
    '  if hk.get("type")=="command" and "AITERM" in hk.get("command",""):return True\n' +
    ' return False\n' +
    // Events newer than the rest go in only if EVERY Claude on this host knows them (lockfile.rs
    // NEWER_HOOK_EVENTS, same list, same evidence: the name in the Claude executable; every,
    // because a tab runs whichever `claude` its shell finds). An event a Claude doesn't know
    // opens a "Settings Warning" dialog on every launch. Ones not known are also taken OUT, so
    // a host an earlier build wrote them to is repaired. No Claude found means none of them.
    'import shutil\n' +
    'NEWER=["PreModelSwitch","StopFailure"]\n' +
    'def claude_bins():\n' +
    ' c=[shutil.which("claude")]+[os.path.expanduser(x) for x in ["~/.local/bin/claude","~/bin/claude","~/.bun/bin/claude","~/.volta/bin/claude","~/.npm-global/bin/claude"]]+["/opt/homebrew/bin/claude","/usr/local/bin/claude","/usr/bin/claude"]\n' +
    ' return sorted(set(os.path.realpath(x) for x in c if x and os.path.isfile(x)))\n' +
    'def known_all():\n' +
    ' bins=claude_bins()\n' +
    ' if not bins:return set()\n' +
    ' k=set(NEWER)\n' +
    ' for b in bins:k&=known(b)\n' +
    ' return k\n' +
    'def known(path):\n' +
    ' got=set()\n' +
    ' if not path:return got\n' +
    ' want=[n.encode() for n in NEWER];tail=b""\n' +
    // A copy we can see but not read (a root-only install) knows nothing, rather than raising
    // and aborting the whole merge, which would leave the host with no hooks at all.
    ' try:\n' +
    '  with open(path,"rb") as f:\n' +
    '   while len(got)<len(want):\n' +
    '    b=f.read(8<<20)\n' +
    '    if not b:break\n' +
    '    buf=tail+b\n' +
    '    for n in want:\n' +
    '     if n in buf:got.add(n.decode())\n' +
    '    tail=buf[-32:]\n' +
    ' except OSError:\n' +
    '  return set()\n' +
    ' return got\n' +
    'k=known_all()\n' +
    'for ev in NEWER:\n' +
    ' if ev in k:continue\n' +
    ' h["hooks"].pop(ev,None)\n' +
    ' kept=[e for e in s.get("hooks",{}).get(ev,[]) if not is_aiterm(e)]\n' +
    ' if kept:s["hooks"][ev]=kept\n' +
    ' else:s.get("hooks",{}).pop(ev,None)\n' +
    'for ev,entries in h["hooks"].items():\n' +
    ' existing=[e for e in s.get("hooks",{}).get(ev,[]) if not is_aiterm(e)]\n' +
    ' existing.extend(entries)\n' +
    ' s.setdefault("hooks",{})[ev]=existing\n' +
    'a=[u for u in s.get("allowedHttpHookUrls",[]) if not re.search(r"127\\.0\\.0\\.1:\\d+/hooks",u)]\n' +
    'if a:\n' +
    ' s["allowedHttpHookUrls"]=a\n' +
    'else:\n' +
    ' s.pop("allowedHttpHookUrls",None)\n' +
    // The folder maiTerm uploads files and screenshots into is a working directory for every
    // Claude here. Without it, a host whose settings say blockReadsOutsideWorkingDirectories
    // (Claude writes that when someone answers "block" to auto mode's one-time question) refuses
    // to read anything the human sends, and nothing said in chat lifts it. Measured on Claude
    // 2.1.353: the block honours additionalDirectories in THIS file and --add-dir at launch, but
    // not a Read() allow rule, not /add-dir mid-session, and not a project's local settings.
    // A folder that does not exist yet is harmless. Added only: never removed, never reordered.
    'pm=s.get("permissions")\n' +
    'if pm is None:pm=s["permissions"]={}\n' +
    'if isinstance(pm,dict):\n' +
    ' ad=pm.get("additionalDirectories")\n' +
    ' if ad is None:ad=pm["additionalDirectories"]=[]\n' +
    ' if isinstance(ad,list) and "' + AGENT_UPLOAD_DIR + '" not in ad:ad.append("' + AGENT_UPLOAD_DIR + '")\n' +
    'open(p,"w").write(json.dumps(s,indent=2))';

  // Build script with newline separators (semicolons after `do`/`then`/`else` are syntax errors).
  // All JSON data is passed via shell variables to avoid quoting issues with python/jq.
  const script = [
    // Store JSON in shell variables to avoid nested quote hell
    `__lock='${escapedLockContent}'`,
    `__mcp='${escapedMcpEntry}'`,
    `__proxy='${escapedProxy}'`,
    `__hooks='${escapedHooksData}'`,
    // Stale lockfile cleanup — uses curl to verify the server responds with HTTP.
    // /dev/tcp is unreliable with ControlMaster: dead tunnels appear alive because
    // the master keeps old port forwardings open even after the bridge process exits.
    // Use `find` instead of `~/.claude/ide/*.lock` so an empty or missing directory
    // never triggers zsh NOMATCH when pasted into an interactive remote zsh tab.
    'if [ -d ~/.claude/ide ]; then',
    'find ~/.claude/ide -maxdepth 1 -name \'*.lock\' -type f 2>/dev/null | while IFS= read -r __f; do',
    'grep -q aiTerm "$__f" 2>/dev/null || continue',
    '__p=$(grep -o \'"serverPort":[0-9]*\' "$__f" 2>/dev/null | grep -o \'[0-9]*\')',
    '__t=$(grep -o \'"authToken":"[^"]*"\' "$__f" 2>/dev/null | cut -d\'"\'  -f4)',
    '[ -n "$__p" ] && [ "$__p" != "' + remotePort + '" ] && {',
    // --max-time bounds the TOTAL request: a zombie reverse-tunnel port (kept
    // listening by a dead ControlMaster) accepts the TCP connect but never answers,
    // so --connect-timeout alone lets curl block on the response read forever —
    // which hangs this whole setup script until ssh_run_setup's 30s timeout, wedging
    // the bridge in 'failed'. With --max-time it returns 000 → the lock is pruned.
    '__code=$(curl -s -o /dev/null -w "%{http_code}" --connect-timeout 2 --max-time 4 -X POST -H "x-claude-code-ide-authorization: $__t" "http://127.0.0.1:$__p/hooks" 2>/dev/null)',
    '[ "$__code" = "000" ] || [ "$__code" = "" ] && rm -f "$__f"',
    '} 2>/dev/null',
    'done',
    'fi',
    // Write lockfile
    'mkdir -p ~/.claude/ide',
    `printf '%s' "$__lock" > ~/.claude/ide/${remotePort}.lock`,
    // Register MCP in ~/.claude.json + hooks in ~/.claude/settings.json
    'if command -v python3 >/dev/null 2>&1; then',
    'printf \'%s\' "$__mcp" | python3 -c \'import json,sys,os; e=json.load(sys.stdin); p=os.path.expanduser("~/.claude.json"); d=json.load(open(p)) if os.path.exists(p) else {}; m=d.setdefault("mcpServers",{}); m["maiterm"]=e; m.pop("aiterm",None); open(p,"w").write(json.dumps(d,indent=2))\'',
    "printf '%s' \"$__hooks\" | python3 -c '" + pythonHooks + "'",
    'elif command -v jq >/dev/null 2>&1; then',
    '[ -f ~/.claude.json ] || echo \'{}\' > ~/.claude.json',
    'jq --argjson entry "$__mcp" \'.mcpServers.maiterm = $entry | del(.mcpServers.aiterm)\' ~/.claude.json > ~/.claude.json.tmp && mv ~/.claude.json.tmp ~/.claude.json',
    'else',
    '[ -f ~/.claude.json ] || echo \'{}\' > ~/.claude.json',
    'fi',
    // Proxied MCP servers, after the file is known to exist.
    ...proxyMergeLines(),
    // Per-ACCOUNT fallback for env-less shells (tmux/su) so hooks still know their
    // tab. The file is shared by every bridge to this account: on a host where this
    // maiTerm has multiple bridged tabs it would hand a sibling tab's identity to any
    // env-less agent (session/tab identity cross-pollution), so write it only when this
    // tab is the sole bridge to the host; on shared hosts remove it (also scrubs stale
    // pre-fix files) and let those agents fail closed to a visible "needs init".
    // 0600: it now carries the auth token as well as the identity, and the account may be
    // shared with other humans on the box.
    sharedHost
      ? 'rm -f ~/.aiterm'
      : `printf 'export MAITERM_TAB_ID=${tabId}\\nexport MAITERM_PORT=${remotePort}\\nexport MAITERM_AUTH=${authToken}\\n' > ~/.aiterm && chmod 600 ~/.aiterm`,
    // Install /maiterm skill on the remote (drop any legacy /aiterm one)
    'rm -rf ~/.claude/skills/aiterm',
    'mkdir -p ~/.claude/skills/maiterm',
    "cat > ~/.claude/skills/maiterm/SKILL.md << 'SKILLEOF'\n" +
    // Single source of truth: the SKILL.md body comes from the bundled resource
    // (get_maiterm_skill_scripts), identical to the local install — no drift.
    scripts.skill_md +
    'SKILLEOF',
    // The /maiterm-statusline skill and its helper scripts, so it works in remote
    // (SSH-bridged) Claude sessions too. The scripts used to live in maiterm/bin/.
    'rm -rf ~/.claude/skills/maiterm/bin',
    'mkdir -p ~/.claude/skills/maiterm-statusline/bin',
    "cat > ~/.claude/skills/maiterm-statusline/SKILL.md << 'MAITERMSLSKILLEOF'\n" +
    scripts.statusline_skill_md +
    'MAITERMSLSKILLEOF',
    "cat > ~/.claude/skills/maiterm-statusline/bin/setup-statusline.sh << 'MAITERMSETUPEOF'",
    scripts.setup_statusline,
    'MAITERMSETUPEOF',
    "cat > ~/.claude/skills/maiterm-statusline/bin/statusline-command.sh << 'MAITERMPAYLOADEOF'",
    scripts.statusline_command,
    'MAITERMPAYLOADEOF',
    'chmod +x ~/.claude/skills/maiterm-statusline/bin/setup-statusline.sh ~/.claude/skills/maiterm-statusline/bin/statusline-command.sh',
    ...claudeModFiles(scripts.claude_mod),
    // Opt-in only. No change to the account's MCP URLs or other tabs' environment.
    '__relay="$HOME/.maiterm/claude-h2.cjs"',
    `cat > "$__relay.$$" <<'MAITERM_RELAY_EOF'\n${claudeRelay}\nMAITERM_RELAY_EOF`,
    'if cmp -s "$__relay.$$" "$__relay"; then rm -f "$__relay.$$"; else mv -f "$__relay.$$" "$__relay"; fi',
  ];

  return script.join('\n');
}

/** Fixed for the launch, so asked once. A failed ask reads as no refusal: Rust still refuses. */
let bridgeRefusalAsk: Promise<string | null> | null = null;
function bridgeRefusal(): Promise<string | null> {
  bridgeRefusalAsk ??= commands.getSshBridgeRefusal().then((why) => {
    if (why) logInfo(`SSH MCP bridge off: ${why}`);
    return why;
  }, () => null);
  return bridgeRefusalAsk;
}

/** In-flight enableBridge attempts, keyed by tab. */
const inFlightBridges = new Map<string, { epoch: number; attempt: Promise<boolean> }>();
/** Tabs whose bridge was disabled, until they are bridged again. Not one moved to another window. */
const tornDown = new Set<string>();

/** Bumped on every teardown so an in-flight setup can tell it was superseded. */
const bridgeEpoch = new Map<string, number>();

/**
 * Enable the MCP bridge for an SSH tab.
 * Spawns (or reuses) a reverse tunnel, writes lockfile + hooks via background SSH,
 * and injects MAITERM_TAB_ID / MAITERM_PORT env vars into the remote shell.
 *
 * Concurrent calls for the same tab JOIN the in-flight attempt. That's load-bearing
 * for ORDERING, not just efficiency: the restore path awaits this and then sends
 * `claude --resume …`. A tab coming back after a restart gets two callers — the
 * restore poll and the title event fired by the remote's login prompt — and whichever
 * lost the race used to return instantly on the other's 'pending' status. The resume
 * then fired while the injection was still pending, so the export landed as literal
 * text inside the agent's TUI instead of its shell. Joining makes "bridge is up (and
 * injected)" a real precondition for everything sequenced after it.
 *
 * @param ptyId — if provided, the PTY the tab owns.
 * @param freshSsh — the caller OBSERVED this ssh session start (a non-ssh foreground, then
 *   ssh), so the remote end is a shell sitting at a prompt. Only then may env vars be typed
 *   into the live PTY. Without it we could be writing into whatever has taken the remote shell
 *   over since — which, on an agent tab, means the export appears in the agent's chat and the
 *   trailing newline sends it. maiTerm-initiated sessions pass `false`: buildSshCommand already
 *   baked the tab id into their remote command, so there is nothing to type.
 */
export function enableBridge(tabId: string, sshArgs: string, ptyId?: string, freshSsh = false, bakedPort?: number): Promise<boolean> {
  // One torn down since it started ends in nothing, up to a minute from now (a tunnel that keeps
  // dying waits before its next login): the caller has a new ssh, and needs an attempt of its own.
  const epoch = bridgeEpoch.get(tabId) ?? 0;
  const inflight = inFlightBridges.get(tabId);
  if (inflight?.epoch === epoch) return inflight.attempt;
  tornDown.delete(tabId);
  const attempt = enableBridgeInner(tabId, sshArgs, ptyId, freshSsh, bakedPort).finally(() => {
    if (inFlightBridges.get(tabId)?.attempt === attempt) inFlightBridges.delete(tabId);
  });
  inFlightBridges.set(tabId, { epoch, attempt });
  return attempt;
}

async function enableBridgeInner(tabId: string, sshArgs: string, ptyId?: string, freshSsh = false, bakedPort?: number): Promise<boolean> {
  // Independent per-runtime gates: the tunnel + env injection are runtime-agnostic and
  // run for any; the remote setup writes Claude, Codex, and Antigravity artifacts only when
  // their respective switches are on.
  const claudeOn = preferencesStore.claudeCodeIde && preferencesStore.claudeCodeIdeSsh;
  const codexOn = preferencesStore.codexIde && preferencesStore.codexIdeSsh;
  const geminiOn = preferencesStore.geminiIde && preferencesStore.geminiIdeSsh;
  if (!claudeOn && !codexOn && !geminiOn) {
    return false;
  }
  // An isolated test instance never bridges: its setup would rewrite the host's Codex config and
  // hooks for every maiTerm there. Off quietly, like the preference; Rust refuses it as well.
  if (await bridgeRefusal()) return false;

  // Just the ssh arguments — callers may pass the full ps command, or a stored one that kept the
  // user's ssh program (a full path, autossh); the tunnel runs maiTerm's own `ssh` with these.
  sshArgs = commands.sshArgsOf(sshArgs);

  // Already bridged or in progress? A prior 'failed' attempt is NOT a dead end —
  // fall through and retry it (the remote may have been briefly down, e.g. a network
  // blip during a reload). Only 'connected'/'pending' short-circuit. A tab parked as
  // 'reconnecting' (its tunnel died; see queueReconnect) is retried the same way — by
  // the scheduler on its backoff, or sooner by the title loop if the remote speaks first.
  const existing = bridgeStates.get(tabId);
  const retrying = existing?.status === 'failed' || existing?.status === 'reconnecting';
  if (existing && !retrying) return existing.status === 'connected';

  // Mark as pending immediately to prevent concurrent calls from racing
  const hostKey = extractHostKey(sshArgs);
  bridgeStates = new Map(bridgeStates.set(tabId, { hostKey, remotePort: 0, status: 'pending', ptyId }));

  // Snapshot the tab's teardown epoch. A disableBridge() landing while we're still
  // setting up must win: without this, our completion would re-register 'connected'
  // for a tab that has since logged out (and whose tunnel refcount was already
  // decremented), and that resurrected state then blocks the next bridge attempt.
  const epoch = bridgeEpoch.get(tabId) ?? 0;

  // §6: place the active account's remote token, if this host is one it covers. Started HERE,
  // before the tunnel, and awaited far below — it needs an ssh round trip of its own, and the
  // injection it feeds is on a keystroke race the comments below take some trouble to win.
  // Run in parallel it costs that race nothing; run inline it would cost it everything.
  //
  // Only for a session we watched start. A maiTerm-initiated one already carries the fragment in
  // its own ssh command (buildSshCommand) and has consumed the file, so asking again would push a
  // second copy for nothing — and the env of a shell that is already running cannot be changed
  // from out here anyway. A host this account does not cover resolves without connecting at all.
  //
  // A HANDOFF, not a promise of a string, because starting it places a standing one-year
  // credential on that host before any of the guards below have run. Every path that ends up not
  // typing it must `abandon()` — otherwise the only thing that would ever remove the file is the
  // sweep inside the next push to the same host, which for a host nobody opens again is never.
  // bindNow: the fragment is typed into THIS ssh, which is already up (maiLink §14 binds the
  // handoff to it; its argv names no handoff file to be recognised by later).
  const account = ptyId && freshSsh ? remoteAccount.beginRemoteAccount(tabId, sshArgs, true) : null;

  try {
    // Inside the try: these can REJECT, not just return null, and a throw before the
    // catch would strand the 'pending' status above forever — permanently blocking
    // both the retry branch and hostChanged, which only act on non-pending states.
    const localPort = await commands.getMcpPort();
    const authToken = await commands.getMcpAuth();
    if (!localPort || !authToken) {
      logError('Cannot enable SSH MCP bridge: MCP server not running');
      if ((bridgeEpoch.get(tabId) ?? 0) === epoch) await disableBridge(tabId);
      await account?.abandon('maiTerm’s own MCP server is not running');
      return false;
    }

    // Start or join existing tunnel
    const tunnelInfo = await commands.startSshTunnel(sshArgs, hostKey, tabId, localPort);
    logInfo(`SSH MCP bridge: tunnel to ${hostKey} on remote port ${tunnelInfo.remote_port}`);
    // Torn down while the tunnel was coming up. That teardown's detach may have run before the
    // tab was on the tunnel, which would then never be let go.
    if ((bridgeEpoch.get(tabId) ?? 0) !== epoch) {
      logInfo("SSH MCP bridge: tab " + tabId + " was let go while its tunnel came up");
      await account?.abandon('its ssh session ended while the bridge was coming up');
      if (tornDown.has(tabId)) await commands.detachSshTunnel(hostKey, tabId).catch(() => {});
      return false;
    }

    // Set trigger variables so auto-resume commands can interpolate them.
    // %maitermTabId, %maitermPort for individual values, %maitermExport for the full export command.
    setVariable(tabId, 'maitermTabId', tabId);
    setVariable(tabId, 'maitermPort', String(tunnelInfo.remote_port));
    const bridgeExport = `export MAITERM_TAB_ID=${tabId} MAITERM_PORT=${tunnelInfo.remote_port} MAITERM_AUTH=${authToken} ${commands.REMOTE_CLAUDE_MOD_ENV}`;
    setVariable(tabId, 'maitermExport', bridgeExport);

    // Inject MAITERM_TAB_ID and MAITERM_PORT into the remote shell FIRST — before
    // building or kicking off the remote setup below. The injection only needs
    // remote_port (already known), so NOTHING else should sit between tunnel-up
    // and the PTY write: every await in between (getMaitermSkillScripts,
    // buildCodexSetupScript, and the foreground probe) delays the export landing
    // at the remote prompt and lets the user's first keystrokes race in front of
    // it. That race is exactly what building the setup scripts here used to cause.
    // Leading space suppresses shell history (bash HISTCONTROL=ignorespace, zsh
    // HIST_IGNORE_SPACE). Re-check the foreground process right before writing:
    // tunnel setup is async (~1-2s), and the ssh process may have exited in the
    // meantime (quick user disconnect, one-shot command that slipped past the
    // filter, etc.). Writing to a PTY whose foreground is no longer ssh dumps the
    // export into the local shell. The probe is foreground-only (no cwd lookup) to keep
    // this last gate as thin as possible.
    // A maiTerm-initiated session baked the port into its own ssh command, and that value is
    // a GUESS — this maiTerm's usual port on the host, read before the tunnel existed. When
    // the guess missed, the shell is pointed at a port serving nothing (or, worse, a sibling
    // account's tunnel), and the failure is silent: the tab looks connected and its agent
    // simply has no MCP and no hooks. So a stale bake overrides the "we baked it, there is
    // nothing to type" rule below — that rule was written when the tab id was the only thing
    // baked, and a tab id, unlike a port, is always right.
    //
    // `bakedPort` is an ARGUMENT and not something looked up here, which is the safety
    // property: only a caller still holding the remote shell may ask for a correction. The
    // agent guard below cannot be relied on to catch the difference, because it is
    // ANTI-correlated with staleness — a wrong port is exactly what stops this tab's hooks
    // reaching us, so `agentStateStore` is empty precisely when an agent is running. Callers
    // that hand the PTY to an agent in the same breath as the ssh command (the auto-resume
    // replay in triggers.svelte.ts) therefore pass nothing, and the title-driven and manual
    // re-bridges below cannot pass anything at all.
    const bakedIsStale = bakedPort !== undefined && bakedPort !== tunnelInfo.remote_port;
    if (ptyId && injectedEnvPort.get(tabId) === tunnelInfo.remote_port) {
      // Already injected for this port — a prior attempt's export is still live in
      // the shell. Re-injecting on every failed-setup retry would spam the user's
      // interactive session with `export MAITERM_TAB_ID=…` lines, once per prompt.
      logInfo("SSH MCP bridge: env vars already injected for tab " + tabId + " — skipping re-injection");
      // The earlier injection already carried the account, so this one has nothing to add — but
      // a second file was pushed when this attempt started, and it has to come back.
      await account?.abandon('this shell already had its environment set');
    } else if (ptyId && !freshSsh && !bakedIsStale) {
      // Not a shell we watched connect, so we cannot know what owns the remote end now. The
      // live-agent check below is negative evidence, and it is blindest exactly when it
      // matters: re-bridging a tab whose agent has gone quiet is the moment its session
      // mapping is missing, so the guard sees nothing and the export lands in the chat. The
      // tab id still reaches the remote through the baked ssh command (maiTerm-initiated
      // sessions), ~/.aiterm (sole-tab hosts), or the manual "Inject maiTerm Env Vars" action.
      logInfo("SSH MCP bridge: skipping env-var injection — ssh session for tab " + tabId + " was not observed starting, so the remote shell may not be at a prompt");
    } else if (ptyId) {
      if (bakedIsStale) {
        logInfo("SSH MCP bridge: tab " + tabId + " baked MAITERM_PORT=" + bakedPort
          + " but the tunnel came up on " + tunnelInfo.remote_port + " — correcting the remote shell");
      }
      try {
        if (!(await isRemoteShellForeground(ptyId))) {
          logInfo("SSH MCP bridge: skipping env-var injection — ssh no longer foreground for tab " + tabId);
          await account?.abandon('the ssh session ended before its environment could be set');
        } else if (agentStateStore.getState(tabId)) {
          // An agent session is already live in this tab, so the PTY belongs to its
          // prompt, not a shell: the write would be typed into the agent as a message
          // (and the trailing newline would submit it). Skipping loses nothing — an
          // export cannot change the environment of an ALREADY-RUNNING process — while
          // the remote ~/.aiterm written by the background setup ssh still carries the
          // tab id for the SessionStart hook to source.
          //
          // Deliberately NOT keyed on the alternate screen: Claude Code renders on the
          // PRIMARY screen (that's why width changes duplicate its transcript into
          // scrollback), so alt-screen misses the agent this is meant to protect, while
          // catching tmux — where writing is fine, because tmux forwards keystrokes to
          // the inner shell, and where the export is most needed since tmux shells
          // don't inherit the spawn env.
          //
          // When the bake was stale this is the one case the correction cannot reach: the
          // agent has already read the wrong port out of its environment, and only a restart
          // of that agent will pick up the right one. Say so, because the symptom at the
          // other end is an MCP server that will not connect for the session's whole life.
          logInfo("SSH MCP bridge: skipping env-var injection — an agent session owns tab " + tabId
            + (bakedIsStale ? " (its MAITERM_PORT is stale; the agent must be restarted to pick up " + tunnelInfo.remote_port + ")" : ""));
          // This one the user needs told. The agent in this tab is running right now, under
          // whatever login the host already had, and no export can move a process that has
          // already started — so unlike the cases above, there is no later attempt that fixes it.
          await account?.abandon('an agent was already running in it when the account was applied');
        } else {
          // Taken only now, at the point of writing. Every guard above is a reason not to type
          // anything at all, and each of them hands the file back rather than leaving it.
          const acct = account ? await account.take() : null;
          let envCmd = " " + bridgeExport;
          // Refused rather than escaped if it could break out — see buildSshCommand. Here it
          // would be worse: this string is typed straight at a live remote shell.
          if (acct && !acct.includes("'")) envCmd += "; " + acct;
          envCmd += "\n";
          // Separate line (leading space keeps it out of history) so a shell-specific alias
          // quirk can never abort the MAITERM_* export or one-shot account handoff above.
          if (codexOn) envCmd += " " + remoteCodexAlias + "\n";
          const bytes = Array.from(new TextEncoder().encode(envCmd));
          await commands.writeTerminal(ptyId, bytes);
          injectedEnvPort.set(tabId, tunnelInfo.remote_port);
          // Says whether the ACCOUNT went with them, not just that something was typed. Without
          // it a §6 miss leaves no trace at all: the remote comes up as the host's own login,
          // reports itself logged in, and nothing anywhere records that it was meant to be
          // someone else (§6.1).
          logInfo("SSH MCP bridge: injected env vars into remote shell for tab " + tabId
            + (acct ? " (with the managed account)" : " (no managed account for this host)"));
        }
      } catch (e) {
        logError("SSH MCP bridge: failed to inject env vars: " + e);
        await account?.abandon('its environment could not be written (' + e + ')');
      }
    } else {
      // No PTY to write into at all — a re-bridge from the scheduler, say. Nothing was pushed
      // (the handoff is only started when there is a ptyId), so this is belt and braces.
      await account?.abandon('there was no live shell to set it in');
    }

    // Now kick off remote setup(s) — these gate the 'connected' status flip but
    // NOT the interactive experience, so they run after the injection above rather
    // than in front of it. Claude and Codex are SEPARATE background-SSH setups
    // behind independent gates, so one failing can't break the other.
    const setupPromises: Promise<void>[] = [];
    if (claudeOn) {
      const skillScripts = await commands.getMaitermSkillScripts();
      const setupScript = buildSetupScript(
        tunnelInfo.remote_port, authToken, tabId, skillScripts, isSharedHost(hostKey, tabId));
      setupPromises.push(commands.sshRunSetup(sshArgs, setupScript, 'claude'));
    }
    if (codexOn) {
      // No-ops on a remote without the codex CLI. Reuses the local CodexRegistrar's
      // renderers (config.toml + hooks.json + shim + prompt), pointed at the tunnel port.
      const codexScript = await commands.buildCodexSetupScript(
        tunnelInfo.remote_port, authToken, tabId, preferencesStore.codexHooks);
      setupPromises.push(commands.sshRunSetup(sshArgs, codexScript, 'codex'));
    }
    if (geminiOn) {
      // No-ops on a remote without the `agy` CLI. Instance-independent: reads $MAITERM_PORT,
      // $MAITERM_AUTH, and $MAITERM_TAB_ID from the shell env (with ~/.aiterm fallback).
      const agyScript = await commands.buildAgySetupScript(preferencesStore.geminiHooks);
      setupPromises.push(commands.sshRunSetup(sshArgs, agyScript, 'agy'));
    }

    const settled = Promise.allSettled(setupPromises);

    // Deshittification rides along on every connect, in both directions: rules on
    // here are applied there, rules off here are removed there. It is deliberately
    // NOT in setupPromises — it is a preference, not a dependency, so it must never
    // gate 'connected' or fail a bridge — and it runs only AFTER setupPromises settle
    // so it never races buildSetupScript / buildAgySetupScript on the same remote
    // settings.json files. Idle when the user has enabled nothing.
    const deshittified = (async () => {
      if ((await settled).some((r) => r.status === 'rejected')) return;
      try {
        const script = await commands.buildDeshittifySetupScript();
        if (script.trim()) await commands.sshRunSetup(sshArgs, script, 'deshittify');
      } catch (e) {
        logError("SSH MCP bridge: deshittification setup failed: " + e);
      }
    })();

    // Agent Defaults (docs/agent-defaults.md §2.1): the settings the human ticked, given to
    // this host as recorded here, removals included. Like Deshittify it never gates
    // 'connected', and it runs only AFTER the setup above and Deshittify's script: all of them
    // read-modify-write the same remote files, and running beside them would lose a write.
    // Skipped when a setup failed, as the bridge is then marked failed.
    const agentDefaulted = (async () => {
      if ((await settled).some((r) => r.status === 'rejected')) return;
      await deshittified;
      try {
        const script = await commands.buildAgentDefaultsSetupScript();
        if (script.trim()) await commands.sshRunSetup(sshArgs, script, 'agent_defaults');
      } catch (e) {
        logError("SSH MCP bridge: Agent Defaults setup failed: " + e);
      }
    })();
    // A refresh of this host (refreshAgentDefaults) waits for all of it to land.
    noteHostWrites(hostKey, Promise.all([settled, deshittified, agentDefaulted]));

    // Wait for remote setup(s) to finish before flipping to 'connected'.
    // If any setup failed, this throws and the outer catch marks the bridge as failed.
    await Promise.all(setupPromises);

    // A teardown raced us (user logged out mid-setup) — don't resurrect the bridge.
    if ((bridgeEpoch.get(tabId) ?? 0) !== epoch) {
      logInfo("SSH MCP bridge: discarding setup result for tab " + tabId + " — bridge was disabled while connecting");
      return false;
    }

    bridgeStates = new Map(bridgeStates.set(tabId, {
      hostKey,
      remotePort: tunnelInfo.remote_port,
      status: 'connected',
      ptyId,
    }));

    // Listen for tunnel process death from Rust — clears indicator in real-time
    listenForTunnelDown(tabId).catch(() => {});

    logInfo(`SSH MCP bridge enabled for tab ${tabId} → ${hostKey}:${tunnelInfo.remote_port}`);
    return true;
  } catch (e) {
    const errMsg = String(e);
    logError(`SSH MCP bridge failed for ${hostKey}: ${errMsg}`);

    // The tunnel or the remote setup failed, so the injection never ran — but the token was
    // pushed the moment this attempt started. The user's own ssh session is usually fine here;
    // only maiTerm's separate connection failed. Left alone, a one-year credential stays on that
    // host and the session quietly runs as whatever login it already had (§6.1). The "MCP Bridge
    // Failed" toast below says nothing about identity, which is why abandon() speaks for itself.
    void account?.abandon('maiTerm could not finish setting the session up (' + errMsg + ')');
    // Not this attempt's to report on any more: the tab was let go, or has a newer one.
    if ((bridgeEpoch.get(tabId) ?? 0) !== epoch) return false;

    bridgeStates = new Map(bridgeStates.set(tabId, {
      hostKey,
      remotePort: 0,
      status: 'failed',
      error: errMsg,
      ptyId,
    }));

    // Only surface the toast on the first failure of an episode. Retries — the term-title
    // loop once the host recovers, or the reconnect scheduler on its backoff — that fail
    // again shouldn't re-nag; the scheduler speaks once, when it gives up.
    if (!retrying) {
      dispatch('MCP Bridge Failed', `Could not connect to ${hostKey}: ${errMsg}`, 'error', { tabId });
    }
    return false;
  }
}

/**
 * Disable the MCP bridge for a tab (called on tab close or SSH disconnect).
 */
export async function disableBridge(tabId: string): Promise<void> {
  // Bump first and unconditionally: a setup may be in flight with no state to read
  // yet, and it must still see that a teardown happened.
  bridgeEpoch.set(tabId, (bridgeEpoch.get(tabId) ?? 0) + 1);
  tornDown.add(tabId);

  const bridge = bridgeStates.get(tabId);
  if (!bridge) return;

  cleanupListener(tabId);
  forgetDownTab(tabId);
  bridgeStates.delete(tabId);
  bridgeStates = new Map(bridgeStates);
  injectedEnvPort.delete(tabId);

  try {
    await commands.detachSshTunnel(bridge.hostKey, tabId);
  } catch (e) {
    logError(`Failed to detach SSH tunnel: ${e}`);
  }
}

/** A tab's bridge as it crosses to another window (the tab moved, its PTY stayed up). */
export interface BridgeHandoff {
  state: BridgeState;
  injectedPort?: number;
}

/**
 * Hand a tab's bridge to another window: forget it HERE without detaching the Rust tunnel,
 * which is keyed by tab id and so still belongs to the moved tab. What must survive is
 * `injectedEnvPort` — without it the new window's title loop would type
 * `export MAITERM_TAB_ID=…` into the live session again (see `consumePreserve`).
 * A setup still in flight is abandoned (epoch bump) and handed over as `failed`, which
 * the new window's title loop retries.
 */
export function takeBridgeHandoff(tabId: string): BridgeHandoff | null {
  bridgeEpoch.set(tabId, (bridgeEpoch.get(tabId) ?? 0) + 1);
  const bridge = bridgeStates.get(tabId);
  const injectedPort = injectedEnvPort.get(tabId);
  cleanupListener(tabId);
  forgetDownTab(tabId);
  injectedEnvPort.delete(tabId);
  if (!bridge) return null;
  bridgeStates.delete(tabId);
  bridgeStates = new Map(bridgeStates);
  const status: BridgeStatus = bridge.status === 'connected' ? 'connected' : 'failed';
  return { state: { ...bridge, status }, injectedPort };
}

/** The receiving half of `takeBridgeHandoff`. */
export function adoptBridgeHandoff(tabId: string, handoff: BridgeHandoff): void {
  bridgeStates = new Map(bridgeStates.set(tabId, handoff.state));
  if (handoff.injectedPort !== undefined) injectedEnvPort.set(tabId, handoff.injectedPort);
  if (handoff.state.status === 'connected') void listenForTunnelDown(tabId);
}

/**
 * Check if a tab has an active MCP bridge.
 */
export function hasBridge(tabId: string): boolean {
  return bridgeStates.has(tabId);
}

/**
 * Get bridge status for a tab (reactive).
 */
export function getBridgeStatus(tabId: string): BridgeStatus | undefined {
  return bridgeStates.get(tabId)?.status;
}

/**
 * Get bridge info for a tab.
 */
export function getBridgeInfo(tabId: string): BridgeState | undefined {
  return bridgeStates.get(tabId);
}

/**
 * Build the full setup script for the current user's home directory.
 * Used by "Install MCP for Current User" context menu item when the user
 * has done `sudo -i` or `su -l otheruser` and needs the config files
 * written to that user's ~/ instead of the original SSH user's.
 */
export async function buildUserSetupScript(tabId: string): Promise<string | null> {
  const bridge = bridgeStates.get(tabId);
  if (!bridge || bridge.status !== 'connected' || !bridge.remotePort) return null;

  const authToken = await commands.getMcpAuth();
  if (!authToken) return null;

  const claudeOn = preferencesStore.claudeCodeIde && preferencesStore.claudeCodeIdeSsh;
  const codexOn = preferencesStore.codexIde && preferencesStore.codexIdeSsh;
  const geminiOn = preferencesStore.geminiIde && preferencesStore.geminiIdeSsh;

  // Concatenate the enabled runtimes' setup scripts (run in the user's shell after
  // sudo/su). The Codex and Antigravity blocks are guarded by `if command -v ...` (not `exit`),
  // so they are safe no-ops in the interactive shell when the CLI isn't installed for this user.
  const parts: string[] = [];
  if (claudeOn) {
    const skillScripts = await commands.getMaitermSkillScripts();
    parts.push(buildSetupScript(
      bridge.remotePort, authToken, tabId, skillScripts, isSharedHost(bridge.hostKey, tabId)));
  }
  if (codexOn) {
    parts.push(await commands.buildCodexSetupScript(
      bridge.remotePort, authToken, tabId, preferencesStore.codexHooks));
  }
  if (geminiOn) {
    parts.push(await commands.buildAgySetupScript(preferencesStore.geminiHooks));
  }
  // Runtime-independent, and safe in an interactive shell: it ends in `:`, not
  // `exit`, and every branch is guarded.
  if (parts.length) {
    const desh = await commands.buildDeshittifySetupScript();
    if (desh.trim()) parts.push(desh);
    // Last, after everything else that edits the same files (one script, run in order).
    const agd = await commands.buildAgentDefaultsSetupScript().catch(() => '');
    if (agd.trim()) parts.push(agd);
  }
  return parts.length ? parts.join('\n') : null;
}
