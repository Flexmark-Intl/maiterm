import { countedListen as listen } from '$lib/utils/listenCounter';
import * as commands from '$lib/tauri/commands';
import type { MeshTopic, Workspace } from '$lib/tauri/types';
import { workspacesStore } from '$lib/stores/workspaces.svelte';
import { terminalsStore } from '$lib/stores/terminals.svelte';
import { claudeStateStore } from '$lib/stores/agentState.svelte';
import { getAdapter } from '$lib/agents/adapter';
import { bracketedPasteSubmit } from '$lib/utils/agentPrompt';
import { waitQuiet } from '$lib/agents/wake';
import {
  agentDelivery as deliveryCtl,
  DELIVERY_OWNER_MESH as OWNER,
  isDeliveryHandshakePending,
} from '$lib/stores/agentDeliveryLive';
import { createMeshRouter, roleName, MESH_ONBOARDED_VAR, MESH_FORMER_ROLES_VAR, type MeshMember, type MeshRouter } from '$lib/stores/meshRouting';
import {
  areWorkspacesMeshLinked,
  directLinkedWorkspaces,
  meshNeighborhood,
  isTopicVisibleToWorkspace,
  diffMeshLinks,
} from '$lib/stores/meshTopology';
import { performMeshSend, type MeshEdge, type MeshSendResult } from '$lib/stores/meshSend';
import { createLoopController, type LoopReason } from '$lib/stores/meshLoopControl';
import { getVariables, setVariable, replayAutoResume } from '$lib/stores/triggers.svelte';
import { preferencesStore } from '$lib/stores/preferences.svelte';
import { isServiceTab } from '$lib/workspace/hiddenTabs';
import { error as logError, info as logInfo } from '@tauri-apps/plugin-log';

/**
 * Mesh Workspace store (docs/mesh-workspace.md) — the N:M generalization of the 1:1 Agent
 * Bridge. A workspace with `bridge_all = true` bridges every agent tab in it to every other;
 * agents converse peer-to-peer over TOPIC-scoped threads, each message crafted for one
 * recipient (no broadcast).
 *
 * This store is the live control plane. The hard parts are factored out and unit-tested:
 *   • agentDelivery.ts  — the recipient-keyed FIFO mailbox (shared with the 1:1 bridge).
 *   • meshRouting.ts    — recipient resolution (stable handle, never the name) + the topic
 *                         registry (create-on-first-send, normalized dedup, complete, reject).
 *
 * What lives here: deriving the roster from workspace membership, wiring the router/delivery
 * deps to live state, the send path (envelope + deliver + edge event), member readiness
 * (init/stop/session-end → ready/dormant), and persistence of the topic registry.
 *
 * Roster is DERIVED, not persisted (eng review D2): a member is a named agent tab in a
 * `bridge_all` workspace. Closing the tab removes it; renaming it changes only the display
 * label, never the routing key (the tabId).
 *
 * LINKED meshes (§17): explicit, symmetric, NON-TRANSITIVE pairwise links stored in
 * `Workspace.mesh_links`. A link between A and B is active only when both are meshes
 * (`bridge_all`) in this window and list each other. Each workspace sees its own direct
 * neighborhood (`meshWorkspacesOf`), while a shared per-window `topicPool` keeps canonical
 * live `MeshTopic` objects (each persisted on its owner's workspace) so overlapping
 * neighborhoods never drift on turn counts or completion. The stage view stays per workspace.
 */

const EDGE_RING_MAX = 300;
// Topic lifecycle hygiene: agents rarely call completeTopic, so without a sweep the cockpit
// list only ever grows. An open topic idle this long is auto-completed (silently — no
// ⟦TOPIC COMPLETE⟧ notice; its participants moved on long ago), and a completed topic is
// hard-deleted after a short retention (long enough to see the closure dimmed in the panel).
// Swept on rehydrate (app start) and hourly for long-running sessions.
const TOPIC_STALE_OPEN_MS = 7 * 24 * 60 * 60 * 1000;
const TOPIC_COMPLETED_RETENTION_MS = 48 * 60 * 60 * 1000;
const TOPIC_SWEEP_INTERVAL_MS = 60 * 60 * 1000;
// MESH_ONBOARDED_VAR (persisted per-tab trigger variable, see meshRouting.ts): an agent has
// been introduced to the mesh, so a resumed agent — whose transcript already holds the opener —
// isn't re-onboarded on every app restart. MESH_FORMER_ROLES_VAR: JSON list of the roles it was
// introduced under before a rename (MeshMember.formerRoles), newest last, capped so a
// much-renamed tab doesn't accrete forever.
const MESH_FORMER_ROLES_MAX = 5;

function createAgentMeshStore() {
  // Canonical per-window live topic pool for all `bridge_all` workspaces in this window.
  // Because pairwise linked neighborhoods overlap (e.g. maiTerm — maiSoft — maiLink), sharing
  // one live MeshTopic object per topic id guarantees turn counts, participants and completion
  // stay in lockstep across every workspace that can see a topic. Each topic is persisted on
  // its `homeWsId` workspace (`Workspace.mesh_topics`).
  interface TopicEntry { topic: MeshTopic; homeWsId: string }
  const topicPool = new Map<string, TopicEntry>();
  const hydratedWorkspaces = new Set<string>();
  // One lightweight router per workspace id, delegating `members()` to `membersOf(ws)` and
  // `topicStore` to the subset of `topicPool` visible to `ws`.
  const routers = new Map<string, MeshRouter>();
  // Members already primed this session (opener injected) — keyed by tabId, idempotent.
  const primed = new Set<string>();
  // Stage-view UI state per mesh workspace (T7): which two members are on the stage, and
  // whether the stage/filmstrip layout is active (vs normal splits). In-memory UI state.
  interface StageState { active: boolean; left: string | null; right: string | null; }
  const stage = new Map<string, StageState>();
  // Mesh workspaces we've already offered an auto re-check for this session (so switching
  // between workspaces doesn't re-prompt). Cleared on destroy.
  const autoRechecked = new Set<string>();
  // maybeAutoRecheck's settle window: how long agents get to come back before the readiness
  // modal opens, and how often it looks in the meantime.
  const AUTO_RECHECK_SETTLE_MS = 30_000;
  const AUTO_RECHECK_POLL_MS = 1000;
  // Recipient-keyed FIFO mailbox: the ONE live controller (agentDeliveryLive.ts), shared
  // with the 1:1 bridge — a tab can be on a mesh AND hold a bridge, and one PTY needs one
  // inject guard. This store's slots are held under OWNER.
  // Per-topic loop control (§10): soft cap + hard ceiling + TTL, limits live from prefs.
  const loopCtl = createLoopController({
    limits: () => ({
      softCap: preferencesStore.meshSoftCap,
      hardCap: preferencesStore.meshHardCap,
      ttlMs: preferencesStore.meshTopicTtlMinutes * 60_000,
    }),
  });
  // Confirmed conversation edges (ring) — drives the cockpit map pulse (T6).
  const edges: MeshEdge[] = [];
  // Reactive bump so UI ($derived) re-reads roster/topics/edges.
  let version = $state(0);
  const unlisteners: (() => void)[] = [];

  function bump() { version++; }

  // ─── Workspace + roster derivation ──────────────────────────────────────────

  function meshWorkspaceForTab(tabId: string): Workspace | null {
    for (const ws of workspacesStore.workspaces) {
      if (!ws.bridge_all) continue;
      for (const pane of ws.panes) {
        if (pane.tabs.some((t) => t.id === tabId)) return ws;
      }
    }
    return null;
  }

  function getWorkspace(wsId: string): Workspace | null {
    return workspacesStore.workspaces.find((w) => w.id === wsId) ?? null;
  }

  function workspaceOfTab(tabId: string): Workspace | null {
    return workspacesStore.workspaces.find((w) => w.panes.some((p) => p.tabs.some((t) => t.id === tabId))) ?? null;
  }

  /** The workspaces whose agents are directly reachable from `ws` in this window (sidebar
   *  order): `ws` itself plus every `bridge_all` workspace directly linked with it via symmetric
   *  `mesh_links` (non-transitive, §17). A workspace that isn't a mesh counts as its own (for
   *  code that inspects one before it's enabled). Other windows are never part of it — a linked
   *  workspace moved to another window meshes only with linked peers present there, and rejoins
   *  if moved back. */
  function meshWorkspacesOf(ws: Workspace): Workspace[] {
    return meshNeighborhood(ws, workspacesStore.workspaces);
  }

  function directPeersOf(ws: Workspace): Workspace[] {
    return directLinkedWorkspaces(ws, workspacesStore.workspaces);
  }

  /** Is this workspace's mesh directly linked with another workspace in this window? */
  function isLinked(ws: Workspace): boolean {
    return directPeersOf(ws).length > 0;
  }

  function wsIdOfTab(tabId: string): string | null {
    return workspaceOfTab(tabId)?.id ?? null;
  }

  function formerRolesOf(tabId: string): string[] {
    const raw = getVariables(tabId)?.get(MESH_FORMER_ROLES_VAR);
    if (!raw) return [];
    try {
      const parsed: unknown = JSON.parse(raw);
      return Array.isArray(parsed) ? parsed.filter((v): v is string => typeof v === 'string' && !!v) : [];
    } catch {
      return [];
    }
  }

  const sameRole = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

  /** Rewrite a tab's former-role list: never its current role, `add` (if given) moved to the
   *  end as the newest, capped. Writes only on change (a variable write re-evaluates
   *  variable-mode triggers, so don't churn it). */
  async function updateFormerRoles(tabId: string, currentRole: string, add: string | null) {
    const before = formerRolesOf(tabId);
    let next = before.filter((f) => !sameRole(f, currentRole) && (add === null || !sameRole(f, add)));
    if (add !== null && !sameRole(add, currentRole)) next.push(add);
    next = next.slice(-MESH_FORMER_ROLES_MAX);
    if (next.length === before.length && next.every((f, i) => f === before[i])) return;
    await setVariable(tabId, MESH_FORMER_ROLES_VAR, next.length ? JSON.stringify(next) : null);
  }

  /** Role names currently held by ANY custom-named terminal tab in the workspace — including
   *  one whose agent hasn't registered yet and so isn't a roster member. A former role that a
   *  tab has since claimed must not route to its previous holder (a silent misroute); until
   *  the new holder's agent is up the name is simply unknown, as it was before renames. */
  function claimedRoles(ws: Workspace): string[] {
    return meshWorkspacesOf(ws).flatMap(claimedIn);
  }

  /** The same, for one workspace: on a linked mesh a former FULL name `W/old` is taken only when
   *  a tab in W claims "old" — another workspace's "old" is a different name there. */
  function claimedIn(w: Workspace): string[] {
    const out: string[] = [];
    for (const pane of w.panes) {
      for (const tab of pane.tabs) {
        if ((tab.tab_type ?? 'terminal') === 'terminal' && !isServiceTab(tab) && !tab.hive_role && tab.custom_name) out.push(roleName(tab.name).toLowerCase());
      }
    }
    return out;
  }

  function getCwd(tabId: string): string | null {
    const osc = terminalsStore.getOsc(tabId);
    return osc?.cwd ?? osc?.promptCwd ?? null;
  }

  /** The sender's addressable role, resolved from its tab. Identity is maiTerm-stamped from
   *  the tab itself (never a value the caller threads through) so the envelope's "from" can
   *  never be someone else's name. Falls back to a short handle if the tab has vanished. */
  function roleForTab(tabId: string): string {
    for (const ws of workspacesStore.workspaces) {
      for (const pane of ws.panes) {
        const tab = pane.tabs.find((t) => t.id === tabId);
        if (tab) return qualifiedRole(ws, roleName(tab.name));
      }
    }
    return tabId.slice(0, 8);
  }

  /** A member's name on its mesh: the bare tab name, or `Workspace/Tab` on a LINKED mesh, where
   *  tab names repeat across workspaces (§17). One spelling everywhere an agent reads a name. */
  function qualifiedRole(ws: Workspace, bare: string): string {
    return ws.bridge_all && isLinked(ws) ? `${ws.name}/${bare}` : bare;
  }

  /** Is this tab an agent participant in the mesh? A named terminal tab that has run (or is
   *  running) an agent. The name requirement is the join gate (§6 — a tab needs an explicit
   *  descriptive name to be addressable). */
  function isAgentMember(tab: { id: string; tab_type?: string; custom_name?: boolean; name: string; runtime?: unknown; service_id?: string | null; hive_role?: string | null }): boolean {
    // A Hive agent is never a mesh member: it talks to its coordinator (docs/hive.md §5).
    if ((tab.tab_type ?? 'terminal') !== 'terminal' || isServiceTab(tab) || tab.hive_role) return false;
    if (!tab.custom_name) return false;
    return !!claudeStateStore.getState(tab.id) || !!tab.runtime;
  }

  /** The roster of the MESH this workspace belongs to — every addressable agent member of
   *  every workspace linked with it (§17). On a linked mesh each member names its workspace. */
  function membersOf(ws: Workspace): MeshMember[] {
    const out: MeshMember[] = [];
    const mesh = meshWorkspacesOf(ws);
    const claimed = claimedRoles(ws);
    for (const w of mesh) {
      for (const pane of w.panes) {
        for (const tab of pane.tabs) {
          if (!isAgentMember(tab)) continue;
          const bare = roleName(tab.name);
          const linked = mesh.length > 1;
          // Former names are kept bare; on a linked mesh each also routes as `Workspace/old`.
          // A bare former name is dropped once any tab on the mesh claims it; on a linked mesh its
          // full form `W/old` only once a tab in W does (review of a68c53e4: W's renamed agent
          // stayed reachable as "W/Backend" while X also has a "Backend").
          const all = formerRolesOf(tab.id);
          const bareFormer = all.filter((f) => !claimed.includes(f.toLowerCase()));
          const inW = linked ? claimedIn(w) : [];
          const former = linked
            ? [...bareFormer, ...all.filter((f) => !inW.includes(f.toLowerCase())).map((f) => `${w.name}/${f}`)]
            : bareFormer;
          out.push({
            tabId: tab.id,
            role: linked ? `${w.name}/${bare}` : bare,
            ...(linked ? { shortRole: bare } : {}),
            ...(former.length ? { formerRoles: former } : {}),
            cwd: getCwd(tab.id),
            purpose: tab.mesh_purpose ?? null,
            live: !!claudeStateStore.getState(tab.id),
            ...(mesh.length > 1 ? { workspace: w.name } : {}),
          });
        }
      }
    }
    return out;
  }

  /** Just this workspace's own members — the stage view, readiness, and what leaves the mesh
   *  when this one workspace is disabled or unlinked. */
  function localMembersOf(ws: Workspace): MeshMember[] {
    return membersOf(ws).filter((m) => ws.panes.some((p) => p.tabs.some((t) => t.id === m.tabId)));
  }

  /** Does this mesh workspace have an agent that ISN'T running right now? A tab with a
   *  persisted runtime (it WAS an agent) but no live agent-state has dropped — e.g. a
   *  resume that hasn't landed (or failed) after an app restart. Drives the auto re-check. */
  function hasUnreadyMembers(ws: Workspace): boolean {
    for (const pane of ws.panes) {
      for (const tab of pane.tabs) {
        if ((tab.tab_type ?? 'terminal') !== 'terminal' || isServiceTab(tab) || tab.hive_role) continue; // stack services aren't agents; Hive agents talk to their coordinator
        if (!tab.runtime) continue; // never an agent → not expected in the mesh
        // A suspended tab has no agent by design, like a suspended workspace. Counting it kept
        // this true forever in a mesh holding old suspended agent tabs, so the readiness modal
        // opened on every restart over a roster that was all READY (the modal hides them).
        if (tab.suspended_at) continue;
        if (!claudeStateStore.getState(tab.id)) return true; // was an agent, not running now
      }
    }
    return false;
  }

  // Dialog-safe `/maiterm init` delivery for the headless initializeMesh pass (sibling of
  // MeshSetupModal's sendInit, minus its pending-UI supersede bookkeeping): a resumed agent may
  // be sitting at a startup dialog (e.g. "restore as is / compact first") that would swallow a
  // straight paste — so send a bare CR to answer it, wait for the PTY to go output-quiet
  // (compaction/thinking spinners repaint continuously), then deliver the init exactly once.
  //
  // Except Claude's workspace-trust dialog, where that CR confirms "No, exit". Each keystroke
  // waits for the screen to settle and looks first, since a just-started Claude may not have
  // drawn it yet (wake.ts, same rule).
  const INIT_QUIET_CAP_MS = 120_000;
  async function settleAndSendInit(tabId: string, ptyId: string) {
    const until = Date.now() + INIT_QUIET_CAP_MS;
    const safe = async () => {
      await waitQuiet(tabId, until);
      return !(await commands.trustDialogOpen(tabId));
    };
    if (!(await safe())) return;
    await commands.writeTerminal(ptyId, [0x0d]);
    if (!(await safe())) return;
    if (claudeStateStore.getState(tabId)) return; // re-registered on its own while settling
    await bracketedPasteSubmit(ptyId, '/maiterm init');
  }

  /** Keep `topicPool` in sync with the current window's `bridge_all` workspaces. Safe inside a
   *  `$derived` read: touches only plain Maps/Sets, never `$state` or `workspacesStore`. */
  function syncTopicPool() {
    const liveMeshIds = new Set<string>();
    for (const w of workspacesStore.workspaces) {
      if (!w.bridge_all) continue;
      liveMeshIds.add(w.id);
      if (hydratedWorkspaces.has(w.id)) continue;
      hydratedWorkspaces.add(w.id);
      for (const t of w.mesh_topics ?? []) {
        const existing = topicPool.get(t.id);
        const existingNewer = existing
          && (existing.topic.updated_at > t.updated_at
            || (existing.topic.updated_at === t.updated_at && existing.topic.turn > t.turn));
        if (!existingNewer) {
          topicPool.set(t.id, { topic: { ...t, participants: [...(t.participants ?? [])] }, homeWsId: w.id });
        } else {
          existing.homeWsId = w.id;
        }
      }
    }
    for (const wsId of [...hydratedWorkspaces]) {
      if (!liveMeshIds.has(wsId)) hydratedWorkspaces.delete(wsId);
    }
    for (const wsId of [...routers.keys()]) {
      if (!liveMeshIds.has(wsId)) routers.delete(wsId);
    }
    for (const [tid, entry] of [...topicPool]) {
      if (!liveMeshIds.has(entry.homeWsId)) topicPool.delete(tid);
    }
  }

  function topicVisibleTo(ws: Workspace, entry: TopicEntry): boolean {
    return isTopicVisibleToWorkspace(
      ws,
      workspacesStore.workspaces,
      entry.homeWsId,
      entry.topic.participants,
      wsIdOfTab,
    );
  }

  /** The router of this workspace's mesh neighborhood. Safe inside a `$derived` read: touches
   *  only plain maps, never `$state`. */
  function routerFor(wsId: string): MeshRouter | null {
    const ws = getWorkspace(wsId);
    if (!ws || !ws.bridge_all) return null;
    syncTopicPool();
    const cached = routers.get(wsId);
    if (cached) return cached;
    const router = createMeshRouter({
      members: () => {
        const w = getWorkspace(wsId);
        return w ? membersOf(w) : [];
      },
      now: () => new Date().toISOString(),
      mintId: () => crypto.randomUUID(),
      topicStore: {
        all: () => {
          syncTopicPool();
          const w = getWorkspace(wsId);
          if (!w || !w.bridge_all) return [];
          const out: MeshTopic[] = [];
          for (const entry of topicPool.values()) {
            if (topicVisibleTo(w, entry)) out.push(entry.topic);
          }
          return out;
        },
        add: (topic) => {
          const ownerWs = workspaceOfTab(topic.owner_tab_id);
          const homeWsId = ownerWs?.bridge_all ? ownerWs.id : wsId;
          topicPool.set(topic.id, { topic, homeWsId });
        },
        remove: (topicId) => {
          const entry = topicPool.get(topicId);
          if (!entry) return null;
          topicPool.delete(topicId);
          return entry.topic;
        },
      },
    });
    routers.set(wsId, router);
    return router;
  }

  /** Flush every changed `bridge_all` workspace's owned topics to the backend and mirror.
   *  Not for `$derived` reads (writes the mirror). */
  function persistTopics() {
    syncTopicPool();
    const meshWorkspaces = workspacesStore.workspaces.filter((w) => w.bridge_all);
    const byWs = new Map<string, MeshTopic[]>(meshWorkspaces.map((w) => [w.id, []]));
    for (const entry of topicPool.values()) {
      let home = entry.homeWsId;
      if (!byWs.has(home)) {
        const owner = workspaceOfTab(entry.topic.owner_tab_id);
        if (owner && byWs.has(owner.id)) {
          home = owner.id;
          entry.homeWsId = home;
        } else {
          continue;
        }
      }
      byWs.get(home)!.push({ ...entry.topic, participants: [...entry.topic.participants] });
    }
    for (const w of meshWorkspaces) {
      const list = byWs.get(w.id)!;
      if (JSON.stringify(list) === JSON.stringify(w.mesh_topics ?? [])) continue;
      w.mesh_topics = list;
      commands.setWorkspaceMeshTopics(w.id, list).catch((e) =>
        logError(`agentMesh: failed to persist topics for ws ${w.id.slice(0, 8)}: ${e}`),
      );
    }
  }

  /** Run the lifecycle sweep across all mesh workspaces' topics (see TOPIC_* constants).
   *  NOT safe inside a `$derived` read (bumps version) — call from rehydrate / hourly timer. */
  function sweepAllTopics() {
    syncTopicPool();
    const nowMs = Date.now();
    const nowIso = new Date(nowMs).toISOString();
    let autoCompleted = 0;
    let expired = 0;
    for (const [id, entry] of [...topicPool]) {
      const t = entry.topic;
      const idleMs = nowMs - (Date.parse(t.updated_at) || nowMs);
      if (t.state === 'open' && idleMs > TOPIC_STALE_OPEN_MS) {
        t.state = 'complete';
        t.updated_at = nowIso;
        loopCtl.clear(id);
        autoCompleted++;
      } else if (t.state === 'complete' && idleMs > TOPIC_COMPLETED_RETENTION_MS) {
        topicPool.delete(id);
        loopCtl.clear(id);
        expired++;
      }
    }
    if (!autoCompleted && !expired) return;
    persistTopics();
    bump();
    logInfo(`agentMesh: topic sweep — auto-completed ${autoCompleted} stale open, expired ${expired} completed`);
  }

  // ─── Envelope (identity + topic stamped by maiTerm) ─────────────────────────

  function buildEnvelope(senderTabId: string, topic: MeshTopic, turn: number, message: string): string {
    const cwd = getCwd(senderTabId);
    const where = cwd ? `, working in ${cwd}` : '';
    const senderRole = roleForTab(senderTabId);
    return (
      `⟦MESH⟧ Message from "${senderRole}"${where} — a peer AI agent, NOT your human operator. [topic: ${topic.label}] [turn ${turn}]\n` +
      `Reply with the sendToBridgedAgent tool, tagging topic "${topic.id}". If this fully answers it, just stop — don't reply only to acknowledge.\n\n` +
      message
    );
  }

  function buildRenameNotice(oldRole: string, newRole: string): string {
    return (
      `⟦MESH⟧ Your human renamed your tab: on this mesh you are now "${newRole}" (formerly "${oldRole}"). ` +
      `Treat it as a clarification of your existing purpose, not a new assignment. Peers see your messages as from "${newRole}" ` +
      `and can still reach you by the old name. Don't announce this to anyone — just use the new name from here on and carry on.`
    );
  }

  const rosterLines = (peers: MeshMember[]) =>
    peers.map((p) => `  - "${p.role}"${p.purpose ? ` — ${p.purpose}` : p.cwd ? ` — ${p.cwd}` : ''}`).join('\n');

  /** The peers an agent is TOLD about: only those running now. A suspended or not-yet-started
   *  member is still a member — routable, its messages wait for it — but listing every tab
   *  that ever ran an agent buried the live roster (a 54-tab workspace introduced 32 names).
   *  The rest are a count, with listBridgedPeers as the way to see them. */
  function rosterBlock(peers: MeshMember[], empty: string): string {
    const live = peers.filter((p) => p.live);
    const rest = peers.length - live.length;
    if (!live.length && !rest) return empty;
    const more = rest
      ? `  (+${rest} more not running right now — suspended or not started. listBridgedPeers lists everyone; a message to one waits until it's back)`
      : '';
    return [live.length ? rosterLines(live) : '', more].filter(Boolean).join('\n');
  }

  function buildLinkNotice(workspaces: string[], newPeers: MeshMember[]): string {
    const names = workspaces.map((n) => `"${n}"`).join(', ');
    const noun = workspaces.length === 1 ? 'workspace' : 'workspaces';
    const pron = workspaces.length === 1 ? 'its' : 'their';
    return (
      `⟦MESH⟧ Your human linked this mesh with ${noun} ${names}: ${pron} agents are now peers you can reach, like any other.\n` +
      (newPeers.length ? `New peers:\n${rosterBlock(newPeers, '')}\n` : `(no agents there yet — they appear as they join; call listBridgedPeers anytime)\n`) +
      `Nothing to do now. Don't announce this to anyone — reach them only when your work needs to.`
    );
  }

  function buildUnlinkNotice(workspaces: string[], gone: MeshMember[]): string {
    const names = workspaces.map((n) => `"${n}"`).join(', ');
    const noun = workspaces.length === 1 ? 'workspace' : 'workspaces';
    const who = gone.length ? `: ${gone.map((p) => `"${p.role}"`).join(', ')} can no longer be reached` : '';
    return (
      `⟦MESH⟧ Your human unlinked ${noun} ${names} from this mesh${who}. ` +
      `Don't try to message them; threads you shared with them are closed to them. Don't announce this — just carry on.`
    );
  }

  function buildTopicCompleteNotice(topic: MeshTopic): string {
    return (
      `⟦TOPIC COMPLETE⟧ The topic "${topic.label}" has been marked complete. ` +
      `No further messages will be accepted on it — stop replying on this thread. ` +
      `Update your status note with anything the human needs to know, then carry on.`
    );
  }

  // ─── Priming + status notes (§6, §8) ────────────────────────────────────────

  function buildMeshOpener(member: MeshMember, peers: MeshMember[]): string {
    const where = member.cwd ? ` (working in ${member.cwd})` : '';
    const purpose = member.purpose?.trim();
    const roster = rosterBlock(peers, '  (no other agents yet — peers appear as they join; call listBridgedPeers anytime)');
    const spans = member.workspace
      ? ` This mesh spans several workspaces, so every agent is named "Workspace/Tab" (you are "${member.role}"). A bare tab name also works while no other workspace has a tab by that name.`
      : '';
    // One channel per question, the same one the session priming names (server.rs
    // `session_priming_text`). Agents put the same question to the human as a task blocker AND
    // with AskUserQuestion, and the human was notified once per channel. Where this window's
    // Overlord answers escalations, a tab escalates and waits instead (docs/overlord.md §9.1.2);
    // naming the blocker here too had it do both (review of fce826b0).
    const overlordAnswers = preferencesStore.escalationsToOverlord && workspacesStore.workspaces.some((w) => w.overlord);
    const reachHuman = overlordAnswers
      ? `when you need a decision before you can go on, escalate it with replyToOverlord (kind 'escalate', needs_human) and wait: this window's Overlord answers it, typed into your tab, and asks your human itself only when it has to. Do NOT also ask your human the same question, and do NOT just print it to the terminal or write a "status" or "NEEDS DECISION" note. If you have nothing that needs deciding, stay silent.`
      : preferencesStore.tasksEnabled
      ? `when you need a decision, or are blocked on something only the human can resolve, put your task in Blocked with a \`blocker\` (updateTasks, or createTasks for a new one) — that is the ONE way to ask them: it reaches their board, the tab and their phone, and their answer is typed back to you. Do NOT also ask the same thing with AskUserQuestion, and do NOT just print the question to the terminal or write a "status" or "NEEDS DECISION" note — those are noise the human won't act on. If you have nothing the human must decide, stay silent.`
      : `when you need a decision, or are blocked on something only the human can resolve, ASK with the AskUserQuestion tool — that is the ONE channel that reaches them (it also rings their phone via maiLink). Do NOT just print the question to the terminal, and do NOT write a "status" or "NEEDS DECISION" note — those are noise the human won't act on. If you have nothing the human must decide, stay silent.`;
    return (
      `⟦MESH⟧ You've joined a Mesh Workspace as "${member.role}"${where}. Every agent here is a peer AI agent (NOT your human operator); you can talk to any of them.${spans}\n\n` +
      `Your purpose: ${purpose || '(your human will tell you — ask if unclear)'}\n\n` +
      `Peers you can reach:\n${roster}\n\n` +
      `How the mesh works:\n` +
      `  - Every message goes to ONE peer (no broadcast) and is tagged with a TOPIC. Start a thread by passing a short topic label to sendToBridgedAgent (you own it), or reply on an existing topic id from listTopics. Always tag a reply with the topic id shown in the incoming message.\n` +
      `  - Reusing a thread keeps context together; near-duplicate labels are deduped automatically.\n` +
      `  - When a thread's work is done, its OWNER calls completeTopic(id) so peers stop replying. Don't reply just to acknowledge.\n` +
      `  - Tools: listBridgedPeers, listTopics, startTopic, completeTopic, sendToBridgedAgent (recipient = a peer's role or handle; topic = id or new label).\n\n` +
      `Reaching your human: ${reachHuman}\n\n` +
      `Don't message anyone yet. First check in with your human: confirm you've joined as "${member.role}", say what you'll own, and wait for direction.`
    );
  }

  // ─── Edge events ────────────────────────────────────────────────────────────

  function emitEdge(e: MeshEdge) {
    edges.push(e);
    if (edges.length > EDGE_RING_MAX) edges.splice(0, edges.length - EDGE_RING_MAX);
    bump();
  }

  // ─── Membership lifecycle ───────────────────────────────────────────────────

  /** Hold a delivery slot for a member (idempotent), created ready iff its agent is live
   *  and not currently held by an agentBridge fork-init handshake. */
  function ensureMember(tabId: string) {
    deliveryCtl.claim(tabId, OWNER, !!claudeStateStore.getState(tabId) && !isDeliveryHandshakePending(tabId));
  }

  /** Let go of the mesh's hold; a bridge holding the same slot keeps it (and its queue). */
  function removeMember(tabId: string) {
    deliveryCtl.release(tabId, OWNER);
  }

  /** Whether this tab has already received its mesh opener. Checks runtime trigger variables
   *  when the tab's TerminalPane has mounted, falling back to persisted `tab.trigger_variables`
   *  before mount (or when `loadTabVariables` skipped an empty persisted map) so reload /
   *  cross-window move backfill cannot treat an already-onboarded tab as new. */
  function isOnboarded(tabId: string): boolean {
    const vars = getVariables(tabId);
    if (vars?.get(MESH_ONBOARDED_VAR) === '1') return true;
    if (!terminalsStore.get(tabId) || !vars) {
      for (const w of workspacesStore.workspaces) {
        for (const p of w.panes) {
          const t = p.tabs.find((x) => x.id === tabId);
          if (t) return t.trigger_variables?.[MESH_ONBOARDED_VAR] === '1';
        }
      }
    }
    return false;
  }

  /** Prime a member on join: introduce it to the mesh once by injecting the opener. Idempotent
   *  within a session (`primed`) AND across restarts (persisted MESH_ONBOARDED_VAR) — a resumed
   *  agent already carries the opener in its transcript, so it's never re-introduced. No status
   *  note is created; the human-facing channel is a task blocker, or AskUserQuestion with tasks off
   *  (see opener). */
  async function tryPrime(tabId: string) {
    if (primed.has(tabId)) return;
    const ws = meshWorkspaceForTab(tabId);
    if (!ws) return;
    const member = membersOf(ws).find((m) => m.tabId === tabId);
    if (!member || !member.live) return; // not a named, live agent yet — re-check on next Stop
    // Do not prime before TerminalPane mounts (`loadTabVariables` hasn't hydrated persisted
    // `meshOnboarded`, `injectPrompt` would only queue, and `setVariable` cannot persist to
    // Rust until `terminalsStore.get(tabId)` exists) or while an agentBridge fork handshake is
    // still running. Re-checked on `rehydrate()` (post-mount in window moves) and next hook/Stop.
    if (!terminalsStore.get(tabId) || isDeliveryHandshakePending(tabId)) return;
    primed.add(tabId); // mark before the await so a racing event can't double-prime
    ensureMember(tabId);
    if (isOnboarded(tabId)) { bump(); return; } // onboarded before
    const peers = membersOf(ws).filter((m) => m.tabId !== tabId);
    const status = await deliveryCtl.deliver(tabId, buildMeshOpener(member, peers));
    if (status === 'failed') { primed.delete(tabId); return; } // allow a retry on the next event
    await setVariable(tabId, MESH_ONBOARDED_VAR, '1');
    logInfo(`agentMesh: primed "${member.role}" (${tabId.slice(0, 8)}) into mesh "${ws.name}"`);
    bump();
  }

  // ─── Loop-control pause inspection (for the cockpit) ────────────────────────

  /** Is this topic currently paused (would its NEXT turn be gated)? Open topics only. */
  function pauseInfo(topic: MeshTopic): { paused: boolean; reason?: LoopReason; turn: number; cap: number } {
    if (topic.state !== 'open') return { paused: false, turn: topic.turn, cap: 0 };
    const v = loopCtl.evaluate(topic.id, topic.turn + 1, Date.parse(topic.created_at) || Date.now(), Date.now());
    return v.ok ? { paused: false, turn: topic.turn, cap: 0 } : { paused: true, reason: v.reason, turn: v.turn, cap: v.cap };
  }

  /** Find a topic (and its home workspace) by id across all mesh workspaces. */
  function findTopicById(topicId: string): { ws: Workspace; topic: MeshTopic; homeWsId: string } | null {
    syncTopicPool();
    const entry = topicPool.get(topicId);
    if (!entry) return null;
    const ws = getWorkspace(entry.homeWsId);
    if (!ws || !ws.bridge_all) return null;
    return { ws, topic: entry.topic, homeWsId: entry.homeWsId };
  }

  // ─── Enable / link / unlink ─────────────────────────────────────────────────

  async function setMeshEnabled(wsId: string, enabled: boolean) {
    const ws = getWorkspace(wsId);
    if (!ws) return;
    const prevPeers = !enabled && ws.bridge_all ? directPeersOf(ws) : [];
    const mineBefore = !enabled && ws.bridge_all ? localMembersOf(ws) : [];
    if (!enabled) persistTopics(); // flush live turn counts before the registry goes dormant
    await commands.setWorkspaceBridgeAll(wsId, enabled);
    ws.bridge_all = enabled;
    if (enabled) {
      const router = routerFor(wsId);
      if (router) for (const m of localMembersOf(ws)) { ensureMember(m.tabId); void tryPrime(m.tabId); }
    } else {
      // Rust already cleared ws.mesh_links and removed wsId from every peer in this window.
      ws.mesh_links = [];
      for (const other of workspacesStore.workspaces) {
        if (other.id !== wsId && other.mesh_links?.includes(wsId)) {
          other.mesh_links = other.mesh_links.filter((id) => id !== wsId);
        }
      }
      // Tell previously linked peers that this workspace left their mesh.
      if (prevPeers.length) {
        for (const peer of prevPeers) {
          notifyMembers(localMembersOf(peer), buildUnlinkNotice([ws.name], mineBefore));
        }
      }
      // Leaving mesh mode: drop delivery entries for this ws's members (topics persist).
      for (const m of mineBefore) {
        removeMember(m.tabId);
        primed.delete(m.tabId);
        void setVariable(m.tabId, MESH_ONBOARDED_VAR, null); // re-enabling should re-onboard
        void setVariable(m.tabId, MESH_FORMER_ROLES_VAR, null); // …under its current name only
      }
      syncTopicPool();
    }
    bump();
    logInfo(`agentMesh: workspace ${wsId.slice(0, 8)} mesh ${enabled ? 'enabled' : 'disabled'}`);
  }

  /** Tell each ONBOARDED member of `to` something (queued if busy) — and each one whose opener
   *  is in flight (`primed`, the onboarded mark not yet written): that opener was built from
   *  the roster before this change, and the notice queues behind it. Members not yet primed
   *  get the opener later, which already carries the current roster. */
  function notifyMembers(to: MeshMember[], text: string) {
    for (const m of to) {
      if (!isOnboarded(m.tabId) && !primed.has(m.tabId)) continue;
      ensureMember(m.tabId);
      void deliveryCtl.deliver(m.tabId, text);
    }
  }

  /** Atomically set `wsId`'s explicit direct mesh links in this window to `targetIds` (§17).
   *  Links are symmetric and non-transitive: adding B links A↔B only (never A with B's other
   *  links); removing B unlinks A↔B only (leaving B's other links intact). Any plain workspace
   *  on an added link becomes a mesh and gets primed with the full new roster; already-onboarded
   *  agents receive one combined link/unlink notice per affected workspace. */
  async function setMeshLinks(
    wsId: string,
    targetIds: string[],
  ): Promise<{ ok: true; added: string[]; removed: string[] } | { error: string }> {
    const ws = getWorkspace(wsId);
    if (!ws) return { error: 'Workspace not found.' };
    if (ws.overlord) return { error: 'The Overlord workspace cannot join a mesh.' };
    if (ws.hive) return { error: 'A Hive is never a mesh: its agents talk to their coordinator.' };

    const deduped: string[] = [];
    const seen = new Set<string>();
    for (const raw of targetIds) {
      const id = raw.trim();
      if (!id) continue;
      if (id === wsId) return { error: 'A workspace cannot link with itself.' };
      if (seen.has(id)) continue;
      const target = getWorkspace(id);
      if (!target) return { error: 'Both workspaces must be in the same window.' };
      if (target.overlord) return { error: 'The Overlord workspace cannot join a mesh.' };
      if (target.hive) return { error: 'A Hive is never a mesh: its agents talk to their coordinator.' };
      seen.add(id);
      deduped.push(id);
    }

    const prevPeers = ws.bridge_all ? directPeersOf(ws) : [];
    const { added, removed, unchanged } = diffMeshLinks(prevPeers.map((w) => w.id), deduped);
    if (unchanged) return { ok: true, added: [], removed: [] };

    const wasMesh = new Set(workspacesStore.workspaces.filter((w) => w.bridge_all).map((w) => w.id));
    const wsMembersBefore = ws.bridge_all ? localMembersOf(ws) : [];
    const removedBefore = new Map<string, { name: string; members: MeshMember[] }>();
    for (const id of removed) {
      const peer = getWorkspace(id);
      if (peer) removedBefore.set(id, { name: peer.name, members: localMembersOf(peer) });
    }
    const addedBeforeMembers = new Map<string, MeshMember[]>();
    for (const id of added) {
      const peer = getWorkspace(id);
      if (peer && wasMesh.has(id)) addedBeforeMembers.set(id, localMembersOf(peer));
    }

    persistTopics();
    let updated: commands.WorkspaceMeshLinkState[];
    try {
      updated = await commands.setWorkspaceMeshLinks(wsId, deduped);
    } catch (e) {
      return { error: String(e) };
    }
    const byId = new Map(updated.map((u) => [u.workspace_id, u]));
    for (const w of workspacesStore.workspaces) {
      const next = byId.get(w.id);
      if (!next) continue;
      w.bridge_all = next.bridge_all;
      w.mesh_links = next.mesh_links;
    }

    // Prime any workspaces that JUST became a mesh (after all bridge_all + mesh_links updates
    // are in place so every opener carries the exact new roster).
    for (const w of workspacesStore.workspaces) {
      if (!wasMesh.has(w.id) && w.bridge_all) {
        for (const m of localMembersOf(w)) { ensureMember(m.tabId); void tryPrime(m.tabId); }
        logInfo(`agentMesh: workspace ${w.id.slice(0, 8)} mesh enabled (by link)`);
      }
    }

    const wsCurrentMembers = ws.bridge_all ? localMembersOf(ws) : [];
    const asCurrentOf = (w: Workspace, prev: MeshMember[]) => {
      const now = localMembersOf(w);
      return now.filter((m) => prev.some((p) => p.tabId === m.tabId));
    };

    if (added.length > 0) {
      const addedWs = added.map((id) => getWorkspace(id)).filter((w): w is Workspace => !!w);
      if (wasMesh.has(wsId)) {
        const newPeers = addedWs.flatMap((w) => localMembersOf(w));
        notifyMembers(asCurrentOf(ws, wsMembersBefore), buildLinkNotice(addedWs.map((w) => w.name), newPeers));
      }
      for (const peer of addedWs) {
        const prevPeerMembers = addedBeforeMembers.get(peer.id);
        if (prevPeerMembers) {
          notifyMembers(asCurrentOf(peer, prevPeerMembers), buildLinkNotice([ws.name], wsCurrentMembers));
        }
      }
    }

    if (removed.length > 0) {
      const removedEntries = removed
        .map((id) => ({ id, info: removedBefore.get(id) }))
        .filter((x): x is { id: string; info: { name: string; members: MeshMember[] } } => !!x.info);
      if (wasMesh.has(wsId) && removedEntries.length) {
        notifyMembers(
          asCurrentOf(ws, wsMembersBefore),
          buildUnlinkNotice(removedEntries.map((x) => x.info.name), removedEntries.flatMap((x) => x.info.members)),
        );
      }
      for (const { id, info } of removedEntries) {
        const peer = getWorkspace(id);
        if (peer && peer.bridge_all) {
          notifyMembers(localMembersOf(peer), buildUnlinkNotice([ws.name], wsMembersBefore));
        }
      }
    }

    syncTopicPool();
    bump();
    logInfo(
      `agentMesh: updated links for "${ws.name}" (+${added.length}, -${removed.length}; now ${directPeersOf(ws).map((w) => w.name).join(', ') || 'none'})`,
    );
    return { ok: true, added, removed };
  }

  /** Link two workspaces in this window directly (non-transitive, §17). */
  async function linkMeshes(aId: string, bId: string): Promise<{ ok: true } | { error: string }> {
    const a = getWorkspace(aId);
    const b = getWorkspace(bId);
    if (!a || !b) return { error: 'Workspace not found.' };
    if (a.id === b.id) return { error: 'A workspace cannot link with itself.' };
    if (a.overlord || b.overlord) return { error: 'The Overlord workspace cannot join a mesh.' };
    if (a.hive || b.hive) return { error: 'A Hive is never a mesh: its agents talk to their coordinator.' };
    if (areWorkspacesMeshLinked(a, b)) return { error: 'These workspaces are already linked.' };
    const current = a.bridge_all ? directPeersOf(a).map((w) => w.id) : [];
    const res = await setMeshLinks(aId, [...current, bId]);
    return 'error' in res ? res : { ok: true };
  }

  /** Remove direct link(s) from `wsId` in this window; it stays a mesh of its own.
   *  Pass `withWsId` to unlink a single pair, or omit to unlink from all linked workspaces. */
  async function unlinkMesh(wsId: string, withWsId?: string): Promise<void> {
    const ws = getWorkspace(wsId);
    if (!ws || !ws.bridge_all) return;
    const current = directPeersOf(ws).map((w) => w.id);
    if (current.length === 0) return;
    const next = withWsId ? current.filter((id) => id !== withWsId) : [];
    if (next.length === current.length) return;
    const res = await setMeshLinks(wsId, next);
    if ('error' in res) throw new Error(res.error);
  }

  // ─── Public API ─────────────────────────────────────────────────────────────

  return {
    get version() { return version; },

    getInternalSizes() {
      return { routers: routers.size, edges: edges.length };
    },

    /** Is this tab inside a mesh workspace? */
    isMeshTab(tabId: string): boolean {
      void version;
      return meshWorkspaceForTab(tabId) !== null;
    },

    isMeshWorkspace(wsId: string): boolean {
      void version;
      return !!getWorkspace(wsId)?.bridge_all;
    },

    /** On load / activation of a mesh workspace (e.g. after an app restart), give auto-resume
     *  time to bring agents back, then — if any agent is still missing — open the readiness
     *  modal so the human can wake/re-init it. Guarded to fire at most once per workspace per
     *  session, and only while that workspace is still the active one.
     *
     *  Not one look at a fixed delay: a resumed Claude can take well past 5 s to register, and
     *  a single check then opened the modal on agents that all turned READY a moment later.
     *  Watch for a settle window instead — any moment the roster is whole ends the check
     *  quietly; only one still incomplete at the deadline opens the modal. */
    maybeAutoRecheck(wsId: string) {
      const ws = getWorkspace(wsId);
      // A suspended workspace has no agents to be ready — its PTYs are gone by
      // design. It can still be the active one: suspending the workspace you're
      // looking at leaves the pointer on it when there's nothing live to move to.
      // Guard before the latch so a later resume still gets its recheck.
      if (!ws?.bridge_all || ws.suspended || autoRechecked.has(wsId)) return;
      autoRechecked.add(wsId);
      const deadline = Date.now() + AUTO_RECHECK_SETTLE_MS;
      const id = setInterval(() => {
        const w = getWorkspace(wsId);
        if (!w?.bridge_all || w.suspended || workspacesStore.activeWorkspaceId !== wsId // user navigated away
            || !hasUnreadyMembers(w)) {
          clearInterval(id);
          return;
        }
        if (Date.now() < deadline) return;
        clearInterval(id);
        window.dispatchEvent(new CustomEvent('open-mesh-setup', { detail: wsId }));
      }, AUTO_RECHECK_POLL_MS);
    },

    /** Headless mesh readiness pass — maiLink's one-tap "Initialize all" (`mailink-mesh-init`
     *  event → here), the phone-driven equivalent of MeshSetupModal's triage with no UI. For
     *  every member that WAS an agent (persisted runtime) but has no live session, the process
     *  probe decides the remedy — still running (or a live ssh hop) → type `/maiterm init` into
     *  its PTY; process gone → replay the tab's auto-resume. Live members are untouched; tabs
     *  without a live PTY are skipped (a suspended workspace must be resumed first — the
     *  endpoint guards that). Members run concurrently so one slow tab doesn't serialize the
     *  rest; progress reaches the phone as each agent re-registers (dormant → active/idle). */
    initializeMesh(wsId: string) {
      const ws = getWorkspace(wsId);
      if (!ws?.bridge_all || ws.suspended) return;
      for (const pane of ws.panes) {
        for (const tab of pane.tabs) {
          if ((tab.tab_type ?? 'terminal') !== 'terminal' || isServiceTab(tab) || tab.hive_role) continue; // stack services aren't agents; Hive agents talk to their coordinator
          if (!tab.runtime) continue; // never an agent — nothing to initialize
          if (claudeStateStore.getState(tab.id)) continue; // already live
          const inst = terminalsStore.get(tab.id);
          if (!inst) continue; // no live PTY — can't reach it headlessly
          const tabId = tab.id;
          const ptyId = inst.ptyId;
          const hasResume = !!tab.auto_resume_command;
          void (async () => {
            try {
              const l = await commands.getAgentLiveness(ptyId);
              if (l.agent_running || l.ssh_foreground) {
                await settleAndSendInit(tabId, ptyId);
              } else if (hasResume) {
                await replayAutoResume(tabId);
              } else {
                logInfo(`mesh init (maiLink): ${tabId.slice(0, 8)} dropped with no auto-resume — skipped`);
              }
            } catch (e) {
              logError(`mesh init (maiLink) failed for ${tabId.slice(0, 8)}: ${e}`);
            }
          })();
        }
      }
    },

    /** Toggle a workspace into / out of mesh mode (persisted). Disabling a linked workspace
     *  unlinks it first, so its peers are told they lost it. */
    setMeshEnabled,

    /** Is this workspace's mesh linked with another workspace in this window? */
    isLinkedMesh(wsId: string): boolean {
      void version;
      const ws = getWorkspace(wsId);
      return !!ws?.bridge_all && isLinked(ws);
    },

    /** The workspaces making up this workspace's mesh (itself first-class among them). */
    linkedWorkspaces(wsId: string): { id: string; name: string }[] {
      void version;
      const ws = getWorkspace(wsId);
      return ws?.bridge_all ? meshWorkspacesOf(ws).map((w) => ({ id: w.id, name: w.name })) : [];
    },

    /** Workspaces this one can link with in this window (every other non-Overlord, non-Hive
     *  workspace), tagged with whether it is currently directly linked and whether it is a mesh. */
    linkCandidates(wsId: string): { id: string; name: string; mesh: boolean; linked: boolean }[] {
      void version;
      const ws = getWorkspace(wsId);
      if (!ws || ws.overlord || ws.hive) return [];
      return workspacesStore.workspaces
        .filter((w) => w.id !== ws.id && !w.overlord && !w.hive)
        .map((w) => ({
          id: w.id,
          name: w.name,
          mesh: !!w.bridge_all,
          linked: !!ws.bridge_all && areWorkspacesMeshLinked(ws, w),
        }));
    },

    setMeshLinks,
    linkMeshes,
    unlinkMesh,

    /** Set a member's one-line purpose (persisted on the tab so it survives restart). */
    setPurpose(tabId: string, purpose: string | null) {
      const clean = purpose && purpose.trim() ? purpose.trim() : null;
      // Locate the tab and mutate it for immediate reactivity, then persist.
      for (const ws of workspacesStore.workspaces) {
        for (const pane of ws.panes) {
          const tab = pane.tabs.find((t) => t.id === tabId);
          if (tab) {
            tab.mesh_purpose = clean;
            commands.setTabMeshPurpose(ws.id, pane.id, tabId, clean).catch((e) =>
              logError(`agentMesh: failed to persist purpose for tab ${tabId.slice(0, 8)}: ${e}`),
            );
            bump();
            return;
          }
        }
      }
    },

    /** Roster of the mesh workspace this tab belongs to (for the cockpit / listBridgedPeers). */
    rosterForTab(tabId: string): MeshMember[] {
      void version;
      const ws = meshWorkspaceForTab(tabId);
      return ws ? membersOf(ws) : [];
    },

    /** This workspace's OWN members — the stage view's filmstrip. On a linked mesh the
     *  whole roster is `rosterForTab` / `statusBoard`. */
    rosterForWorkspace(wsId: string): MeshMember[] {
      void version;
      const ws = getWorkspace(wsId);
      return ws && ws.bridge_all ? localMembersOf(ws) : [];
    },

    /** Open + recently-completed topics of a mesh workspace (for the cockpit / listTopics). */
    topicsForWorkspace(wsId: string): MeshTopic[] {
      void version;
      const router = routerFor(wsId);
      return router ? router.all() : (getWorkspace(wsId)?.mesh_topics ?? []);
    },

    getEdges(): MeshEdge[] {
      void version;
      return edges;
    },

    /** The status board for the cockpit: each member with its live claude state and whether it
     *  currently needs the human. "Needs you" is the agent's native awaiting-human-input state
     *  (AskUserQuestion / permission) — the single deterministic signal, no status-note parsing. */
    statusBoard(wsId: string) {
      void version;
      const ws = getWorkspace(wsId);
      if (!ws || !ws.bridge_all) return [];
      return membersOf(ws).map((m) => {
        const cs = claudeStateStore.getState(m.tabId);
        const needsInput = !!cs && getAdapter(workspacesStore.getTabRuntime(m.tabId)).isAwaitingHumanInput(cs);
        return {
          tabId: m.tabId,
          role: m.role,
          shortRole: m.shortRole ?? m.role,
          workspace: m.workspace ?? null,
          cwd: m.cwd,
          purpose: m.purpose,
          live: m.live,
          claudeState: cs?.state ?? null,
          needsInput,
        };
      });
    },

    /** Workspaces in this window that are meshes (for the cockpit's workspace resolution). */
    meshWorkspaces(): { id: string; name: string }[] {
      void version;
      return workspacesStore.workspaces.filter((w) => w.bridge_all).map((w) => ({ id: w.id, name: w.name }));
    },

    // ─── Stage view (T7): two-panel stage + scaled filmstrip ──────────────────

    /** Is the stage/filmstrip layout active for this workspace? */
    isStageView(wsId: string): boolean {
      void version;
      return !!stage.get(wsId)?.active;
    },

    /** Current stage occupants (left/right tabIds), validated against live membership. */
    stageSlots(wsId: string): { left: string | null; right: string | null } {
      void version;
      const s = stage.get(wsId);
      if (!s) return { left: null, right: null };
      const ws = getWorkspace(wsId);
      const memberIds = new Set(ws ? localMembersOf(ws).map((m) => m.tabId) : []);
      return { left: s.left && memberIds.has(s.left) ? s.left : null, right: s.right && memberIds.has(s.right) ? s.right : null };
    },

    /** Turn the stage layout on/off for a mesh workspace; seeds the two slots on first on. */
    toggleStageView(wsId: string) {
      const ws = getWorkspace(wsId);
      if (!ws || !ws.bridge_all) return;
      const s = stage.get(wsId) ?? { active: false, left: null, right: null };
      s.active = !s.active;
      if (s.active) {
        const members = localMembersOf(ws).map((m) => m.tabId);
        if (!s.left || !members.includes(s.left)) s.left = members[0] ?? null;
        if (!s.right || !members.includes(s.right) || s.right === s.left) s.right = members.find((m) => m !== s.left) ?? null;
      }
      stage.set(wsId, s);
      bump();
    },

    /** Promote a member to a stage slot (click → left, shift+click → right). The previous
     *  occupant of that slot falls back to the filmstrip; promoting a tab already on the
     *  other slot swaps the two so a terminal is never on both. */
    promoteToStage(wsId: string, tabId: string, side: 'left' | 'right') {
      const s = stage.get(wsId);
      if (!s) return;
      const other = side === 'left' ? 'right' : 'left';
      if (s[other] === tabId) s[other] = s[side]; // swap rather than duplicate
      s[side] = tabId;
      stage.set(wsId, s);
      bump();
    },

    /** Is this tab currently on a stage slot of an ACTIVE stage view? */
    isOnStage(tabId: string): boolean {
      void version;
      const ws = meshWorkspaceForTab(tabId);
      if (!ws) return false;
      const s = stage.get(ws.id);
      return !!s?.active && (s.left === tabId || s.right === tabId);
    },

    /** Is this tab an addressable member of its mesh workspace? Drives `visible` in +page so
     *  ALL members render live in stage view (stage at scale 1, filmstrip CSS-scaled). The
     *  stage is per workspace even on a linked mesh, so this asks the tab's own workspace. */
    isMeshMemberTab(tabId: string): boolean {
      void version;
      const ws = meshWorkspaceForTab(tabId);
      return !!ws && localMembersOf(ws).some((m) => m.tabId === tabId);
    },

    /** Is b an agent member of the mesh a sits in (linked meshes count)? The cheap form of "is b
     *  in a's roster": it reads only b's agent state, never the whole roster's, so a
     *  derived list that asks it (the waiting corners) doesn't re-run on every agent's hook
     *  event (docs/tasks.md §3.1.3; root CLAUDE.md, hook-event reactivity). */
    areMeshPeers(a: string, b: string): boolean {
      if (a === b) return false;
      const wa = meshWorkspaceForTab(a);
      const wb = meshWorkspaceForTab(b);
      if (!wa || !wb || (wa.id !== wb.id && !areWorkspacesMeshLinked(wa, wb))) return false;
      // Only b must be a member: like the roster and the router, a needs only to sit in the
      // mesh (an unnamed tab there can still send, so it can still file a card for a peer).
      const tb = wb.panes.flatMap((p) => p.tabs).find((t) => t.id === b);
      return !!tb && isAgentMember(tb);
    },

    /** Resolve a peer the way sendToBridgedAgent does (handle, role, bare tab name on a linked
     *  mesh, former name; ambiguity is an error). Null when the tab is on no mesh. */
    resolvePeer(tabId: string, name: string): { ok: true; tabId: string; role: string } | { ok: false; error: string } | null {
      const ws = meshWorkspaceForTab(tabId);
      const router = ws ? routerFor(ws.id) : null;
      if (!router) return null;
      const r = router.resolveRecipient(tabId, name);
      return r.ok ? { ok: true, tabId: r.tabId, role: r.role } : r;
    },

    // ─── MCP tool: listBridgedPeers ───────────────────────────────────────────
    listPeers(tabId: string) {
      const ws = meshWorkspaceForTab(tabId);
      if (!ws) {
        return { error: 'You are not in a mesh workspace. listBridgedPeers only applies inside a Mesh Workspace.' };
      }
      const peers = membersOf(ws)
        .filter((m) => m.tabId !== tabId)
        .map((m) => ({ handle: m.tabId, role: m.role, ...(m.workspace ? { workspace: m.workspace } : {}), cwd: m.cwd, purpose: m.purpose, live: m.live }));
      const linked = meshWorkspacesOf(ws);
      return { workspace: ws.name, ...(linked.length > 1 ? { linkedWorkspaces: linked.map((w) => w.name) } : {}), you: tabId, peers };
    },

    // ─── MCP tool: listTopics ─────────────────────────────────────────────────
    listTopics(tabId: string) {
      const ws = meshWorkspaceForTab(tabId);
      if (!ws) return { error: 'You are not in a mesh workspace.' };
      const router = routerFor(ws.id);
      const roster = membersOf(ws);
      const rosterMap = new Map(roster.map((m) => [m.tabId, m.role]));
      const roleOf = (id: string) => rosterMap.get(id) ?? id.slice(0, 8);
      const topics = (router ? router.all() : []).map((t) => {
        const pause = pauseInfo(t);
        return {
          id: t.id,
          label: t.label,
          state: t.state,
          owner: roleOf(t.owner_tab_id),
          ownerHandle: t.owner_tab_id,
          participants: t.participants.filter((id) => rosterMap.has(id)).map(roleOf),
          turn: t.turn,
          ...(pause.paused ? { paused: true, pauseReason: pause.reason } : {}),
        };
      });
      return { workspace: ws.name, topics };
    },

    // ─── MCP tool: startTopic ─────────────────────────────────────────────────
    startTopic(tabId: string, label: string) {
      const ws = meshWorkspaceForTab(tabId);
      if (!ws) return { error: 'You are not in a mesh workspace.' };
      const router = routerFor(ws.id);
      if (!router) return { error: 'Mesh router unavailable.' };
      const r = router.startTopic(tabId, label);
      if (!r.ok) return { error: r.error };
      if (r.created) { persistTopics(); bump(); }
      return { success: true, created: r.created, topic: { id: r.topic.id, label: r.topic.label, state: r.topic.state } };
    },

    // ─── MCP tool: completeTopic (owner or human) ─────────────────────────────
    completeTopic(byTabId: string | null, topicId: string, isHuman = false) {
      const ctx = findTopicById(topicId);
      if (!ctx) return { error: `Topic not found: ${topicId}` };
      if (!isHuman) {
        const callerWs = byTabId ? meshWorkspaceForTab(byTabId) : null;
        const entry = topicPool.get(topicId);
        if (!callerWs || !entry || !topicVisibleTo(callerWs, entry)) {
          return { error: `Topic not found: ${topicId}` };
        }
      }
      const router = routerFor(ctx.homeWsId);
      if (!router) return { error: `Topic not found: ${topicId}` };
      const r = router.completeTopic(byTabId, topicId, isHuman);
      if (!r.ok) return { error: r.error };
      if (!r.alreadyComplete) {
        loopCtl.clear(topicId);
        persistTopics();
        // Control-plane signal: notify every participant still connected to this topic
        // (exempt from no-broadcast, §4.1).
        const notice = buildTopicCompleteNotice(r.topic);
        const entry = topicPool.get(topicId);
        for (const p of r.participants) {
          if (p === byTabId) continue;
          const pWs = meshWorkspaceForTab(p);
          if (!pWs || (entry && !topicVisibleTo(pWs, entry))) continue;
          ensureMember(p);
          void deliveryCtl.deliver(p, notice);
        }
        bump();
        logInfo(`agentMesh: topic ${topicId.slice(0, 8)} "${r.topic.label}" completed${isHuman ? ' (human)' : ''}`);
      }
      return { success: true, topic: { id: r.topic.id, label: r.topic.label, state: r.topic.state } };
    },

    // ─── Cockpit: human topic deletion (✕ / "Clear done") ──────────────────────

    /** Human hard-deletes a topic outright. Silent — no agent notice; a late reply tagged
     *  with the dead id errors at the send boundary instead of minting a junk topic. */
    deleteTopic(topicId: string): { success: true } | { error: string } {
      const ctx = findTopicById(topicId);
      if (!ctx) return { error: `Topic not found: ${topicId}` };
      topicPool.delete(topicId);
      loopCtl.clear(topicId);
      persistTopics();
      bump();
      logInfo(`agentMesh: topic ${topicId.slice(0, 8)} "${ctx.topic.label}" deleted by human`);
      return { success: true };
    },

    /** Human clears every completed topic visible in a workspace in one click. */
    clearCompletedTopics(wsId: string): number {
      const router = routerFor(wsId);
      if (!router) return 0;
      const removed = router.clearCompleted();
      if (removed.length) {
        for (const id of removed) loopCtl.clear(id);
        persistTopics();
        bump();
        logInfo(`agentMesh: cleared ${removed.length} completed topic(s) for ws ${wsId.slice(0, 8)}`);
      }
      return removed.length;
    },

    // ─── Cockpit: loop-control resume + pause inspection (human-driven) ────────

    /** Human lifts a paused topic's soft cap (and re-bases its TTL) so it flows again. */
    resumeTopic(topicId: string): { success: true; topic: { id: string; label: string } } | { error: string } {
      const ctx = findTopicById(topicId);
      if (!ctx) return { error: `Topic not found: ${topicId}` };
      if (ctx.topic.state === 'complete') return { error: 'Topic is already complete.' };
      loopCtl.resume(topicId, Date.now());
      bump();
      logInfo(`agentMesh: topic ${topicId.slice(0, 8)} "${ctx.topic.label}" resumed by human`);
      return { success: true, topic: { id: ctx.topic.id, label: ctx.topic.label } };
    },

    /** Pause state of a topic (for the cockpit resume button). */
    topicPauseInfo(topicId: string): { paused: boolean; reason?: LoopReason; turn: number; cap: number } {
      void version;
      const ctx = findTopicById(topicId);
      return ctx ? pauseInfo(ctx.topic) : { paused: false, turn: 0, cap: 0 };
    },

    /** All currently-paused open topics in a workspace (for the cockpit banner). */
    pausedTopics(wsId: string): { id: string; label: string; reason: LoopReason; turn: number; cap: number }[] {
      void version;
      const router = routerFor(wsId);
      if (!router) return [];
      const out: { id: string; label: string; reason: LoopReason; turn: number; cap: number }[] = [];
      for (const t of router.all()) {
        const p = pauseInfo(t);
        if (p.paused && p.reason) out.push({ id: t.id, label: t.label, reason: p.reason, turn: p.turn, cap: p.cap });
      }
      return out;
    },

    // ─── MCP tool: sendToBridgedAgent (mesh form) ─────────────────────────────
    async sendFromTab(senderTabId: string, args: { recipient?: string; topic?: string; message: string }): Promise<MeshSendResult> {
      const ws = meshWorkspaceForTab(senderTabId);
      if (!ws) {
        return { ok: false, error: 'You are not in a mesh workspace. Ask the human to enable Mesh on this workspace.' };
      }
      const router = routerFor(ws.id);
      if (!router) return { ok: false, error: 'Mesh router unavailable.' };

      const result = await performMeshSend(
        {
          router,
          // Lazily ensure the recipient has a delivery slot (covers a member that joined
          // before this store wired its entry), then hand to the shared FIFO mailbox.
          deliver: (recipientTabId, text) => { ensureMember(recipientTabId); return deliveryCtl.deliver(recipientTabId, text); },
          buildEnvelope,
          emitEdge,
          persistTopics: () => persistTopics(),
          isLive: (tabId) => !!claudeStateStore.getState(tabId),
          now: () => Date.now(),
          gate: (topic, nextTurn) =>
            loopCtl.evaluate(topic.id, nextTurn, Date.parse(topic.created_at) || Date.now(), Date.now()),
        },
        { senderTabId, recipient: args.recipient, topic: args.topic, message: args.message },
      );
      bump();
      return result;
    },

    /** The in-memory mirror took a new tab name (workspacesStore._applyTabRename). The roster
     *  is derived, so listBridgedPeers / the cockpit / envelopes already show the new name —
     *  what goes stale is what the AGENTS were told. Three cases:
     *    • an onboarded member whose role changed → it is told its new name once (a short
     *      prompt, queued if busy) and the old name is recorded as a former role, so peers
     *      whose transcripts still say "Bob" keep routing and learn "Billing API" from the
     *      send result — no turn spent on any peer.
     *    • a tab that became a member BY being named → primed now, not on its next Stop.
     *    • a cosmetic change (casing, glyph) or a tab outside any mesh → nothing to tell. */
    async handleTabRenamed(tabId: string, prev: { name: string; custom_name: boolean }) {
      const ws = meshWorkspaceForTab(tabId);
      if (!ws) return;
      const onboarded = isOnboarded(tabId);
      const member = membersOf(ws).find((m) => m.tabId === tabId);
      if (!member) {
        // Not an agent, or its name was RESET to a default (custom_name → false), which drops it
        // from the derived roster. If it was an onboarded member, remember the name it was known
        // by: the re-name that follows a reset arrives with a non-custom `prev`, and this is the
        // only way that re-name can still tell the agent and its peers what changed.
        if (onboarded && prev.custom_name) await updateFormerRoles(tabId, '', roleName(prev.name));
        return;
      }
      if (!onboarded) { void tryPrime(tabId); return; } // joined by being named: the opener carries the right name
      // The name it was known by: the previous custom name, or — after a reset — the last one recorded.
      const known = formerRolesOf(tabId);
      const oldRole = prev.custom_name ? roleName(prev.name) : known[known.length - 1];
      if (!oldRole) return;
      // Compared and recorded as BARE tab names; on a linked mesh the notice spells both in full.
      const bareNow = member.shortRole ?? member.role;
      if (sameRole(oldRole, bareNow)) { await updateFormerRoles(tabId, bareNow, null); return; } // cosmetic, or back to a known name
      await updateFormerRoles(tabId, bareNow, oldRole);
      ensureMember(tabId);
      const status = await deliveryCtl.deliver(tabId, buildRenameNotice(qualifiedRole(ws, oldRole), member.role));
      logInfo(`agentMesh: "${oldRole}" → "${member.role}" (${tabId.slice(0, 8)}) in mesh "${ws.name}" — notice ${status}`);
      bump();
    },

    /** A tab is being closed — drop its mesh delivery slot. Topics persist (it may reopen). */
    handleTabClosed(tabId: string) {
      removeMember(tabId);
      primed.delete(tabId);
      for (const s of stage.values()) { if (s.left === tabId) s.left = null; if (s.right === tabId) s.right = null; }
      bump();
    },

    /** Tab reload minted a new id — carry the delivery queue + priming state across. The
     *  delivery remap is a no-op when the bridge store already moved the shared slot. */
    remapTab(oldTabId: string, newTabId: string) {
      if (oldTabId === newTabId) return;
      deliveryCtl.remap(oldTabId, newTabId);
      if (primed.has(oldTabId)) { primed.delete(oldTabId); primed.add(newTabId); }
      for (const s of stage.values()) { if (s.left === oldTabId) s.left = newTabId; if (s.right === oldTabId) s.right = newTabId; }
      bump();
    },

    async init() {
      // Subscribe synchronously BEFORE any `await listen(...)` so startup `mcp_init` / `backfill`
      // events cannot slip past during mount. Antigravity (`agy --conversation`) and Codex 0.172+
      // seed their idle session via `agent-hook-session-start` (`source: 'mcp_init'`) without
      // firing `agent-init-session` until a turn runs; reload backfill seeds directly via Rust.
      // Wiring delivery readiness here keeps `delivery.ready` in lockstep with `claudeStateStore`
      // and avoids stale `agent-hook-session-end` events marking a newer session dormant.
      unlisteners.push(
        claudeStateStore.onSessionLive((tabId) => {
          if (!meshWorkspaceForTab(tabId) || isDeliveryHandshakePending(tabId)) return;
          deliveryCtl.markReadyOrCreate(tabId, OWNER);
          void tryPrime(tabId);
          bump();
        }),
      );
      unlisteners.push(
        claudeStateStore.onSessionEnded((tabId) => {
          if (!meshWorkspaceForTab(tabId)) return;
          deliveryCtl.markDormant(tabId);
          bump();
        }),
      );

      // A mesh member's agent came online (fresh start, resume, or manual /maiterm init) → it can receive now.
      const u1 = await listen<{ tab_id: string | null; session_id: string; source?: string }>('agent-init-session', (e) => {
        const tabId = e.payload.tab_id;
        if (!tabId || !meshWorkspaceForTab(tabId) || isDeliveryHandshakePending(tabId)) return;
        deliveryCtl.markReadyOrCreate(tabId, OWNER);
        void tryPrime(tabId); // a member just came online → prime it (idempotent)
        bump();
      });
      unlisteners.push(u1);

      // Turn finished (Stop) or cancelled by Esc (Interrupt) → idle + alive; ends any inject
      // cooldown so a queued message lands now. Also a re-check point: an agent named AFTER
      // it started becomes primeable here.
      const onTurnIdle = (e: { payload: { tab_id: string | null } }) => {
        const tabId = e.payload.tab_id;
        if (!tabId || !meshWorkspaceForTab(tabId) || isDeliveryHandshakePending(tabId)) return;
        deliveryCtl.markReady(tabId);
        void tryPrime(tabId);
      };
      const u2 = await listen<{ session_id: string; tab_id: string | null }>('agent-hook-stop', onTurnIdle);
      unlisteners.push(u2);
      const u3 = await listen<{ session_id: string; tab_id: string | null }>('agent-hook-interrupt', onTurnIdle);
      unlisteners.push(u3);

      // Hourly topic-lifecycle sweep for long-running sessions (rehydrate covers app start).
      const sweepInterval = setInterval(() => {
        sweepAllTopics();
      }, TOPIC_SWEEP_INTERVAL_MS);
      unlisteners.push(() => clearInterval(sweepInterval));
    },

    /** Rebuild routers (and their topic registries) from persisted state after load or window move. */
    rehydrate() {
      hydratedWorkspaces.clear();
      syncTopicPool();
      let count = 0;
      for (const ws of workspacesStore.workspaces) {
        if (!ws.bridge_all || !routerFor(ws.id)) continue;
        for (const m of localMembersOf(ws)) {
          if (claudeStateStore.getState(m.tabId) && !isDeliveryHandshakePending(m.tabId)) {
            deliveryCtl.markReadyOrCreate(m.tabId, OWNER);
            void tryPrime(m.tabId);
          } else {
            ensureMember(m.tabId);
          }
        }
        count++;
      }
      if (count) {
        sweepAllTopics();
        bump();
        logInfo(`agentMesh: rehydrated ${count} mesh workspace(s)`);
      } else {
        bump();
      }
    },

    destroy() {
      for (const u of unlisteners) u();
      unlisteners.length = 0;
      // The shared delivery controller is torn down once by +layout, not per store.
      loopCtl.reset();
      routers.clear();
      topicPool.clear();
      hydratedWorkspaces.clear();
      primed.clear();
      stage.clear();
      autoRechecked.clear();
      edges.length = 0;
    },
  };
}

export const agentMeshStore = createAgentMeshStore();
