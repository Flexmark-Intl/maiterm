<script lang="ts">
  /** The stack panel at the foot of the sidebar (docs/stack.md §7): ONE workspace's stack at a
   *  time, so opening a stack never pushes the workspace rows down under the pointer. One line
   *  per copy of each service (§14) — status dot, name and where it runs, port, uptime —
   *  click to show it in the console drawer (click again to hide), right-click for the verbs,
   *  Run on ▸ among them. The rows wrap rather than clip: real service names and ports share
   *  prefixes and the dock is narrow (CLAUDE.md on `white-space: nowrap` in the side docks). */
  import type { Service, Workspace } from '$lib/tauri/types';
  import { stackStore, leaseAskOf, type CopyView, type LeaseAsk, type ServiceInput } from '$lib/stores/stack.svelte';
  import { copyKey, copyTitle, launchableUrl } from '$lib/stack/model';
  import { workspacesStore } from '$lib/stores/workspaces.svelte';
  import { toastStore } from '$lib/stores/toasts.svelte';
  import { error as logError } from '@tauri-apps/plugin-log';
  import { open as shellOpen } from '@tauri-apps/plugin-shell';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import StatusDot from '$lib/components/ui/StatusDot.svelte';
  import ContextMenu, { type MenuItem } from '$lib/components/ContextMenu.svelte';
  import ServiceModal from './ServiceModal.svelte';
  import ImportServicesModal from './ImportServicesModal.svelte';
  import SaveStackModal from './SaveStackModal.svelte';
  import RunOnPicker from './RunOnPicker.svelte';
  import LeaseHeldChoice from './LeaseHeldChoice.svelte';
  import { stackCopyTargets, type CopyTarget, type StackSuggestion } from '$lib/tauri/commands';
  import { untrack } from 'svelte';

  interface Props {
    workspace: Workspace;
    expanded: boolean;
    ontoggle: () => void;
    /** An add/import modal closed (saved or cancelled) — the sidebar uses it to drop the
     *  section it mounted for an empty stack if nothing was added. */
    onsettled?: () => void;
    /** Set while the panel shows a workspace other than the active one: the way back. */
    back?: { name: string; onclick: () => void } | null;
    /** A form (add, edit, import, Run on) opened or closed: the sidebar holds the panel on this
     *  workspace while one is open, so a workspace switch doesn't unmount it mid-typing. */
    onformchange?: (open: boolean) => void;
  }

  let { workspace, expanded, ontoggle, onsettled, back = null, onformchange }: Props = $props();

  // A queued run's row is the run queue's, never a service here (it reaches the mirror only on
  // a window reload mid-run).
  const services = $derived((workspace.stack ?? []).filter((s) => s.kind !== 'job'));
  /** A stop, restart or move refused because a queued run uses the copy: the human's choice. */
  let leaseAsk = $state<LeaseAsk | null>(null);

  /** `targets` is the Run on ▸ list, read from Rust (git) once the menu is open. */
  let menu = $state<{ x: number; y: number; service: Service; target: string; targets: CopyTarget[] | null } | null>(null);
  let editing = $state<Service | null>(null);
  let adding = $state(false);
  let importing = $state(false);
  let importDirOverride = $state<string | null>(null);
  let exporting = $state(false);
  /** "Other branch…": the picker over every branch Rust listed. */
  let picking = $state<{ service: Service; from: string; targets: CopyTarget[] } | null>(null);

  const localServices = $derived(services.filter((s) => !s.shared_from));
  const formOpen = $derived(!!editing || adding || importing || exporting || !!picking);
  $effect(() => {
    const open = formOpen;
    untrack(() => onformchange?.(open));
  });
  // Unmounted with a form open (the panel closed by other means): let the hold go.
  $effect(() => () => { untrack(() => onformchange?.(false)); });

  /** Re-render uptime once a second while anything is running. */
  let now = $state(Date.now());
  $effect(() => {
    const anyLive = stackStore.anyLive(workspace.id);
    if (!anyLive) return;
    const id = setInterval(() => { now = Date.now(); }, 1000);
    return () => clearInterval(id);
  });

  function uptime(since: number | null): string {
    if (!since) return '';
    const s = Math.max(0, Math.floor((now - since) / 1000));
    if (s < 60) return `${s}s`;
    const m = Math.floor(s / 60);
    if (m < 60) return `${m}m`;
    const h = Math.floor(m / 60);
    return `${h}h${m % 60 ? ` ${m % 60}m` : ''}`;
  }

  function dotColor(status: string): 'green' | 'yellow' | 'red' | 'dim' {
    switch (status) {
      case 'ready': return 'green';
      case 'running': return 'green';
      case 'starting': return 'yellow';
      case 'crashed': return 'red';
      default: return 'dim';
    }
  }

  /** The cwd a new service defaults to: the workspace's active tab's directory. */
  function defaultCwd(): string {
    const pane = workspace.panes.find((p) => p.id === workspace.active_pane_id) ?? workspace.panes[0];
    const tab = pane?.tabs.find((t) => t.id === pane.active_tab_id) ?? pane?.tabs[0];
    return tab?.last_cwd ?? tab?.restore_cwd ?? services[0]?.cwd ?? '';
  }

  /** A verb the human asked for: a refusal is theirs to read, not only the log's. */
  function run(label: string, p: Promise<unknown>, lease?: { action: LeaseAsk['action']; to?: string }) {
    p.catch((e) => {
      const ask = lease ? leaseAskOf(e, workspace.id, lease.action, lease.to ?? null) : null;
      if (ask) { leaseAsk = ask; return; }
      logError(`stack: ${label}: ${e}`);
      toastStore.addToast(`Couldn't ${label}`, String(e).replace(/^Error: /, ''), 'error');
    });
  }

  /** Show a copy in the console drawer (docs/stack.md §7). Clicking the row that is
   *  already showing hides it again — the drawer is a peek, not a place you have to
   *  navigate out of. A stopped service opens the drawer too, on its Start button, rather
   *  than starting behind the human's back. */
  function openCopy(service: Service, target: string) {
    if (workspace.id !== workspacesStore.activeWorkspaceId) {
      void workspacesStore.setActiveWorkspace(workspace.id);
    }
    stackStore.toggleConsole(workspace.id, copyKey(service.id, target));
  }

  /** The launchable url for a copy that is actually serving it. `launchableUrl` alone
   *  reads the PERSISTED url, which outlives the run that earned it — offering to open
   *  `localhost:5173` for a stopped service opens a dead tab, or worse, whatever took the
   *  port since. This is the same "not stale" test `endpointSource` applies for agents
   *  (docs/stack.md §9); the human-facing affordance should not be laxer than the
   *  machine-facing one. */
  function liveUrl(service: Service, target = ''): string | null {
    const r = stackStore.runtime(copyKey(service.id, target));
    if (r.status !== 'running' && r.status !== 'ready') return null;
    if (!r.endpointFrom) return null;
    return launchableUrl(stackStore.endpoint(workspace.id, service.id, target));
  }

  /** Open an http service in the real browser. Shift-click on the row is the shortcut;
   *  plain click stays "show me the console", which is the commoner intent. Only a URL
   *  with a scheme qualifies — a bare `:5432` is an address, not a page. */
  function launch(service: Service, target = '') {
    const url = liveUrl(service, target);
    if (url) run('open it', shellOpen(url));
  }

  /** Run on ▸ (docs/hive.md §6.9). From a copy that is up (or crashed), it moves; a one-copy
   *  service held anywhere else moves from there; otherwise the new copy starts beside the
   *  others (`moveVerb`). */
  function runOn(service: Service, from: string, to: string) {
    run(`run ${service.name} there`, stackStore.runOn(workspace.id, service.id, to, from), { action: 'retarget', to });
  }

  function openMenu(e: MouseEvent, service: Service, target: string) {
    e.preventDefault();
    e.stopPropagation();
    menu = { x: e.clientX, y: e.clientY, service, target, targets: null };
    if (service.shared_from) return;
    const opened = menu;
    stackCopyTargets(workspace.id, service.id)
      .then((targets) => { if (menu === opened) menu = { ...opened, targets }; })
      .catch((err) => {
        logError(`stack: run-on targets for ${service.name}: ${err}`);
        if (menu === opened) menu = { ...opened, targets: [] };
      });
  }

  function runOnItems(service: Service, from: string, targets: CopyTarget[] | null): MenuItem[] {
    if (targets === null) return [{ label: 'Reading branches…', disabled: true, action: () => {} }];
    const here = targets.filter((t) => t.kind === 'own' || t.kind === 'worktree');
    const branches = targets.filter((t) => t.kind === 'branch');
    // Only a copy already up there is nowhere to go: the own row's "Own folder" is how a
    // one-copy service running on a branch comes back, which its Start refusal points at.
    const up = new Set(stackStore.liveCopies(workspace.id, service.id).map((c) => c.target));
    return [
      ...here.map((t) => ({
        label: t.kind === 'own' ? `Own folder${t.branch ? ` (${t.branch})` : ''}` : t.label,
        disabled: up.has(t.target),
        action: () => runOn(service, from, t.target),
      })),
      { label: '', separator: true, action: () => {} },
      { label: 'Other branch…', disabled: branches.length === 0, action: () => { picking = { service, from, targets: branches }; } },
    ];
  }

  function menuItems(m: NonNullable<typeof menu>): MenuItem[] {
    const { service, target } = m;
    if (service.shared_from) {
      return [
        { label: 'Edit…', action: () => { editing = service; } },
        { label: 'Remove', action: () => run('remove it', stackStore.removeService(workspace.id, service.id)) },
      ];
    }
    const key = copyKey(service.id, target);
    const rtRow = stackStore.runtime(key);
    const st = rtRow.status;
    const live = st === 'running' || st === 'ready' || st === 'starting';
    const url = liveUrl(service, target);
    const anyLive = stackStore.liveCopies(workspace.id, service.id).length > 0;
    const leftover = rtRow.portConflict?.kind === 'leftover' ? rtRow.portConflict : null;
    const foreignConflict = rtRow.portConflict?.kind === 'foreign' ? rtRow.portConflict : null;
    return [
      ...(leftover ? [
        { label: `Adopt running (${leftover.process} :${leftover.port})`, action: () => run('adopt it', stackStore.adoptLeftover(workspace.id, service.id, target)) },
        { label: 'Stop leftover & start', action: () => run('stop leftover & start', stackStore.stopLeftoverAndStart(workspace.id, service.id, target)) },
        { label: '', separator: true, action: () => {} },
      ] : []),
      ...(foreignConflict && !live ? [
        { label: 'Start anyway', action: () => run('start it', stackStore.start(workspace.id, service.id, target, null, true)) },
        { label: '', separator: true, action: () => {} },
      ] : []),
      { label: live ? 'Restart' : 'Start', action: () => run(live ? 'restart it' : 'start it', live ? stackStore.restart(workspace.id, service.id, target) : stackStore.start(workspace.id, service.id, target), live ? { action: 'restart' } : undefined) },
      { label: 'Stop', disabled: !live, action: () => run('stop it', stackStore.stop(workspace.id, service.id, target), { action: 'stop' }) },
      { label: stackStore.consoleServiceId(workspace.id) === key ? 'Hide console' : 'Show console', action: () => openCopy(service, target) },
      ...(url ? [{ label: `Open ${url}`, action: () => launch(service, target) }] : []),
      { label: 'Run on', action: () => {}, submenu: runOnItems(service, target, m.targets) },
      { label: '', separator: true, action: () => {} },
      ...(target ? [{ label: 'Close this copy', disabled: live, action: () => run('close the copy', stackStore.forgetCopy(workspace.id, service.id, target)) }] : []),
      { label: 'Edit…', action: () => { editing = service; } },
      { label: 'Remove', disabled: anyLive, action: () => run('remove it', stackStore.removeService(workspace.id, service.id)) },
    ];
  }

  /** What a shared service's row says about its source. */
  function sharedLine(service: Service): { status: string; from: string; port: number | null; note: string } {
    const src = stackStore.sharedStatus(service.id);
    if (src === null) return { status: 'stopped', from: '', port: null, note: 'shared from a workspace that no longer has it' };
    const from = src?.workspace_name ?? '';
    return { status: src?.status ?? 'stopped', from, port: src?.port ?? null, note: `shared from ${from || 'another workspace'}: started and stopped there` };
  }

  /** The rows of one service: its copies, or its source when it is shared. */
  function rowsOf(service: Service): CopyView[] {
    return service.shared_from ? [] : stackStore.copies(workspace.id, service.id);
  }

  /** "2 of 5 running", over the same rows the panel lists (a shared one by its source). */
  const summary = $derived.by(() => {
    let up = 0;
    let all = 0;
    const isUp = (s: string | undefined) => s === 'running' || s === 'ready';
    for (const s of services) {
      if (s.shared_from) {
        all++;
        if (isUp(stackStore.sharedStatus(s.id)?.status)) up++;
        continue;
      }
      for (const c of rowsOf(s)) {
        all++;
        if (isUp(c.runtime.status)) up++;
      }
    }
    return all ? `${up} of ${all} running` : 'No services';
  });

  async function submit(input: ServiceInput) {
    const target = untrack(() => editing);
    try {
      if (target) await stackStore.updateService(workspace.id, target.id, input);
      else await stackStore.createService(workspace.id, input);
    } catch (e) {
      logError(`stack: save service: ${e}`);
    }
    editing = null;
    adding = false;
    onsettled?.();
  }

  function cancelModal() {
    editing = null;
    adding = false;
    importing = false;
    importDirOverride = null;
    exporting = false;
    onsettled?.();
  }

  export function openAdd() { adding = true; }
  export function openImport(dir?: string) {
    importDirOverride = dir ?? null;
    importing = true;
  }
  export function openExport() { exporting = true; }

  async function importRows(rows: StackSuggestion[]) {
    importing = false;
    importDirOverride = null;
    for (const r of rows) {
      try {
        await stackStore.createService(workspace.id, {
          name: r.name,
          command: r.command,
          cwd: r.cwd,
          env: r.env,
          auto_start: r.auto_start ?? r.recommended,
          restart: r.restart === 'never' || r.restart === 'on_crash' ? r.restart : undefined,
          ready_pattern: r.ready_pattern ?? null,
          origin: 'suggested',
        });
      } catch (e) {
        logError(`stack: import ${r.name}: ${e}`);
      }
    }
    onsettled?.();
  }
</script>

<div class="stack-section">
  <div class="stack-head">
    <button type="button" class="stack-toggle" onclick={ontoggle} aria-expanded={expanded}>
      <span class="chev" class:open={expanded}>›</span>
      <span class="stack-title">{workspace.name}</span>
      <span class="stack-summary">{summary}</span>
    </button>
    {#if localServices.length > 0}
      <Tooltip text="Save stack to maiterm.yml…">
        <button type="button" class="stack-add stack-export" aria-label="Save stack to repo" onclick={() => { exporting = true; }}>↑</button>
      </Tooltip>
    {/if}
    <Tooltip text="Add service…">
      <button type="button" class="stack-add" aria-label="Add service" onclick={() => { adding = true; }}>+</button>
    </Tooltip>
  </div>
  {#if back && expanded}
    <button type="button" class="stack-back" onclick={back.onclick}>Back to {back.name}</button>
  {/if}

  {#if leaseAsk}
    <LeaseHeldChoice ask={leaseAsk} onclose={() => { leaseAsk = null; }} />
  {/if}

  {#if expanded}
    <div class="stack-rows">
      {#each services as service (service.id)}
        {#if service.shared_from}
          {@const sh = sharedLine(service)}
          <!-- Another workspace's service, used here: nothing to open or start from this row. -->
          <div
            class="svc shared"
            role="button"
            tabindex="0"
            oncontextmenu={(e) => openMenu(e, service, '')}
          >
            <StatusDot color={dotColor(sh.status)} pulse={sh.status === 'starting'} tooltip={sh.note} />
            <span class="svc-name">{service.name}{#if sh.from}<span class="svc-on"> · from {sh.from}</span>{/if}</span>
            {#if sh.port}<span class="svc-port">:{sh.port}</span>{/if}
            <span class="svc-meta">shared</span>
          </div>
        {/if}
        {#each rowsOf(service) as copy (copy.key)}
          {@const r = copy.runtime}
          {@const url = liveUrl(service, copy.target)}
          {@const port = stackStore.endpoint(workspace.id, service.id, copy.target).port}
          {@const title = copyTitle(service.name, copy.target, r.copy)}
          <div
            class="svc"
            class:copy={!!copy.target}
            class:crashed={r.status === 'crashed'}
            role="button"
            tabindex="0"
            onclick={(e) => { e.stopPropagation(); if (e.shiftKey && url) launch(service, copy.target); else openCopy(service, copy.target); }}
            onkeydown={(e) => {
              // Only the row's OWN Enter. The launch button is a real focusable child, and
              // its keydown bubbles here — without this, Enter on it opens the browser AND
              // toggles the drawer.
              if (e.target !== e.currentTarget) return;
              if (e.key === 'Enter') { if (e.shiftKey && url) launch(service, copy.target); else openCopy(service, copy.target); }
            }}
            oncontextmenu={(e) => openMenu(e, service, copy.target)}
          >
            <StatusDot color={dotColor(r.status)} pulse={r.status === 'starting'} tooltip={r.note ?? r.status} />
            <span class="svc-name">{#if copy.target}{service.name}<span class="svc-on">{title.slice(service.name.length)}</span>{:else}{service.name}{/if}</span>
            {#if port}<span class="svc-port">:{port}</span>{/if}
            <span class="svc-meta">
              {#if r.status === 'crashed'}crashed{:else if r.status === 'starting'}starting{:else if r.status === 'stopped'}{r.portConflict ? 'port in use' : r.note ? 'held' : ''}{:else}{uptime(r.since)}{/if}
            </span>
            {#if url}
              <Tooltip text={`Open ${url}`}>
                <button
                  type="button"
                  class="svc-launch"
                  aria-label={`Open ${title} at ${url}`}
                  onclick={(e) => { e.stopPropagation(); launch(service, copy.target); }}
                >↗</button>
              </Tooltip>
            {/if}
          </div>
        {/each}
      {/each}
      {#if services.length === 0}
        <button type="button" class="svc add" onclick={(e) => { e.stopPropagation(); adding = true; }}>
          <span class="plus">+</span><span class="svc-name">Add service…</span>
        </button>
        <button type="button" class="svc add" onclick={(e) => { e.stopPropagation(); importing = true; }}>
          <span class="plus">↓</span><span class="svc-name">Import from project…</span>
        </button>
      {/if}
    </div>
  {/if}
</div>

{#if importing}
  <ImportServicesModal cwd={importDirOverride ?? defaultCwd()} existingNames={services.map((s) => s.name)} onsubmit={importRows} oncancel={cancelModal} />
{/if}

{#if exporting}
  <SaveStackModal workspaceId={workspace.id} workspaceName={workspace.name} onclose={cancelModal} />
{/if}

{#if menu}
  <ContextMenu items={menuItems(menu)} x={menu.x} y={menu.y} onclose={() => (menu = null)} />
{/if}

{#if picking}
  {@const p = picking}
  <RunOnPicker
    serviceName={p.service.name}
    targets={p.targets}
    onpick={(target) => { picking = null; runOn(p.service, p.from, target); }}
    oncancel={() => (picking = null)}
  />
{/if}

{#if editing || adding}
  <ServiceModal service={editing} workspaceId={workspace.id} defaultCwd={defaultCwd()} onsubmit={submit} oncancel={cancelModal} />
{/if}

<style>
  /* The panel: sized to its rows, never more than ~40% of the sidebar, the rows scrolling
     inside it so a big stack can't push the workspace list off the screen. */
  .stack-section {
    border-top: 1px solid var(--bg-light);
    display: flex;
    flex-direction: column;
    flex-shrink: 0;
    max-height: 40%;
    min-height: 0;
    padding: 4px 8px 6px;
  }

  .stack-head {
    align-items: center;
    display: flex;
    gap: 4px;
    min-width: 0;
  }

  .stack-toggle {
    align-items: baseline;
    background: none;
    border: none;
    color: var(--fg);
    cursor: pointer;
    display: flex;
    flex: 1;
    font-family: inherit;
    gap: 6px;
    min-width: 0;
    overflow: hidden;
    padding: 4px;
    text-align: left;
  }
  .stack-title {
    font-size: 0.85rem;
    font-weight: 600;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .stack-summary {
    color: var(--fg-dim);
    flex-shrink: 0;
    font-size: 0.75rem;
    white-space: nowrap;
  }
  .stack-toggle:hover .stack-summary { color: var(--fg); }

  .chev {
    color: var(--fg-dim);
    display: inline-block;
    flex-shrink: 0;
    transition: transform 0.12s;
    width: 8px;
  }
  .chev.open { transform: rotate(90deg); }

  .stack-back {
    align-self: flex-start;
    background: none;
    border: none;
    color: var(--accent);
    cursor: pointer;
    font-family: inherit;
    font-size: 0.75rem;
    max-width: 100%;
    overflow-wrap: anywhere;
    padding: 0 4px 4px 18px;
    text-align: left;
  }
  .stack-back:hover { text-decoration: underline; }

  .stack-add {
    background: none;
    border: none;
    border-radius: 4px;
    color: var(--fg-dim);
    cursor: pointer;
    font-family: inherit;
    font-size: 1.05rem;
    height: 20px;
    line-height: 1;
    padding: 0;
    width: 20px;
  }
  .stack-add:hover { background: var(--bg-light); color: var(--fg); }
  .stack-toggle:focus-visible, .stack-back:focus-visible, .stack-add:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }

  .stack-rows { display: flex; flex-direction: column; min-height: 0; overflow-y: auto; padding-left: 10px; }

  .svc {
    align-items: center;
    background: none;
    border: none;
    border-radius: 4px;
    color: var(--fg);
    cursor: pointer;
    display: flex;
    font-family: inherit;
    font-size: 0.85rem;
    gap: 7px;
    padding: 3px 6px;
    text-align: left;
    width: 100%;
  }
  .svc:hover { background: var(--bg-light); }
  .svc.crashed .svc-name { color: var(--red); }
  /* A copy reads as one of its service's rows: indented under the own folder's. */
  .svc.copy { padding-left: 14px; }
  .svc.shared { cursor: default; }
  .svc-on { color: var(--fg-dim); }

  .svc-name {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .svc-port {
    color: var(--fg-dim);
    font-family: var(--font-mono, ui-monospace, monospace);
    font-size: 0.75rem;
  }
  .svc-meta {
    color: var(--fg-dim);
    flex-shrink: 0;
    font-size: 0.7rem;
  }

  /* Subtly visible at rest on launchable web services so the affordance is discoverable
     without hovering; brightens when the row is hovered or focused. Always in the layout
     so hovering never reflows the row or shifts the uptime out from under the pointer. */
  .svc-launch {
    background: none;
    border: none;
    border-radius: 3px;
    color: var(--fg-dim);
    cursor: pointer;
    flex-shrink: 0;
    font-family: inherit;
    font-size: 0.75rem;
    line-height: 1;
    opacity: 0.65;
    padding: 2px 3px;
  }
  .svc:hover .svc-launch,
  .svc-launch:focus-visible { opacity: 1; }
  .svc-launch:hover { color: var(--accent); }

  .svc.add { color: var(--fg-dim); }
  .svc.add:hover { color: var(--fg); }
  .plus { width: 6px; text-align: center; }
</style>
