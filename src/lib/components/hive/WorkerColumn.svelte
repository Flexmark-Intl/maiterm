<!--
  One worker's column in a Hive (docs/hive.md §4.1, §4.2): its own header (badge, title, folders
  and branches, the diff stat and, apart, what's committed, a menu and Close at its top right), then its transcript
  through ChatColumn. A transcript, never the terminal: opening, closing or squeezing this column
  touches no PTY (principle 3). Show terminal adds the raw terminal under the chat (HiveTerminal),
  at the PTY's own fixed size.

  The header sits outside ChatColumn so a waiting worker, which has no tab and so no chat
  header, can still be pinned and closed. A retired worker (landed or retired, §8.4) has no tab
  either: its chat is the sessions Rust recorded for its task, read-only.
-->
<script lang="ts">
  import ChatColumn, { type ChatSource } from '$lib/components/loom/ChatColumn.svelte';
  import HiveTerminal from './HiveTerminal.svelte';
  import ContextMenu, { type MenuItem } from '$lib/components/ContextMenu.svelte';
  import Icon from '$lib/components/Icon.svelte';
  import IconButton from '$lib/components/ui/IconButton.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import { formatDiffStat } from '$lib/hive/activity';
  import { isRetired, retiredLine, stateLine, type CardState } from '$lib/hive/cards';
  import { landCard } from '$lib/hive/requests';
  import AgentRequestCard from '$lib/components/agentRequests/AgentRequestCard.svelte';
  import { agentRequestsStore } from '$lib/stores/agentRequests.svelte';
  import { hiveRetryLand } from '$lib/tauri/commands';
  import { error as logError } from '@tauri-apps/plugin-log';
  import type { HiveDiffStat, HiveTurnFailure, HiveWorkerCard, Task } from '$lib/tauri/types';
  import { hiveFailureNotice } from '$lib/agents/turnFailure';
  import { createCardShiftState, updateCardShifts } from '$lib/utils/cardShiftGuard';

  interface Props {
    /** The Hive's own id: a retired worker's sessions are read under it. */
    hiveId: string;
    card: HiveWorkerCard;
    cardState: CardState;
    diff: HiveDiffStat | undefined;
    workspace: string;
    tasks: Task[];
    /** On screen: a column given way to a narrow window keeps its drafts but stops polling. */
    active: boolean;
    pinned: boolean;
    focused: boolean;
    /** Show terminal is on for this column (it shows only while the worker has a tab). */
    terminalShown: boolean;
    onpin: () => void;
    onclose: () => void;
    onterminal: (shown: boolean) => void;
    /** The Hive's workspace id: Retry and the land log act in it. */
    workspaceId: string;
    /** Opens the land log on this worker's lines, where its Undo is (§8.6). */
    onlandlog: () => void;
    /** Its last turn failed, not on a usage limit (the board's `turn_failures`). */
    failure?: HiveTurnFailure | null;
  }
  let { hiveId, card, cardState, diff, workspace, tasks, active, pinned, focused, terminalShown, onpin, onclose, onterminal, workspaceId, onlandlog, failure = null }: Props = $props();

  let chat = $state<ChatColumn | undefined>();
  let rootEl = $state<HTMLElement | undefined>();
  /** Opened from a card or a notification: the composer when there's a chat, else the column. */
  export function focusColumn() {
    if (card.tab_id && chat) chat.focusComposer();
    else requestAnimationFrame(() => rootEl?.focus({ preventScroll: true }));
  }
  /** The gallery's Send to worker… (docs/hive.md §10.4): files onto its composer. False when it
   *  has no live chat to take them. */
  export function attachFiles(paths: string[], text = ''): boolean {
    if (!card.tab_id || !chat) return false;
    chat.attachFiles(paths, text);
    return true;
  }

  const retired = $derived(!card.tab_id && isRetired(card));
  const source = $derived<ChatSource | null>(
    card.tab_id ? { kind: 'tab', tabId: card.tab_id } : retired && hiveId ? { kind: 'retired', hiveId, taskId: card.task_id } : null,
  );
  const kept = $derived(card.retired?.kept ?? []);
  /** Its land's card, while the land waits on the human (§8.3: "in the worker's column"). */
  const approval = $derived(landCard(agentRequestsStore.pending, card));
  let approvalNote = $state('');
  let landNote = $state('');
  let shiftTracker = createCardShiftState();
  let lastShiftScope: string | null = null;
  let shiftedAt = $state<Record<string, number>>({});
  const approvalId = $derived(approval?.id ?? '');
  const approvalGuardSig = $derived(
    [
      `banner:${landNote}\x1f${failure ? hiveFailureNotice(failure) : ''}`,
      ...(approvalId ? [approvalId] : []),
    ].join('\0'),
  );
  $effect.pre(() => {
    const scope = active ? card.task_id : null;
    if (scope === null) {
      lastShiftScope = null;
      shiftTracker = createCardShiftState();
      shiftedAt = {};
      return;
    }
    if (scope !== lastShiftScope) {
      lastShiftScope = scope;
      shiftTracker = createCardShiftState();
    }
    shiftTracker = updateCardShifts(shiftTracker, approvalGuardSig.split('\0'), Date.now());
    shiftedAt = shiftTracker.shiftedAt;
  });
  const total = $derived(formatDiffStat(diff));
  const committed = $derived(
    diff && (diff.committed.insertions || diff.committed.deletions)
      ? `committed +${diff.committed.insertions} −${diff.committed.deletions}`
      : '',
  );
  const folders = $derived(
    card.folders.map((f) => (f.branch ? `${f.name} · ${f.branch}${f.target ? ` → ${f.target}` : ''}` : `${f.name} (read-only)`)),
  );
  const waitingText = $derived(
    card.phase === 'waiting'
      ? `Waiting on ${card.wait_reason?.trim() || card.depends_on_labels.join(', ') || 'a slot'}: its chat starts when it launches.`
      : 'This worker has no tab right now.',
  );

  let menuBtn = $state<HTMLElement | null>(null);
  let menu = $state<{ x: number; y: number } | null>(null);
  function openMenu() {
    if (menu) {
      menu = null;
      return;
    }
    const r = menuBtn?.getBoundingClientRect();
    if (r) menu = { x: r.left, y: r.bottom + 4 };
  }
  /** Something of it landed: its lines are in the land log, with their Undo (§8.6). */
  const hasLanded = $derived(card.phase === 'landed' || (card.land?.repos ?? []).some((r) => r.status === 'landed'));
  const heldLand = $derived(card.phase === 'landing' && card.land?.state === 'held');
  let retrying = $state(false);
  async function retryLand() {
    if (retrying) return;
    retrying = true;
    landNote = '';
    try {
      const r = await hiveRetryLand(workspaceId, card.task_id);
      landNote = r.result ?? r.note ?? (r.state === 'checking' ? 'Its land check runs now.' : r.state);
    } catch (e) {
      landNote = String(e).replace(/^Error: /, '');
      logError(`hive: retry of ${card.worker}'s land refused: ${e}`);
    } finally {
      retrying = false;
    }
  }
  // A worker with no tab has no terminal. Undo is in the land log, never on its card (§4.3).
  const items = $derived<MenuItem[]>([
    ...(card.tab_id ? [{ label: terminalShown ? 'Hide terminal' : 'Show terminal', action: () => onterminal(!terminalShown) }] : []),
    ...(heldLand ? [{ label: retrying ? 'Retrying held land…' : 'Retry held land', action: () => void retryLand() }] : []),
    ...(hasLanded ? [{ label: card.undone ? 'Land log' : 'Undo land…', action: onlandlog }] : []),
    { label: pinned ? 'Unpin column' : 'Pin column', action: onpin },
  ]);
</script>

<!-- The column is a focus stop of its own (Cmd+Shift+[ ]), for a worker with no composer. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<section class="wcol" class:focused bind:this={rootEl} tabindex="-1" aria-label="#{card.badge} {card.title}" data-hive-column={card.task_id}>
  <header class="wh">
    <div class="top">
      <span class="badge">{card.badge}</span>
      <b class="t">{card.title}</b>
      {#if pinned}<span class="pin" aria-label="Pinned"><Icon name="pin" size={10} /></span>{/if}
      <span bind:this={menuBtn}>
        <IconButton tooltip="Column menu" aria-haspopup="menu" onclick={openMenu}><Icon name="more" size={13} /></IconButton>
      </span>
      <IconButton tooltip="Close column" onclick={onclose}><Icon name="close" size={13} /></IconButton>
    </div>
    <div class="facts">
      <span class="st" data-state={cardState.state}>{stateLine(cardState)}{#if cardState.sub} · {cardState.sub}{/if}</span>
      {#each folders as f (f)}<span class="m">{f}</span>{/each}
      {#if kept.length}
        <Tooltip text={kept.join('\n')}><span class="m">Kept on disk: {kept.length}</span></Tooltip>
      {/if}
      {#if total.text || committed}
        <span class="diffs">
          {#if total.text}<Tooltip text={total.tip}><span class="diff">{total.text}</span></Tooltip>{/if}
          {#if committed}<Tooltip text="Committed on its branch: what a land would take"><span class="diff">{committed}</span></Tooltip>{/if}
        </span>
      {/if}
    </div>
  </header>
  {#if landNote}
    <p class="note land-note" role="status">{landNote}</p>
  {/if}
  {#if failure}
    <p class="note land-note failed" role="status">{hiveFailureNotice(failure)}</p>
  {/if}
  {#if approval}
    <div class="approval">
      <AgentRequestCard request={approval} listChangedAt={shiftedAt[approval.id] ?? 0} onnote={(t) => (approvalNote = t)} />
      {#if approvalNote}<p class="note" role="status">{approvalNote}</p>{/if}
    </div>
  {/if}
  <ChatColumn
    bind:this={chat}
    {source}
    name={card.role || 'worker'}
    {workspace}
    {tasks}
    {active}
    actions={null}
    readOnly={retired}
    statusText={retired ? retiredLine(card) : undefined}
    emptyText={waitingText}
    gallery={hiveId ? { hiveId, workspaceId } : null}
  />
  {#if terminalShown && card.tab_id}
    <HiveTerminal tabId={card.tab_id} onhide={() => onterminal(false)} />
  {/if}
  {#if menu}
    <ContextMenu {items} x={menu.x} y={menu.y} anchor={menuBtn} onclose={() => (menu = null)} />
  {/if}
</section>

<style>
  .wcol { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; border-left: 1px solid var(--bg-light); outline: none; transition: box-shadow 0.3s; }
  .wcol.focused { box-shadow: inset 0 2px 0 var(--accent); }
  .wcol > :global(.convo) { flex: 1; }
  .wh { display: flex; flex-direction: column; gap: 3px; padding: 8px 12px 8px 18px; border-bottom: 1px solid var(--bg-light); background: var(--bg-medium); }
  .top { display: flex; align-items: flex-start; gap: 7px; min-width: 0; }
  .t { flex: 1; min-width: 0; font-size: 13px; line-height: 1.35; overflow-wrap: anywhere; }
  .badge { flex: none; font-size: 10px; line-height: 15px; margin-top: 2px; min-width: 15px; padding: 0 4px; border-radius: 8px; text-align: center; background: var(--bg-light); color: var(--fg); font-variant-numeric: tabular-nums; }
  .pin { flex: none; color: var(--fg-dim); margin-top: 3px; }
  .facts { display: flex; flex-wrap: wrap; align-items: baseline; gap: 2px 12px; font-size: 11px; color: var(--fg-dim); min-width: 0; }
  .m { overflow-wrap: anywhere; min-width: 0; }
  .st[data-state='needs_you'] { color: var(--orange, #ff9e64); }
  .st[data-state='blocked'] { color: var(--yellow); }
  .st[data-state='failed'] { color: var(--red); }
  .diffs { display: inline-flex; flex-wrap: wrap; gap: 2px 10px; }
  .diff { font-variant-numeric: tabular-nums; white-space: nowrap; }
  .approval { padding: 8px 12px 8px 18px; border-bottom: 1px solid var(--bg-light); max-height: 45%; overflow-y: auto; }
  .note { margin: 6px 0 0; font-size: 11.5px; color: var(--fg-dim); overflow-wrap: anywhere; }
  .land-note { margin: 0; padding: 6px 12px 6px 18px; border-bottom: 1px solid var(--bg-light); white-space: pre-wrap; }
  .land-note.failed { color: var(--yellow); }
  @media (prefers-reduced-motion: reduce) {
    .wcol { transition: none; }
  }
</style>
