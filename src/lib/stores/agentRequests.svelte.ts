/**
 * Agent requests only the human approves (src-tauri/src/agent_requests.rs, docs/agent-requests.md).
 *
 * Three jobs, all in the window that owns the thing an agent wants changed:
 * - the TOOL handlers (moveTab, moveWorkspace, setMesh, linkMeshes, unlinkMesh, createTab,
 *   bridgeWith, disconnectBridge, restartMaiterm): organisation, and closing the caller's own
 *   bridge, happen at once; anything else that changes which agents can message each other, starting a new agent, and any restart, is filed as a request instead, with the
 *   card's wording built HERE from maiTerm's own state — the agent contributes only its `reason`,
 *   shown as its words;
 * - the EXECUTOR: Rust hands an approved request to the window that filed it, which re-checks
 *   that the world still matches the card and carries it out from the stored arguments;
 * - the OUTCOME: the requesting tab's agent is told what became of it.
 *
 * Nothing here approves anything. `commands.decideAgentRequest` is called only from the card
 * (AgentRequestCard.svelte), on a click.
 */
import { listen, type UnlistenFn } from '@tauri-apps/api/event';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { error as logError, info as logInfo } from '@tauri-apps/plugin-log';
import * as commands from '$lib/tauri/commands';
import { entryName, sameServerUrl, SERVER_NAME_RE, startSignIn, suggestServerName } from '$lib/mcp/addServer';
import type { AgentRequest, MoveTargetWindow, Tab, Workspace } from '$lib/tauri/types';
import { workspacesStore } from '$lib/stores/workspaces.svelte';
import { terminalsStore } from '$lib/stores/terminals.svelte';
import { agentMeshStore } from '$lib/stores/agentMesh.svelte';
import { areWorkspacesMeshLinked, directLinkedWorkspaces, meshNeighborhood } from '$lib/stores/meshTopology';
import { agentBridgeStore } from '$lib/stores/agentBridge.svelte';
import { claudeStateStore } from '$lib/stores/agentState.svelte';
import { getAdapter } from '$lib/agents/adapter';
import { overlordStore } from '$lib/stores/overlord.svelte';
import { updaterStore } from '$lib/stores/updater.svelte';
import { toastStore } from '$lib/stores/toasts.svelte';
import { unannouncedHiveCards, windowCarriesOut, windowTellsAsker } from '$lib/hive/requests';
import { dispatch as notify } from '$lib/stores/notificationDispatch';
import { moveTabToWindow, moveWorkspaceToWindow } from '$lib/stores/windowMove';
import { getDescriptor } from '$lib/agents/descriptor';
import type { AgentRuntime } from '$lib/agents/types';
import { preferencesStore } from '$lib/stores/preferences.svelte';
import { isEditorDirty } from '$lib/stores/editorRegistry.svelte';
import { parseSshTarget } from '$lib/utils/sshTarget';
import { isServiceTab } from '$lib/workspace/hiddenTabs';
import { carryOutHiveProposal, fileHiveProposal as fileProposal, PROPOSE_KIND } from '$lib/hive/proposalRequest';
import type { HiveProposal } from '$lib/hive/proposal';

type ToolResult = Record<string, unknown>;

const AWAITING = (r: AgentRequest): ToolResult => ({
  status: 'awaiting_approval',
  request_id: r.id,
  summary: r.summary,
  note: 'The human approves or denies this on a card in maiTerm. You will be told the outcome in this tab; getRequestStatus reads it meanwhile. Do not ask them to approve it in chat: only the card counts.',
});

// ── Reading the layout ──────────────────────────────────────────────────────────────────────

function wsById(id: string): Workspace | undefined {
  return workspacesStore.workspaces.find((w) => w.id === id);
}

function locateTab(tabId: string): { ws: Workspace; paneId: string; tab: Tab } | null {
  for (const ws of workspacesStore.workspaces) {
    for (const p of ws.panes) {
      const tab = p.tabs.find((t) => t.id === tabId);
      if (tab) return { ws, paneId: p.id, tab };
    }
  }
  return null;
}

/** The asking tab is somewhere in this window's tree (in a pane, or archived here). */
export function askerInWindow(r: AgentRequest): boolean {
  return workspacesStore.workspaces.some((ws) =>
    ws.panes.some((p) => p.tabs.some((t) => t.id === r.tab_id)) || ws.archived_tabs?.some((t) => t.id === r.tab_id));
}

/** The tab in THIS window a request's corner card and notice go on. A request is carried out by
 *  the window holding what it acts on (`target_owner_window` in claude_code/server.rs), which is
 *  not always the asker's: the Overlord in one window asking to reload a tab in another
 *  (2026-12-17). Its card then goes on the tab it acts on; with no such tab here, on none (the
 *  Loom still lists it). Before this, neither window drew those cards and only the phone could
 *  answer them. */
export function requestShownOn(r: AgentRequest): string | null {
  if (askerInWindow(r)) return r.tab_id;
  const target = typeof r.args?.tab_id === 'string' ? r.args.tab_id : null;
  return target && locateTab(target) ? target : null;
}

// A Hive agent is never a mesh member (docs/hive.md §5), so no card counts it as one.
const agentTabs = (ws: Workspace) => ws.panes.flatMap((p) => p.tabs).filter((t) => !!t.runtime && !isServiceTab(t) && !t.hive_role);
const names = (xs: { name: string }[]) => xs.map((x) => `“${x.name}”`).join(', ');
const count = (n: number, one: string) => `${n} ${one}${n === 1 ? '' : 's'}`;

/** The workspaces whose agents are directly reachable from `ws` in this window (itself included).
 *  Empty when `ws` is not a mesh. */
function meshOf(ws: Workspace): Workspace[] {
  return ws.bridge_all ? meshNeighborhood(ws, workspacesStore.workspaces) : [];
}

function sameSortedIds(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((x, i) => x === b[i]);
}

async function moveTargets(): Promise<MoveTargetWindow[]> {
  return commands.listMoveTargets();
}

/** What a card's mesh wording was built from: the workspaces of a mesh and the agent tabs in
 *  them, sorted. Stored with the request and compared before it is carried out, so an approval
 *  covers exactly the agents the card named — an agent could otherwise move more tabs into a
 *  workspace (an ungated move) between the card and the click (review of ffb76a7f). */
function snapshot(wss: Workspace[]): { workspaces: string[]; meshes: string[]; agents: string[] } {
  return {
    workspaces: wss.map((w) => w.id).sort(),
    meshes: wss.filter((w) => w.bridge_all).map((w) => w.id).sort(),
    agents: wss.flatMap(agentTabs).map((t) => t.id).sort(),
  };
}

/** Field by field: the stored copy has been through Rust's `serde_json::Value`, whose objects
 *  come back with their keys sorted, so the two objects never stringify alike (review of
 *  02a18021). The arrays themselves were sorted when taken. */
function sameSnapshot(stored: unknown, wss: Workspace[]): boolean {
  const s = stored as { workspaces?: unknown; meshes?: unknown; agents?: unknown } | null;
  const now = snapshot(wss);
  const same = (a: unknown, b: string[]) => Array.isArray(a) && a.length === b.length && a.every((x, i) => x === b[i]);
  return !!s && same(s.workspaces, now.workspaces) && same(s.meshes, now.meshes) && same(s.agents, now.agents);
}

/** The workspaces whose agents a tab moved into `workspaceId` of another window can message: this
 *  window's stores don't hold them, so they are read from Rust. Null when it isn't there. */
function meshElsewhere(windows: MoveTargetWindow[], label: string, workspaceId: string): { id: string; name: string }[] | null {
  const all = windows.find((w) => w.label === label)?.workspaces;
  const ws = all?.find((w) => w.id === workspaceId);
  if (!all || !ws) return null;
  return ws.bridge_all ? meshNeighborhood(ws, all) : [];
}

const CHANGED = 'the meshes changed after it was asked (workspaces or agents moved); nothing was done, ask again';

// ── Filing ──────────────────────────────────────────────────────────────────────────────────

async function file(
  tabId: string,
  kind: AgentRequest['kind'],
  args: Record<string, unknown>,
  summary: string,
  effects: string[],
  reason: string | undefined,
): Promise<ToolResult> {
  try {
    const r = await commands.fileAgentRequest(tabId, kind, args, summary, effects, reason?.trim() || null);
    void announce(r);
    return AWAITING(r);
  } catch (e) {
    return { error: String(e) };
  }
}

/** One request notice per request, in the window that filed it; clicking opens the corner card
 *  it is on (`requestShownOn`). Dynamic: waiting.svelte imports this store. */
async function announce(r: AgentRequest) {
  const on = requestShownOn(r);
  // A notice is the ASKER's, so the asker's mute decides it (docs/mute.md; the phone's push reads
  // the same). Here dispatch checks it through `source`. With the asker in another window, dispatch
  // would drop a notice naming it (not in this window) and would check the wrong tab's mute if it
  // named the card's: so it names none, and Rust, which sees every window, answers for the asker.
  const here = on === r.tab_id;
  if (!here && (await commands.isTabMuted(r.tab_id).catch(() => false))) {
    logInfo(`Notification (muted asker ${r.tab_id} in another window): ${r.summary}`);
    return;
  }
  void notify('An agent asks for your approval', r.summary, 'info', here ? { tabId: on } : undefined, {
    key: `agent-request:${r.id}`,
    action: on ? () => void import('$lib/stores/waiting.svelte').then(({ waitingStore }) => waitingStore.openOnTab(on, r.id)) : undefined,
  });
}

// ── The tools ───────────────────────────────────────────────────────────────────────────────

async function moveTab(a: { tabId?: string; tab_id?: string; to_workspace_id?: string; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  if (!a.tab_id || !a.to_workspace_id) return { error: 'tab_id and to_workspace_id are required.' };
  const at = locateTab(a.tab_id);
  if (!at) return { error: 'Tab not found.' };
  if (isServiceTab(at.tab)) return { error: 'A stack service tab moves with its workspace, not on its own.' };
  // Rust refuses both too (hive/mod.rs); said here before a card or a move is attempted.
  if (at.tab.hive_role) return { error: "A Hive's agent can't be moved: it belongs to its Hive." };
  if (at.ws.overlord) return { error: 'Tabs in the Overlord workspace stay there.' };
  if (at.ws.id === a.to_workspace_id) return { error: 'The tab is already in that workspace.' };
  const windows = await moveTargets();
  const dest = windows.flatMap((w) => w.workspaces.map((ws) => ({ w, ws }))).find((x) => x.ws.id === a.to_workspace_id);
  if (!dest) return { error: 'Workspace not found (the Overlord workspace takes no tabs).' };
  if (dest.ws.hive || wsById(dest.ws.id)?.hive) return { error: "A tab can't be moved into a Hive." };
  const here = getCurrentWindow().label;
  const destHere = dest.w.label === here ? wsById(dest.ws.id) : undefined;
  const beforeMesh = meshOf(at.ws);
  const afterMesh = destHere ? meshOf(destHere) : [];
  const joinsElsewhere = destHere ? [] : (meshElsewhere(windows, dest.w.label, dest.ws.id) ?? []);
  // A mesh is per window: within one window, approval is needed whenever the tab's reachable
  // workspace set changes; across windows, being in a mesh on either side is a change.
  const changes = dest.w.label === here
    ? !sameSortedIds(beforeMesh.map((w) => w.id).sort(), afterMesh.map((w) => w.id).sort())
    : beforeMesh.length > 0 || dest.ws.bridge_all;
  const args = {
    tab_id: a.tab_id,
    from_workspace_id: at.ws.id,
    to_window: dest.w.label,
    to_workspace_id: dest.ws.id,
    from_mesh: snapshot(beforeMesh),
    to_mesh: destHere ? snapshot(afterMesh) : null,
    to_mesh_elsewhere: destHere ? null : joinsElsewhere.map((w) => w.id).sort(),
  };
  if (!changes) {
    const err = await moveTabToWindow(at.ws.id, at.paneId, a.tab_id, dest.w.label, dest.ws.id, true);
    return err ? { error: err } : { moved: true, tab_id: a.tab_id, workspace: dest.ws.name };
  }
  const effects: string[] = [];
  const lost = dest.w.label === here
    ? beforeMesh.filter((w) => !afterMesh.some((b) => b.id === w.id))
    : beforeMesh;
  const gained = dest.w.label === here
    ? afterMesh.filter((w) => !beforeMesh.some((b) => b.id === w.id))
    : [];
  if (lost.length) {
    const peers = lost.flatMap(agentTabs).filter((t) => t.id !== a.tab_id);
    effects.push(`It leaves the mesh of ${names(lost)}: ${count(peers.length, 'agent')} there can no longer message it.`);
  }
  if (dest.w.label === here && gained.length) {
    effects.push(`It joins the mesh of ${names(gained)}: ${count(gained.flatMap(agentTabs).length, 'agent')} there can message it, and it them.`);
  } else if (joinsElsewhere.length) {
    effects.push(`It joins the mesh of ${names(joinsElsewhere)} in another window: every agent there can message it, and it them.`);
  }
  return file(a.tabId, 'tab_move', args, `Move “${at.tab.name}” from “${at.ws.name}” to “${dest.ws.name}”`, effects, a.reason);
}

async function moveWorkspace(a: { tabId?: string; workspace_id?: string; to_window_id?: string; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  if (!a.workspace_id || !a.to_window_id) return { error: 'workspace_id and to_window_id are required.' };
  const ws = wsById(a.workspace_id);
  if (!ws) return { error: 'Workspace not found.' };
  if (ws.overlord) return { error: 'The Overlord workspace stays in its window.' };
  const target = (await moveTargets()).find((w) => w.id === a.to_window_id || w.label === a.to_window_id);
  if (!target) return { error: 'Window not found (listWindows gives their ids).' };
  if (target.is_current) return { error: 'The workspace is already in that window.' };
  // Moving a linked mesh breaks its active links here and rejoins any mutual links in the target window.
  const linked = ws.bridge_all ? directLinkedWorkspaces(ws, workspacesStore.workspaces) : [];
  const rejoins = ws.bridge_all
    ? target.workspaces.filter((tw) => areWorkspacesMeshLinked(ws, tw))
    : [];
  if (linked.length === 0 && rejoins.length === 0) {
    const err = await moveWorkspaceToWindow(ws.id, target.label, true);
    return err ? { error: err } : { moved: true, workspace_id: ws.id, window: target.name ?? target.label };
  }
  const effects: string[] = [];
  if (linked.length) {
    effects.push(`It is unlinked from ${names(linked)}: their agents and its ${count(agentTabs(ws).length, 'agent')} can no longer message each other.`);
  }
  if (rejoins.length) {
    effects.push(`In the destination window it rejoins its saved link with ${names(rejoins)}.`);
  }
  const where = target.name ? `“${target.name}”` : 'another window';
  return file(
    a.tabId,
    'workspace_move',
    { workspace_id: ws.id, to_window: target.label, mesh: snapshot(meshOf(ws)), rejoins: rejoins.map((w) => w.id).sort() },
    `Move workspace “${ws.name}” to ${where}`,
    effects,
    a.reason,
  );
}

async function setMesh(a: { tabId?: string; workspace_id?: string; enabled?: boolean; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  const ws = a.workspace_id ? wsById(a.workspace_id) : undefined;
  if (!ws) return { error: 'Workspace not found.' };
  if (typeof a.enabled !== 'boolean') return { error: 'enabled must be true or false.' };
  if (ws.overlord) return { error: 'The Overlord workspace cannot be a mesh.' };
  if (ws.hive) return { error: 'A Hive is never a mesh: its agents talk to their coordinator.' };
  if (ws.bridge_all === a.enabled) return { unchanged: true, mesh: a.enabled };
  const agents = agentTabs(ws);
  if (a.enabled) {
    // No snapshot here: the card says agents added later join too, which is what a mesh is.
    return file(a.tabId, 'mesh_enable', { workspace_id: ws.id }, `Make “${ws.name}” a mesh workspace`, [
      agents.length
        ? `Its ${count(agents.length, 'agent')} (${names(agents)}) can message each other, and every agent tab added later joins them.`
        : 'Every agent tab in it, now or later, can message every other.',
    ], a.reason);
  }
  const linked = meshOf(ws).filter((w) => w.id !== ws.id);
  return file(a.tabId, 'mesh_disable', { workspace_id: ws.id, mesh: snapshot(meshOf(ws)) }, `Stop “${ws.name}” being a mesh workspace`, [
    `Its ${count(agents.length, 'agent')} can no longer message each other through the mesh.`,
    ...(linked.length ? [`It is unlinked from ${names(linked)}.`] : []),
  ], a.reason);
}

async function linkMeshes(a: { tabId?: string; workspace_id?: string; with_workspace_id?: string; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  const x = a.workspace_id ? wsById(a.workspace_id) : undefined;
  const y = a.with_workspace_id ? wsById(a.with_workspace_id) : undefined;
  if (!x || !y) return { error: 'Both workspaces must be in the same window (getMeshLayout shows which are).' };
  if (x.id === y.id) return { error: 'A workspace cannot link with itself.' };
  if (x.overlord || y.overlord) return { error: 'The Overlord workspace cannot join a mesh.' };
  if (x.hive || y.hive) return { error: 'A Hive is never a mesh: its agents talk to their coordinator.' };
  if (areWorkspacesMeshLinked(x, y)) return { unchanged: true, note: 'They are already linked.' };
  const effects = [
    `The ${count(agentTabs(x).length, 'agent')} in “${x.name}” and the ${count(agentTabs(y).length, 'agent')} in “${y.name}” can message each other directly (other linked meshes are not bridged).`,
    ...[x, y].filter((w) => !w.bridge_all).map((w) => `“${w.name}” becomes a mesh workspace.`),
  ];
  return file(
    a.tabId,
    'mesh_link',
    { workspace_id: x.id, with_workspace_id: y.id, side: snapshot([x]), with_side: snapshot([y]) },
    `Link “${x.name}” with “${y.name}”`,
    effects,
    a.reason,
  );
}

async function unlinkMesh(a: { tabId?: string; workspace_id?: string; with_workspace_id?: string; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  const ws = a.workspace_id ? wsById(a.workspace_id) : undefined;
  if (!ws) return { error: 'Workspace not found.' };
  const linked = ws.bridge_all ? directLinkedWorkspaces(ws, workspacesStore.workspaces) : [];
  if (a.with_workspace_id) {
    const target = wsById(a.with_workspace_id);
    if (!target || !linked.some((w) => w.id === target.id)) {
      return { unchanged: true, note: 'Those workspaces are not linked in this window.' };
    }
    return file(
      a.tabId,
      'mesh_unlink',
      { workspace_id: ws.id, with_workspace_id: target.id, mesh: snapshot([ws, target]) },
      `Unlink “${ws.name}” from “${target.name}”`,
      [
        `The ${count(agentTabs(ws).length, 'agent')} in “${ws.name}” and the ${count(agentTabs(target).length, 'agent')} in “${target.name}” can no longer message each other. Both stay meshes (and keep any other links).`,
      ],
      a.reason,
    );
  }
  if (linked.length === 0) return { unchanged: true, note: 'It is not linked with any mesh in this window.' };
  return file(
    a.tabId,
    'mesh_unlink',
    { workspace_id: ws.id, mesh: snapshot(meshOf(ws)) },
    `Unlink “${ws.name}” from ${names(linked)}`,
    [
      `Its ${count(agentTabs(ws).length, 'agent')} and the ${count(linked.flatMap(agentTabs).length, 'agent')} in ${names(linked)} can no longer message each other. It stays a mesh on its own.`,
    ],
    a.reason,
  );
}

const RUNTIMES: AgentRuntime[] = ['claude', 'codex', 'gemini'];
const MAX_TAB_NAME = 60;

/** A new agent tab is ALWAYS asked, in a plain workspace too: it is a new agent session, which
 *  could open more of its own, so the card is where the human sees agents being started. */
async function createTab(a: { tabId?: string; workspace_id?: string; cwd?: string; runtime?: string; name?: string; ssh?: string; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  if (!a.workspace_id || !a.cwd) return { error: 'workspace_id and cwd are required.' };
  const ws = wsById(a.workspace_id);
  if (!ws) return { error: 'Workspace not found in this window (getMeshLayout lists them).' };
  if (ws.overlord) return { error: 'The Overlord workspace takes no new tabs.' };
  if (ws.hive) return { error: "A Hive's agents are started by the Hive, not as new tabs." };
  // Nothing mounts in a suspended workspace, so its agent would not start until it is resumed.
  if (ws.suspended) return { error: `“${ws.name}” is suspended; its tabs start only when the human resumes it.` };
  const runtime = (a.runtime ?? 'claude') as AgentRuntime;
  if (!RUNTIMES.includes(runtime)) return { error: `runtime must be one of ${RUNTIMES.join(', ')}.` };
  const cwd = a.cwd.trim();
  const ssh = a.ssh?.trim() ? parseSshTarget(a.ssh) : null;
  if (a.ssh?.trim() && !ssh) return { error: 'ssh must be [user@]host or an ssh alias, optionally with -p port, -l user, -i keyfile or -J jumphost; nothing after the host.' };
  if (ssh) {
    // Not checkable from here; the shell on the host says so if it is wrong.
    if (!/^(?:\/|~\/|~$)/.test(cwd) || /['\n\r\\]/.test(cwd)) return { error: 'cwd must be an absolute or ~/ path on the host, without quotes.' };
  } else {
    if (!cwd.startsWith('/')) return { error: 'cwd must be an absolute path on this machine.' };
    if (!(await commands.isDirectory(cwd).catch(() => false))) return { error: `${cwd} is not a folder on this machine.` };
  }
  const name = a.name?.trim().slice(0, MAX_TAB_NAME) || null;
  const agent = getDescriptor(runtime).displayName;
  // Only a NAMED agent tab is a mesh member (agentMesh `isAgentMember`).
  const joins = !!name && !!ws.bridge_all;
  const effects = [
    ssh
      ? `A new ${agent} session starts on a remote host, through \`${commands.sshCommandLine(ssh)}\`, in ${cwd} there, with its own context and the access that login has there.`
      : `A new ${agent} session starts in ${cwd}, with its own context and the same access to this machine as any tab you open.`,
  ];
  if (joins) {
    effects.push(`It joins the mesh of ${names(meshOf(ws))}: ${count(meshOf(ws).flatMap(agentTabs).length, 'agent')} there can message it, and it them.`);
  }
  return file(
    a.tabId,
    'tab_create',
    { workspace_id: ws.id, cwd, runtime, name, ssh, mesh: joins ? snapshot(meshOf(ws)) : null },
    `Open a new ${agent} tab${name ? ` “${name}”` : ''} in “${ws.name}”${ssh ? `, over ssh to ${ssh.split(' ').pop()}` : ''}`,
    effects,
    a.reason,
  );
}

// ── 1:1 Agent Bridges ───────────────────────────────────────────────────────────────────────
// The other way two agents come to message each other, so asked like a mesh change. On the phone
// there is no picker: the human tells an agent to bridge itself, and approves the card.

/** A tab's LIVE bridge partner (a bridge to a closed tab is no bridge), or null. */
function livePartner(tabId: string): string | null {
  return agentBridgeStore.isBridgedToLivePartner(tabId) ? agentBridgeStore.getPartnerTabId(tabId) : null;
}

const tabName = (tabId: string) => locateTab(tabId)?.tab.name ?? agentBridgeStore.remoteName(tabId) ?? 'a closed tab';

/** The other end of a bridge request, in this window or (docs/cross-window-bridge.md §6) another. */
interface BridgeEnd {
  id: string;
  name: string;
  wsId: string | null;
  wsName: string;
  /** The window it is in, when that is not this one. */
  window: string | null;
  runtime: AgentRuntime;
  live: boolean;
  partner: { id: string; name: string } | null;
}

/** Read as it is NOW: this window's stores for its own tabs, Rust for any other. */
async function bridgeEnd(tabId: string): Promise<BridgeEnd | { error: string }> {
  const here = locateTab(tabId);
  if (here) {
    if ((here.tab.tab_type ?? 'terminal') !== 'terminal' || isServiceTab(here.tab)) return { error: `“${here.tab.name}” is not an agent tab.` };
    await agentBridgeStore.refreshPartner(tabId);
    const partner = livePartner(tabId);
    return {
      id: tabId, name: here.tab.name, wsId: here.ws.id, wsName: here.ws.name, window: null,
      runtime: workspacesStore.getTabRuntime(tabId), live: !!claudeStateStore.getState(tabId),
      partner: partner ? { id: partner, name: tabName(partner) } : null,
    };
  }
  const [c] = await commands.bridgeCandidates(tabId);
  if (!c) return { error: 'No open tab has that id (listWorkspaces shows them).' };
  if (c.excluded) return { error: `“${c.tab.name}” is in another window and is not an ordinary agent tab, so it cannot be bridged with from here.` };
  return {
    id: tabId, name: c.tab.name, wsId: null, wsName: c.tab.workspace_name, window: c.tab.window_name,
    runtime: c.runtime, live: c.state !== null,
    partner: c.bridged_with ? { id: c.bridged_with.tab_id, name: c.bridged_with.name } : null,
  };
}

/** What the bridge's disconnect does about the other side (agentBridge `disconnect`). */
const TOLD = (name: string) => `“${name}” is told, if its agent is running.`;

const BRIDGE_CHANGED = 'the bridges changed after it was asked (one of the tabs was bridged or disconnected meanwhile); nothing was done, ask again';

/** Bridge the CALLER with another tab, in any window — the picker's two modes, under its rules:
 *  a tab in a live bridge isn't forked, and only a runtime that can fork is. A bridge either side
 *  already has is closed, and the card says so. Its own partner again is a repair, done at once. */
async function bridgeWith(a: { tabId?: string; with_tab_id?: string; fork?: boolean; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  if (!a.with_tab_id) return { error: 'with_tab_id is required (listWorkspaces gives tab ids).' };
  const me = locateTab(a.tabId);
  if (!me) return { error: 'Your tab is not in this window.' };
  if (a.with_tab_id === me.tab.id) return { error: 'You cannot bridge with yourself.' };
  const local = locateTab(a.with_tab_id);
  // The one bridge a Hive allows (docs/hive.md §5.1): its coordinator with one agent outside every
  // Hive, never a fork. Rust refuses the rest too (hive/mod.rs `refuse_request`).
  const hiveEnds = [me.tab.hive_role, local?.tab.hive_role];
  if (hiveEnds.some(Boolean)) {
    if (!local) return { error: "A Hive's coordinator is only bridged with an agent in its own window." };
    const queenAndOutsider = hiveEnds.includes('coordinator') && hiveEnds.some((r) => !r);
    if (!queenAndOutsider) return { error: "A Hive's workers are never bridged: they talk to their coordinator, which may be bridged to one agent outside any Hive." };
    if (a.fork === true) return { error: "A Hive's coordinator is bridged with an agent as it is, never with a fork." };
  }
  const them = await bridgeEnd(a.with_tab_id);
  if ('error' in them) return them;
  if (!them.live) return { error: `“${them.name}” has no running agent session right now.` };
  const fork = a.fork === true;
  await agentBridgeStore.refreshPartner(me.tab.id);
  const mine = livePartner(me.tab.id);
  const theirs = them.partner?.id ?? null;
  if (!fork && mine === them.id) {
    if (agentBridgeStore.isHandshaking(me.tab.id) || agentBridgeStore.isHandshaking(them.id)) {
      return { unchanged: true, note: `You are already bridged with “${them.name}”; its agent is still starting.` };
    }
    const res = await agentBridgeStore.bridgeExistingTab(me.tab.id, them.id);
    if (!res.ok) return { error: res.error };
    return { rebridged: true, note: `You were already bridged with “${them.name}”; the bridge was reconnected. Use sendToBridgedAgent.` };
  }
  if (fork && theirs) return { error: `“${them.name}” is in a bridge already, so it is not forked (the human's picker has the same rule).` };
  if (fork && !getAdapter(them.runtime).supportsFork) return { error: `“${them.name}” runs an agent that cannot be forked; bridge with it without fork.` };
  const closing = (side: string, partner: string | null) =>
    partner ? [`“${side}”’s bridge with “${partner}” is closed; ${TOLD(partner)}`] : [];
  const closes = [...closing(me.tab.name, mine && tabName(mine)), ...closing(them.name, them.partner?.name ?? null)];
  const where = them.window ? ` (in “${them.wsName}”, in the window “${them.window}”)` : them.wsId === me.ws.id ? '' : ` (in “${them.wsName}”)`;
  const agent = getDescriptor(them.runtime).displayName;
  // No agent-written `purpose`: the bridge's opener presents it as the human operator's words,
  // and the card would not show it (review of c9d2419c). The agent's `reason` is on the card.
  const args = { caller_tab_id: me.tab.id, target_tab_id: them.id, caller_partner: mine, target_partner: theirs };
  if (fork) {
    // Where the copy RUNS is the card's to say: forking an agent that is over ssh starts the copy
    // on that host (review of c9d2419c). Read now, compared again on approval.
    // Where it runs is read off its terminal; a tab not loaded in this window since maiTerm
    // started has none yet, and "local" would be a guess (review of 3302b9e9).
    // (For another window's tab, that window says the same.)
    if (!them.window && !terminalsStore.get(them.id)) return { error: `“${them.name}” is not loaded in this window yet, so where its agent runs cannot be read. Ask the human to open its tab once, then ask again.` };
    const ft = await agentBridgeStore.forkTarget(them.id);
    if ('error' in ft) return { error: ft.error };
    const ssh = ft.sshCommand ?? null;
    // This card goes to the phone. getPtyInfo cleans maiTerm's export (MAITERM_AUTH) off the
    // line, a full-path ssh or autossh included; anything the cleaner still does not recognise
    // would come back raw, so a line still carrying it is refused rather than shown.
    if (ssh && /MAITERM_|\b(?:exec|maiterm-codex-login)\s+\$?SHELL\b/.test(ssh)) {
      return { error: `“${them.name}”'s ssh command cannot be read safely, so it is not forked by request. The human can fork it with the Agent Bridge picker.` };
    }
    const runs = ssh
      ? `on the remote host “${them.name}” runs on, through \`${commands.sshCommandLine(ssh)}\`, with the access that login has there`
      : 'on this machine, with the same access as any tab you open';
    return file(a.tabId, 'bridge_fork', { ...args, ssh_command: ssh }, `Fork “${them.name}”${where} into a new tab and bridge it with “${me.tab.name}”`, [
      `A new ${agent} session starts in a new pane beside “${me.tab.name}” with a copy of “${them.name}”’s conversation so far (the original is untouched). It runs ${runs}.`,
      `“${me.tab.name}” and the copy can message each other directly over a 1:1 bridge.`,
      ...closes,
    ], a.reason);
  }
  return file(a.tabId, 'bridge_connect', args, `Bridge “${me.tab.name}” with “${them.name}”${where}`, [
    `The two agents can message each other directly over a 1:1 bridge, and each is told so.`,
    ...(them.window ? ['These two agents are in different windows.'] : []),
    ...closes,
  ], a.reason);
}

/** Close the CALLER's bridge, at once: it only takes away who can message whom. */
async function disconnectBridge(a: { tabId?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  if (!locateTab(a.tabId)) return { error: 'Your tab is not in this window.' };
  if (!agentBridgeStore.isBridged(a.tabId)) return { unchanged: true, note: 'You are not bridged with any agent.' };
  await agentBridgeStore.refreshPartner(a.tabId);
  if (!agentBridgeStore.isBridged(a.tabId)) return { disconnected: true, note: 'Your bridge was to a tab that is gone; it is closed.' };
  const partner = livePartner(a.tabId);
  const name = partner && tabName(partner); // before: a partner in another window is forgotten with the bridge
  agentBridgeStore.disconnect(a.tabId);
  return { disconnected: true, note: partner ? `Your bridge with “${name}” is closed. A message to it that was still queued may not arrive.` : 'Your bridge was to a tab that is gone; it is closed.' };
}

async function restartMaiterm(a: { tabId?: string; update?: boolean; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  if (typeof a.update !== 'boolean') return { error: 'update must be true or false.' };
  const effects = [
    'Every maiTerm window closes and reopens. Agents come back through their auto-resume; anything one was in the middle of is interrupted.',
    'Unsaved changes in editor tabs are lost.',
  ];
  if (!a.update) return file(a.tabId, 'restart', { update: false }, 'Restart maiTerm', effects, a.reason);
  if (!updaterStore.installed) {
    const u = updaterStore.currentUpdate ?? (await updaterStore.checkForUpdates(true));
    if (!u) return { error: 'There is no maiTerm update to install. Pass update:false to only restart.' };
  }
  const version = updaterStore.version;
  return file(a.tabId, 'restart', { update: true, version }, `Install maiTerm ${version ? `v${version} ` : 'update '}and restart`, effects, a.reason);
}

// ── Reloads ─────────────────────────────────────────────────────────────────────────────────

/** Whether a reloaded tab's agent comes back: the replacement types the tab's auto-resume
 *  command on mount (TerminalPane), or a Hive agent's builder line, and nothing else restarts it. */
const resumesOnReload = (t: Tab) => !!t.hive_role || (t.auto_resume_enabled !== false && !!t.auto_resume_command);

/** Reload a terminal tab as Cmd+Shift+R does (a replacement under a new id). The caller's OWN tab
 *  goes at once — it is the one interrupted — but only when it will come back; anyone else's
 *  interrupts another agent, so it is asked. */
async function reloadTab(a: { tabId?: string; tab_id?: string; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  const target = a.tab_id || a.tabId;
  const own = target === a.tabId;
  const at = locateTab(target);
  if (!at) return { error: own ? 'Your tab is not in this window.' : 'Tab not found (listWorkspaces gives tab ids).' };
  if (isServiceTab(at.tab)) return { error: `“${at.tab.name}” runs a stack service; use restartService.` };
  if ((at.tab.tab_type ?? 'terminal') !== 'terminal') return { error: `“${at.tab.name}” is not a terminal tab.` };
  // A suspended or never-opened tab has no shell to restart; reloading it would spawn one nobody asked for.
  if (!terminalsStore.get(target)) return { error: `“${at.tab.name}” has no running terminal (it is suspended or not opened yet), so there is nothing to reload.` };
  const resumes = resumesOnReload(at.tab);
  if (own) {
    if (!resumes) return { error: 'Your tab has no auto-resume, so a reload would end your session for good. Turn it on with setAutoResume first.' };
    // Its requests still waiting follow it to the new id (Rust `agent_requests::remap_tab`).
    // A reload kills the box with the shell: never take a human's draft with it.
    const hasDraft = async () => (await commands.agentInputBox(target).catch(() => 'unknown')) === 'has_text';
    if (await hasDraft()) return { error: 'The human has a draft typed in your input box; a reload would lose it. Not reloaded.' };
    // After this answer is on its way: the reload kills the shell this call came from.
    setTimeout(async () => {
      const now = locateTab(target);
      if (!now) return;
      if (await hasDraft()) {
        logInfo(`agentRequests: own reload of ${target.slice(0, 8)} dropped, a draft appeared in its input box`);
        return;
      }
      workspacesStore.reloadTab(now.ws.id, now.paneId, target)
        .catch((e) => logError(`agentRequests: reloading own tab ${target.slice(0, 8)} failed: ${e}`));
    }, 1500);
    return { reloading: true, note: 'Your tab reloads in a moment under a new tab id, and its auto-resume brings you back with this conversation. Do not start anything else now: it would be interrupted.' };
  }
  const effects = [
    resumes
      ? `Its shell restarts under a new tab id in the same place, keeping its name, notes and tasks. Whatever runs there now is interrupted; its agent comes back through the tab's auto-resume.`
      : `Its shell restarts under a new tab id in the same place, keeping its name, notes and tasks. It has no auto-resume: whatever runs there now is stopped and nothing restarts it.`,
  ];
  return file(a.tabId, 'tab_reload', { tab_id: target, resumes }, `Reload “${at.tab.name}” in “${at.ws.name}”`, effects, a.reason);
}

/** Reload a window's webview, as Reload Current Window does. Always asked: PTYs live on, but what
 *  only the interface holds (unsaved editors, open panels and dialogs) does not. */
async function reloadWindow(a: { tabId?: string; window_id?: string; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  const windows = await moveTargets();
  const target = a.window_id ? windows.find((w) => w.id === a.window_id || w.label === a.window_id) : windows.find((w) => w.is_current);
  if (!target) return { error: 'Window not found (listWindows gives their ids).' };
  const shown = target.name ?? target.active_workspace_name ?? target.label;
  const effects = [
    'Its shells and agents keep running, and every tab reattaches once the window is back.',
  ];
  let dirty: string[] | null = null;
  if (target.is_current) {
    const tabs = dirtyEditors();
    dirty = tabs.map((t) => t.id);
    effects.push(tabs.length ? `Unsaved changes in ${count(tabs.length, 'editor tab')} are lost: ${names(tabs)}.` : 'No editor tab in it has unsaved changes.');
  } else {
    effects.push('Unsaved changes in its editor tabs are lost.');
  }
  return file(a.tabId, 'window_reload', { window: target.label, dirty }, `Reload the maiTerm window ${target.name ? `“${target.name}”` : `showing “${shown}”`}`, effects, a.reason);
}

/** This window's editor tabs with unsaved changes, sorted by id (compared on approval). */
function dirtyEditors(): Tab[] {
  return workspacesStore.workspaces.flatMap((w) => w.panes.flatMap((p) => p.tabs)).filter((t) => isEditorDirty(t.id)).sort((x, y) => x.id.localeCompare(y.id));
}

// ── MCP servers through maiTerm (docs/mcp-proxy.md §7) ──────────────────────────────────────

/** A path segment that reads as a key rather than a word: long, and letters mixed with digits
 *  (Zapier's `/api/mcp/s/<secret>/mcp`). Such URLs ARE the credential. */
const keyLike = (seg: string) =>
  seg.length >= 32 || (seg.length >= 16 && /^[A-Za-z0-9_-]+$/.test(seg) && /\d/.test(seg) && /[A-Za-z]/.test(seg));

/** A URL as an agent may see it: no query, no fragment, key-like segments masked. A server the
 *  human added by hand may carry its key in the URL, and this list reaches every agent. */
function shownUrl(raw: string): string {
  try {
    const u = new URL(raw);
    const path = u.pathname.split('/').map((s) => (keyLike(s) ? '…' : s)).join('/');
    return `${u.origin}${path}${u.search ? '?…' : ''}`;
  } catch {
    return '(unreadable URL)';
  }
}

/** The servers maiTerm manages, as an agent may read them. Never a credential (the view has none). */
async function listMcpServers(): Promise<ToolResult> {
  const servers = await commands.mcpServersList();
  return {
    servers: servers.map((s) => ({
      name: s.entry_name,
      url: shownUrl(s.url),
      status: s.status.state,
      ...(s.status.detail ? { detail: s.status.detail } : {}),
      tools: s.tools,
      workspaces: s.workspaces.length === 0 ? 'all' : s.workspaces.map((id) => wsById(id)?.name ?? id),
      ...(s.duplicates.length ? { also_installed_directly: s.duplicates } : {}),
    })),
    note: servers.length
      ? 'Each appears to agents as its own MCP server under `name`. A server in needs_sign_in or unreachable keeps its tools listed; calls fail with a sentence to pass on to the human.'
      : 'None yet. addMcpServer proposes one; the human approves it.',
  };
}

async function addMcpServer(a: { tabId?: string; url?: string; name?: string; reason?: string }): Promise<ToolResult> {
  if (!a.tabId) return { error: 'No tab identity: run /maiterm init.' };
  let url: URL;
  try {
    url = new URL((a.url ?? '').trim());
  } catch {
    return { error: 'url must be the server\'s https endpoint, e.g. https://mcp.linear.app/mcp.' };
  }
  // A key in the URL would go onto the card, into the request, into maiTerm's plaintext config
  // and into listMcpServers for every agent. So any sign of one is refused, and the human adds
  // such a server themselves.
  if (
    url.username || url.password || url.hash
    || [...url.searchParams.keys()].some((k) => /key|token|secret|auth|password|sig/i.test(k))
    || url.pathname.split('/').some(keyLike)
  ) {
    return { error: 'The URL looks like it carries a key or token. Don’t propose it: tell the human they can add it themselves in maiTerm → Preferences → MCP servers, or install it directly.' };
  }
  if (url.search) return { error: 'Propose the plain endpoint, without a query string.' };
  const name = (a.name ?? '').trim() || suggestServerName(url.href);
  if (!SERVER_NAME_RE.test(name)) return { error: `"${name}" can't be a server name: 1–40 lowercase letters, digits, - or _.` };
  const card = await mcpCard(url, name);
  if ('error' in card) return card;
  return file(a.tabId, 'mcp_add', { name, url: url.href, auth: card.auth }, `Add the MCP server “${card.shown}” (${url.origin}${url.pathname}) through maiTerm`, card.effects, a.reason);
}

/** What an `mcp_add` card says about adding `url` as `name`, as things stand: who gets it, and who
 *  the human signs in with. Built when it is asked and again when it is approved, which may be days
 *  later: a card that would now read differently isn't carried out. */
async function mcpCard(url: URL, name: string): Promise<{ error: string } | { auth: string; shown: string; effects: string[] }> {
  const existing = await commands.mcpServersList();
  if (existing.some((s) => s.id === name)) return { error: `maiTerm already has an MCP server named ${name}. listMcpServers shows it.` };
  // A name the human's own entry holds is never written over, so the server would quietly not
  // reach that runtime: ask for another name instead.
  const shownName = entryName(name, import.meta.env.DEV);
  const native = await commands.mcpNativeNames().catch(() => [] as string[]);
  if (native.includes(shownName)) {
    return { error: `The human already has an MCP server of their own named “${shownName}”. Pass a different name.` };
  }
  if (existing.some((s) => sameServerUrl(s.url, url.href))) {
    return { error: 'maiTerm already serves that URL. listMcpServers shows it.' };
  }
  let probe: commands.McpProbe;
  try {
    probe = await commands.mcpServerProbe(url.href);
  } catch (e) {
    return { error: `maiTerm checked ${url.href} and can't add it: ${e}` };
  }
  if (probe.auth === 'oauth' && probe.registration === 'none') {
    // It takes a client id or a token only the human has: the add form is where that goes.
    return {
      error: `${url.host} doesn't let apps register themselves, so it needs a client id or a token that only the human can supply. Tell them they can add it in maiTerm → Preferences → MCP servers (or install it directly).`,
    };
  }
  let issuerHost = url.host;
  try {
    if (probe.issuer) issuerHost = new URL(probe.issuer).host;
  } catch { /* keep the server's host */ }
  // The name agents see: a dev build suffixes it, as maiterm-dev (mcp_proxy::entries::entry_name).
  const shown = shownName;
  const signIn =
    probe.auth === 'oauth'
      ? `It needs you to sign in with ${issuerHost}. Approving here opens that in your browser; approving from maiLink leaves it waiting in Preferences → MCP servers on this computer.`
      : probe.auth === 'token'
        ? 'It needs a token from the service, which you paste in Preferences → MCP servers. Until then its tools fail.'
        : 'It needs no sign-in.';
  // Only the runtimes whose integration is on get an entry (mcp_proxy::entries::sync, and the ssh
  // bridge's remote merge), so the card names just those: it must be true about who gets it.
  const p = preferencesStore;
  const runtimes = [
    ...(p.claudeCodeIde ? ['Claude'] : []),
    ...(p.codexIde ? ['Codex'] : []),
    ...(p.geminiIde ? ['Antigravity'] : []),
  ];
  const remoteRuntimes = [
    ...(p.claudeCodeIde && p.claudeCodeIdeSsh ? ['Claude'] : []),
    ...(p.geminiIde && p.geminiIdeSsh ? ['Antigravity'] : []),
  ];
  const formatList = (items: string[]) =>
    items.length <= 1 ? (items[0] ?? '') : `${items.slice(0, -1).join(', ')} and ${items[items.length - 1]}`;
  const remote = remoteRuntimes.length > 0;
  const who = runtimes.length
    ? `${formatList(runtimes)} here${remote ? `, and ${formatList(remoteRuntimes)} on the ssh hosts you have bridged,` : ''}`
    : '';
  const effects = [
    who
      ? `${who} ${runtimes.length > 1 || remote ? 'get' : 'gets'} its tools as an MCP server named “${shown}”, in every workspace. Its tools load into every agent session started after this; one already running doesn't see it until it restarts.`
      : `No agent gets its tools until you turn on the Claude Code, Codex or Antigravity integration in Preferences; then they appear as an MCP server named “${shown}”, in every workspace.`,
    signIn,
    ...(probe.duplicates.length ? [`You also have it installed directly (${probe.duplicates.join('; ')}): agents would get every tool twice until you remove one (“Move to maiTerm” in Preferences).`] : []),
  ];
  return { auth: probe.auth, shown, effects };
}

/** `proposeHive`'s card (docs/hive.md §3.7, lib/hive/proposalRequest.ts), filed for `tab`, the
 *  caller, already found in this window. */
async function fileHiveProposal(tab: Tab, p: HiveProposal): Promise<ToolResult> {
  const ws = locateTab(tab.id)?.ws.id ?? workspacesStore.activeWorkspaceId;
  if (!ws) return { error: 'Your tab was not found in this window.' };
  return fileProposal(tab, p, ws, (kind, args, summary, effects, reason) => file(tab.id, kind, args, summary, effects, reason));
}

// ── Carrying out an approved request ────────────────────────────────────────────────────────

const AGENT_UP_MS = 90_000;

/** Wait for a tab's agent while this window is still bringing its tabs back: a card can be answered
 *  right after a restart. At any other time an agent that isn't there isn't coming. */
async function agentUp(tabId: string): Promise<void> {
  const until = Date.now() + AGENT_UP_MS;
  while (performance.now() < TELL_FOR_MS && Date.now() < until) {
    if (locateTab(tabId)) {
      if (terminalsStore.get(tabId) && claudeStateStore.getState(tabId)) return;
    } else {
      const end = await bridgeEnd(tabId).catch(() => null);
      if (!end || 'error' in end || end.live) return;
    }
    await new Promise((done) => setTimeout(done, 1000));
  }
}

/** Re-check that the world still matches what the human approved, then do it. Resolves the
 *  outcome line, or throws with why it could not be done. */
async function execute(r: AgentRequest): Promise<string> {
  const s = (k: string) => String(r.args[k] ?? '');
  switch (r.kind) {
    case 'mesh_enable':
    case 'mesh_disable': {
      const ws = wsById(s('workspace_id'));
      if (!ws) throw new Error('the workspace is gone');
      const on = r.kind === 'mesh_enable';
      if (!on && ws.bridge_all && !sameSnapshot(r.args.mesh, meshOf(ws))) throw new Error(CHANGED);
      if (ws.bridge_all !== on) await agentMeshStore.setMeshEnabled(ws.id, on);
      return on ? `“${ws.name}” is a mesh workspace` : `“${ws.name}” is no longer a mesh`;
    }
    case 'mesh_link': {
      const x = wsById(s('workspace_id'));
      const y = wsById(s('with_workspace_id'));
      if (!x || !y) throw new Error('a workspace is gone');
      if (!sameSnapshot(r.args.side, [x]) || !sameSnapshot(r.args.with_side, [y])) throw new Error(CHANGED);
      const res = await agentMeshStore.linkMeshes(x.id, y.id);
      if ('error' in res) throw new Error(res.error);
      return 'linked';
    }
    case 'mesh_unlink': {
      const ws = wsById(s('workspace_id'));
      if (!ws) throw new Error('the workspace is gone');
      const withId = typeof r.args.with_workspace_id === 'string' && r.args.with_workspace_id ? r.args.with_workspace_id : undefined;
      if (withId) {
        const target = wsById(withId);
        if (!target || !areWorkspacesMeshLinked(ws, target) || !sameSnapshot(r.args.mesh, [ws, target])) throw new Error(CHANGED);
        await agentMeshStore.unlinkMesh(ws.id, target.id);
        return `“${ws.name}” is unlinked from “${target.name}”`;
      }
      if (!sameSnapshot(r.args.mesh, meshOf(ws))) throw new Error(CHANGED);
      await agentMeshStore.unlinkMesh(ws.id);
      return `“${ws.name}” is unlinked`;
    }
    case 'tab_move': {
      const at = locateTab(s('tab_id'));
      if (!at || at.ws.id !== s('from_workspace_id')) throw new Error('the tab is no longer where it was when you approved');
      // The card named the agents on both sides; either mesh having changed is a different question.
      const dest = r.args.to_mesh ? wsById(s('to_workspace_id')) : undefined;
      if (!sameSnapshot(r.args.from_mesh, meshOf(at.ws)) || (r.args.to_mesh && (!dest || !sameSnapshot(r.args.to_mesh, meshOf(dest))))) {
        throw new Error(CHANGED);
      }
      if (!r.args.to_mesh) {
        const now = meshElsewhere(await moveTargets(), s('to_window'), s('to_workspace_id'));
        if (!now || !Array.isArray(r.args.to_mesh_elsewhere) || !sameSortedIds(r.args.to_mesh_elsewhere.map(String), now.map((w) => w.id).sort())) {
          throw new Error(CHANGED);
        }
      }
      const err = await moveTabToWindow(at.ws.id, at.paneId, at.tab.id, s('to_window'), s('to_workspace_id'), true);
      if (err) throw new Error(err);
      return 'moved';
    }
    case 'workspace_move': {
      const ws = wsById(s('workspace_id'));
      if (!ws) throw new Error('the workspace is gone');
      if (!sameSnapshot(r.args.mesh, meshOf(ws))) throw new Error(CHANGED);
      if (Array.isArray(r.args.rejoins)) {
        const target = (await moveTargets()).find((w) => w.label === s('to_window'));
        const nowRejoins = target && ws.bridge_all
          ? target.workspaces.filter((tw) => areWorkspacesMeshLinked(ws, tw)).map((w) => w.id).sort()
          : [];
        if (!sameSortedIds(r.args.rejoins.map(String), nowRejoins)) throw new Error(CHANGED);
      }
      const err = await moveWorkspaceToWindow(ws.id, s('to_window'), true);
      if (err) throw new Error(err);
      return 'moved';
    }
    case 'tab_create': {
      const ws = wsById(s('workspace_id'));
      if (!ws) throw new Error('the workspace is gone');
      if (ws.suspended) throw new Error(`“${ws.name}” was suspended after it was asked; nothing was opened`);
      const name = (r.args.name as string | null) ?? null;
      // The card said whether it joins a mesh, and whose; either having changed is a different question.
      const joins = !!name && !!ws.bridge_all;
      if (joins !== !!r.args.mesh || (joins && !sameSnapshot(r.args.mesh, meshOf(ws)))) throw new Error(CHANGED);
      const ssh = (r.args.ssh as string | null) ?? null;
      if (!ssh && !(await commands.isDirectory(s('cwd')).catch(() => false))) throw new Error(`${s('cwd')} is no longer a folder`);
      const id = await workspacesStore.openAgentTab(ws.id, s('cwd'), s('runtime') as AgentRuntime, name, ssh);
      if (!id) throw new Error('the workspace is gone');
      return `opened tab ${id}${name ? ` (“${name}”)` : ''} in “${ws.name}”; its agent is starting`;
    }
    case 'bridge_connect':
    case 'bridge_fork': {
      const me = s('caller_tab_id');
      const them = s('target_tab_id');
      if (!locateTab(me)) throw new Error('your tab is gone');
      if ('error' in (await bridgeEnd(them))) throw new Error('the other tab is gone');
      await agentUp(them);
      // The wait can outlast what an approval may take: reported failed, it must not run after all.
      if ((await commands.listAgentRequests()).find((x) => x.id === r.id)?.status !== 'approved') throw new Error('it took too long for the other agent to come back');
      const target = await bridgeEnd(them);
      if ('error' in target) throw new Error('the other tab is gone');
      const shown = (r.args.target_partner as string | null) ?? null;
      await agentBridgeStore.refreshPartner(me);
      // The card named each side's bridge that closes, or said none does.
      if (livePartner(me) !== ((r.args.caller_partner as string | null) ?? null)) throw new Error(BRIDGE_CHANGED);
      if ((target.partner?.id ?? null) !== shown) throw new Error(BRIDGE_CHANGED);
      if (r.kind === 'bridge_connect') {
        const res = await agentBridgeStore.bridgeExistingTab(me, them, undefined, true, shown);
        if (!res.ok) throw new Error(res.error);
        return `bridged with “${target.name}”`;
      }
      if (!target.window && !terminalsStore.get(them)) throw new Error(`“${target.name}” is no longer loaded in this window; nothing was done, ask again`);
      const ft = await agentBridgeStore.forkTarget(them);
      if ('error' in ft) throw new Error(ft.error);
      // The card said where the copy runs: local, or through this exact ssh command.
      if ((ft.sshCommand ?? null) !== ((r.args.ssh_command as string | null) ?? null)) {
        // Not echoing the new command: it is unchecked, and this outcome reaches the phone too.
        throw new Error(`“${target.name}” is no longer where the card said (${ft.sshCommand ? 'now over a different ssh connection' : 'now local'}); nothing was done, ask again`);
      }
      const old = (r.args.caller_partner as string | null) ?? null;
      const oldName = old && tabName(old);
      if (old) agentBridgeStore.disconnect(me); // the card said so; establishBridge refuses a live one
      const res = await agentBridgeStore.establishBridge(me, ft);
      if (!res.ok) {
        // Not "nothing was done": the bridge the card named as closing is already gone.
        throw new Error(old ? `your bridge with “${oldName}” was closed, but the fork failed: ${res.error}` : res.error);
      }
      return `forked “${target.name}” into tab ${res.partnerTabId} and bridged it with you; the copy is starting`;
    }
    case 'mcp_add': {
      const auth = s('auth');
      const card = await mcpCard(new URL(s('url')), s('name'));
      if ('error' in card) throw new Error(card.error);
      if (card.auth !== auth || card.effects.join('\n') !== r.effects.join('\n')) {
        throw new Error('who would get this server, or how you sign in to it, changed after it was asked; nothing was added, ask again');
      }
      const v = await commands.mcpServerAdd(s('name'), s('url'), auth, { requestId: r.id });
      const as = `added as the MCP server “${v.entry_name}”`;
      if (auth === 'oauth') {
        // From the phone the human isn't at this Mac: a browser opening here would wait unseen.
        if (r.decided_by === 'phone') return `${as}; it waits for the human to sign in on their Mac (Preferences → MCP servers). Its tools fail until then`;
        try {
          await startSignIn(v.id);
          return `${as}; the human is signing in in their browser. Its tools fail until they finish`;
        } catch (e) {
          return `${as}, but the sign-in didn't start (${e}); the human can sign in from Preferences → MCP servers`;
        }
      }
      if (auth === 'token') return `${as}; it waits for the human to paste a token in Preferences → MCP servers. Its tools fail until then`;
      return `${as}. Agent sessions started from now on get its tools, here and on the ssh hosts bridged now; one already running (yours included) doesn't see a new server until it restarts`;
    }
    case 'restart': {
      if (r.args.update) {
        if (!updaterStore.installed) {
          if (!updaterStore.currentUpdate) await updaterStore.checkForUpdates(true);
          // Approved for one version; a different one is a different question.
          if (updaterStore.version !== (r.args.version ?? null)) throw new Error(`the update on offer is now v${updaterStore.version ?? 'none'}, not what you approved`);
          if (!(await updaterStore.downloadAndInstall())) throw new Error('the update did not install (see the log)');
        }
      }
      await commands.settleAgentRequest(r.id, true, 'restarting').catch(() => {});
      await updaterStore.restart();
      throw new Error('the relaunch failed (see the log)');
    }
    case 'tab_reload': {
      const at = locateTab(s('tab_id'));
      if (!at) throw new Error('the tab is gone');
      if (!terminalsStore.get(at.tab.id)) throw new Error(`“${at.tab.name}” is no longer running; nothing was done`);
      // The card said whether its agent comes back.
      if (resumesOnReload(at.tab) !== r.args.resumes) throw new Error(`“${at.tab.name}”’s auto-resume changed after it was asked; nothing was done, ask again`);
      const id = await workspacesStore.reloadTab(at.ws.id, at.paneId, at.tab.id);
      if (!id) throw new Error(`“${at.tab.name}” could not be reloaded`);
      return `reloaded; “${at.tab.name}” is now tab ${id}`;
    }
    case 'window_reload': {
      const label = s('window');
      if (label !== getCurrentWindow().label) {
        await commands.reloadWindow(label);
        return 'the window is reloading';
      }
      // The card counted this window's unsaved editors; an edit made while it waited is a different question.
      const was = (r.args.dirty as string[] | null) ?? [];
      const now = dirtyEditors().map((t) => t.id);
      if (now.length !== was.length || now.some((id, i) => id !== was[i])) {
        throw new Error('editor tabs in this window were edited or saved after it was asked, so the card no longer says what would be lost; nothing was done, ask again');
      }
      // This window goes with it: settle first, as a restart does.
      await commands.settleAgentRequest(r.id, true, 'the window is reloading').catch(() => {});
      window.location.reload();
      return 'the window is reloading';
    }
    case PROPOSE_KIND:
      return carryOutHiveProposal(r, async (p) => {
        // A fresh card when what it would do moved: only while the asking agent is still here.
        // A newer proposal the agent filed meanwhile is the one to ask about: a refile of this
        // older one would replace it.
        const newer = (await commands.listAgentRequests().catch(() => [])).some(
          (x) => x.kind === PROPOSE_KIND && x.status === 'pending' && x.tab_id === r.tab_id && x.requested_at > r.requested_at,
        );
        if (newer) return { error: 'a newer proposal from the same agent is waiting, so that is the card to answer' };
        const at = locateTab(r.tab_id);
        return at ? fileHiveProposal(at.tab, p) : { error: 'the agent that proposed it is gone' };
      });
    case 'comms_post':
      // Rust posts what it stored at filing; nothing here can change the message.
      return commands.commsCarryOutRequest(r.id);
    case 'browser_upload':
      // Rust uploads the copies it made at filing, if they still match and the tab is still on
      // the card's site.
      return commands.browserUploadCarryOut(r.id);
    case 'browser_link':
      // The extension links the tabs Rust stored at filing, after its own checks.
      return commands.browserLinkCarryOut(r.id);
    case 'browser_close':
      // The extension closes the tabs Rust stored at filing, after its own checks.
      return commands.browserCloseCarryOut(r.id);
    case 'hive_land':
    case 'hive_undo':
    case 'hive_settings':
    case 'tool_setup':
      // Never handed to a window (windowCarriesOut); Rust carries it out.
      throw new Error('a Hive’s request is carried out by maiTerm itself');
  }
}

/** Approved requests run one at a time: two approved together (a tab reload and a new tab in the
 *  same pane) each rewrite the pane's tab list from their own read of it. */
let executing: Promise<void> = Promise.resolve();

function onApproved(r: AgentRequest): Promise<void> {
  executing = executing.then(() => carryOut(r));
  return executing;
}

async function carryOut(approved: AgentRequest) {
  // As it is now: it can have waited behind another one, and a tab it names been reloaded under a
  // new id meanwhile. One no longer approved was already reported failed, for taking too long.
  const now = await commands.listAgentRequests().catch(() => null);
  const r = now ? now.find((x) => x.id === approved.id && x.status === 'approved') : approved;
  if (!r) return logInfo(`agentRequests: ${approved.kind} ${approved.id} is no longer waiting to be carried out`);
  logInfo(`agentRequests: carrying out ${r.kind} ${r.id}`);
  let ok = false;
  let outcome: string;
  try {
    outcome = await execute(r);
    ok = true;
  } catch (e) {
    outcome = e instanceof Error ? e.message : String(e);
    logError(`agentRequests: ${r.kind} ${r.id} failed: ${outcome}`);
  }
  await commands.settleAgentRequest(r.id, ok, outcome).catch((e) => logError(`agentRequests: settle ${r.id}: ${e}`));
  if (!ok) toastStore.addToast('Approved, but it didn’t work', `${r.summary}: ${outcome}`, 'error');
}

/** How long an outcome is kept for an agent that isn't up yet. After a restart a card can be
 *  answered at once, while its tab is still far back in the restore queue or its agent is
 *  resuming. */
const TELL_FOR_MS = 10 * 60_000;
const TELL_AGAIN_MS = 10_000;

/** Type `text` into the asking tab once its agent has announced itself in this run. Its process
 *  alone isn't enough: over ssh the connection itself counts as an agent, so a tab still logging in
 *  would get the text at its password prompt or in the remote shell. False when this window doesn't
 *  have the tab, or nobody came up in time. */
async function tellAsker(r: AgentRequest, text: string): Promise<boolean> {
  const until = Date.now() + TELL_FOR_MS;
  let tabId = r.tab_id;
  for (;;) {
    // A tab moving here (an approved cross-window move of the asking tab itself) can be in
    // neither window when the settle arrives: gone from the old one, not yet in this one's list.
    // So a window without its terminal waits once before giving up on it.
    await terminalsStore.waitForRegister(tabId, TELL_AGAIN_MS);
    if (terminalsStore.get(tabId)) {
      if ((await commands.agentAnnounced(tabId).catch(() => false)) && (await overlordStore.tellTab(tabId, text, 'agent-request'))) return true;
      await new Promise((done) => setTimeout(done, TELL_AGAIN_MS));
    }
    // A reload meanwhile gave it a new id, which Rust's copy of the request has.
    tabId = (await commands.listAgentRequests().catch(() => [])).find((x) => x.id === r.id)?.tab_id ?? tabId;
    if (!locateTab(tabId) || Date.now() >= until) return false;
  }
}

/** Tell the agent that asked. Only the window holding its terminal can. */
async function onSettled(r: AgentRequest) {
  toastStore.removeByKey(`agent-request:${r.id}`);
  // A Hive's land: Rust tells its coordinator itself (⟦HIVE LAND⟧).
  if (!windowTellsAsker(r)) return;
  // The restart is its own outcome; a notice typed now would race the shutdown.
  if (r.kind === 'restart' && r.status === 'done') return;
  // So is a reload of the window the asker is in.
  if (r.kind === 'window_reload' && r.status === 'done' && r.args.window === r.window_label) return;
  const by = r.decided_by === 'phone' ? ' (from maiLink)' : '';
  const text =
    r.status === 'done'
      ? `[maiTerm] The human approved your request${by} — ${r.summary} — and it is done: ${r.outcome ?? ''}.`
      : r.status === 'failed' && !r.decided_by
        // Ended before anyone answered it (a newer proposal replaced it): never "approved".
        ? `[maiTerm] Your request was withdrawn before the human answered it: ${r.summary}. ${r.outcome ?? ''}`.trimEnd()
      : r.status === 'failed'
        ? `[maiTerm] The human approved your request${by} — ${r.summary} — but it could not be done: ${r.outcome ?? 'unknown error'}.`
        : r.status === 'denied'
          ? `[maiTerm] The human denied your request${by}: ${r.summary}. Do not ask again unless they bring it up.`
          : null;
  if (text && !(await tellAsker(r, text))) {
    logInfo(`agentRequests: could not tell ${r.tab_id.slice(0, 8)} about ${r.id} (${r.status}); getRequestStatus has it`);
  }
}

// ── The list the cards draw ─────────────────────────────────────────────────────────────────

function createAgentRequestsStore() {
  let requests = $state<AgentRequest[]>([]);
  let unlisten: UnlistenFn[] = [];
  /** Rust ends a request whose tab or window is gone, and fails an approval nobody reported back
   *  on, only when the list is read, and maiLink (off by default) may not be reading it. This read
   *  is the clock. */
  let sweepTimer: ReturnType<typeof setInterval> | undefined;

  /** Rust-filed (Hive) cards already announced in this window. */
  const announced = new Set<string>();

  /** A read has come back: until then an empty list says nothing (a failed one doesn't count). */
  let loaded = $state(false);

  async function refresh() {
    try {
      requests = await commands.listAgentRequests();
      loaded = true;
    } catch {
      /* the last list stands; the sweep reads again */
    }
    const me = getCurrentWindow().label;
    for (const r of unannouncedHiveCards(requests.filter((x) => x.window_label === me), announced)) void announce(r);
  }

  return {
    get loaded(): boolean {
      return loaded;
    },
    /** Waiting for the human, oldest first — this window's only: windows are isolated, and the
     *  window that filed a request is the one that carries it out. Rust's list is app-wide (the
     *  phone sees them all). */
    get pending(): AgentRequest[] {
      const me = getCurrentWindow().label;
      return requests.filter((r) => r.status === 'pending' && r.window_label === me);
    },
    /** The human's click: the ONLY caller of decideAgentRequest. */
    async decide(id: string, approve: boolean): Promise<AgentRequest | null> {
      const r = await commands.decideAgentRequest(id, approve);
      await refresh();
      return r;
    },
    moveTab,
    moveWorkspace,
    setMesh,
    linkMeshes,
    unlinkMesh,
    createTab,
    bridgeWith,
    disconnectBridge,
    restartMaiterm,
    reloadTab,
    reloadWindow,
    listMcpServers,
    addMcpServer,
    fileHiveProposal,
    async init() {
      const me = getCurrentWindow().label;
      unlisten = await Promise.all([
        listen('agent-requests-changed', () => void refresh()),
        // Emitted to the filing window only (Rust `emit_to`); checked again in case. A Hive's
        // land is never sent here: Rust carries it out.
        listen<AgentRequest>('agent-request-approved', (e) => {
          if (windowCarriesOut(e.payload, me)) void onApproved(e.payload);
        }),
        listen<AgentRequest>('agent-request-settled', (e) => void onSettled(e.payload)),
      ]);
      await refresh();
      sweepTimer = setInterval(() => void refresh(), 30_000);
    },
    destroy() {
      unlisten.forEach((u) => u());
      unlisten = [];
      clearInterval(sweepTimer);
    },
  };
}

export const agentRequestsStore = createAgentRequestsStore();
