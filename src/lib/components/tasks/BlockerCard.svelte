<!--
  What a Blocked task is waiting for, and the controls to answer it (docs/tasks.md §3.1).
  One instance per task: the task panel, the loom's inspector and the decisions queue all
  render this, so the answer pinning lives in one place.

  A Hive worker's question its coordinator holds (docs/hive.md §7.4) reads "With coordinator" on
  every one of those surfaces: options read-only, no answer field, no Dismiss, and Take over under
  the same two guards. `answerBlocker` refuses it meanwhile anyway, the phone's answer included.
-->
<script lang="ts">
  import { agentBridgeStore } from '$lib/stores/agentBridge.svelte';
  import { overlordStore } from '$lib/stores/overlord.svelte';
  import { hivePrompts } from '$lib/stores/hivePrompts.svelte';
  import { coordinatorHolds, withCoordinatorText } from '$lib/hive/model';
  import { blockerDrafts } from '$lib/stores/waiting.svelte';
  import { BLOCKER_LABEL, picksMany, runPlace } from '$lib/tasks/model';
  import { workspacesStore, tabDisplayName } from '$lib/stores/workspaces.svelte';

  /** An option's file as the plain list names it (when the files can't be compared, below). */
  const fileName = (p: string) => p.split('/').pop() || p;
  import { parseSshHost } from '$lib/stores/sshDisconnect.svelte';
  import { runInTarget } from '$lib/tasks/runIn';
  import { fmtAge } from '$lib/overlord/format';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import TaskMarkdown from './TaskMarkdown.svelte';
  import TaskText from './TaskText.svelte';
  import CompareView from './CompareView.svelte';
  import { compareKindOf, decisionUrl, optionAssetIds, type CompareKind } from '$lib/tasks/compare';
  import { mailinkDecisionFiles } from '$lib/tauri/commands';
  import type { DecisionFileInfo, Task } from '$lib/tauri/types';

  interface Props {
    task: Task;
    /** Receives a one-line outcome to show the human ("Answer sent to the agent."). */
    onnote?: (text: string) => void;
    /** 'inline' sits under a task row; 'card' is the larger decisions-queue layout. */
    variant?: 'inline' | 'card';
    /** Run ran the card's command: in the agent's tab, or in a new tab (which the human is
     *  now looking at instead of this card). */
    onran?: (where: 'agent' | 'tab') => void;
  }

  let { task, onnote, onran, variant = 'inline' }: Props = $props();

  const b = $derived(task.status === 'blocked' ? task.blocker : null);

  /** Free text typed under the question. It belongs to the question it was typed against:
   *  when the agent re-asks, the draft is dropped (and the field empties) rather than carried
   *  over to a question the human never answered. Only text that is on screen is ever sent.
   *  Held in `blockerDrafts`, not here, so it outlives this card (a corner card closes when its
   *  tab is left). */
  const draft = $derived(blockerDrafts.get(task.id) ?? { askedAt: '', text: '' });
  const setDraft = (d: { askedAt: string; text: string }) => blockerDrafts.set(task.id, d);
  const draftText = $derived(draft.askedAt === b?.asked_at ? draft.text : '');

  /** Nothing answers a question in its first moments on screen. Measured from the question's own
   *  `asked_at` (stamped locally when it was recorded), not from when this card saw it: a card
   *  mounts when a question first appears, and may appear right under the pointer, while a card
   *  opened on a question asked minutes ago is answerable at once. */
  const FRESH_MS = 1500;
  /** A future asked_at (a task shared from a machine whose clock runs ahead) is not fresh: it
   *  would otherwise stay unanswerable until this clock caught up. */
  const isFresh = () => {
    if (!b) return false;
    const age = Date.now() - Date.parse(b.asked_at);
    return age >= 0 && age < FRESH_MS;
  };

  /** The second click of a double-click is never an answer. When a card is answered it leaves
   *  its list at once, and the next card slides into its place, under the pointer, with a
   *  question that is not fresh; the double-click's second click would answer it. `detail` is
   *  the click count, which the browser keeps by position and time, not by element; keyboard
   *  activation reports 0. */
  const secondClick = (e: MouseEvent) => e.detail > 1;

  $effect.pre(() => {
    const a = b?.asked_at;
    if (a && draft.askedAt && draft.askedAt !== a) setDraft({ askedAt: '', text: '' });
  });

  let sending = $state(false);

  /** A pick-several question (`pick: 'many'`): its options are checkboxes and one Send answers
   *  them all. The ticks belong to the question they were made under, like the draft: a re-ask
   *  starts again from the agent's recommended ones. */
  const many = $derived(b ? picksMany(b) : false);
  let ticks = $state<{ askedAt: string; set: number[] }>({ askedAt: '', set: [] });
  const ticked = $derived(
    ticks.askedAt === b?.asked_at ? ticks.set : (b?.options ?? []).flatMap((o, i) => (o.recommended ? [i] : [])),
  );
  /** A tick takes the same two guards as typing: a question that just appeared may have replaced
   *  the one being ticked, its options in a new order, and a double-click's second click can land
   *  on the card that slid up under it. */
  function toggle(e: MouseEvent, i: number) {
    if (!b) return;
    if (isFresh() || secondClick(e)) {
      // A checkbox's click default is the toggle: preventing it leaves the box as it was.
      e.preventDefault();
      if (isFresh()) onnote?.('The agent just changed its question. Read it again before ticking.');
      return;
    }
    const cur = ticked;
    ticks = { askedAt: b.asked_at, set: cur.includes(i) ? cur.filter((x) => x !== i) : [...cur, i].sort((x, y) => x - y) };
  }

  /** The Hive route of a worker's question, and whether its coordinator holds it alone. */
  const route = $derived(b ? hivePrompts.blockerOwner(task.id, b.asked_at) : null);
  const held = $derived(coordinatorHolds(route));
  /** "told in N min" moves on while it's held. */
  let clock = $state(Date.now());
  $effect(() => {
    if (!held) return;
    clock = Date.now();
    const t = setInterval(() => (clock = Date.now()), 30_000);
    return () => clearInterval(t);
  });

  async function takeOver(e: MouseEvent) {
    if (!route || sending || secondClick(e)) return;
    if (isFresh()) {
      onnote?.('The agent just changed its question. Read it again before taking it over.');
      return;
    }
    sending = true;
    try {
      await hivePrompts.takeOver(route.tab_id, route.key);
      onnote?.("Yours now: the queen was told to leave it.");
    } catch (err) {
      onnote?.(`Not taken over: ${err instanceof Error ? err.message : err}`);
    } finally {
      sending = false;
    }
  }

  /** Anything that sends without text of the human's own on screen (an option, "I've done it",
   *  Enter in an empty field) answers whatever is showing now, so it is refused while the
   *  question is fresh. Visible typed text was typed under the current question: a re-ask
   *  drops it. */
  async function answer(option: number | undefined) {
    if (!b || sending) return;
    // The ticks on a pick-several question are pre-set from the agent's recommendations, so a
    // Send is never only the human's own words: it answers whatever is showing.
    if ((many || !draftText.trim()) && isFresh()) {
      onnote?.('The agent just changed its question. Read it again before answering.');
      return;
    }
    sending = true;
    // The asked_at the visible text was typed against; for a click, the question on screen.
    const askedAt = draftText ? draft.askedAt : b.asked_at;
    // Read now: an answer usually unblocks the task, which unmounts this card during the await,
    // and its props are gone after it.
    const taskId = task.id;
    try {
      const r = await overlordStore.answerBlocker(taskId, {
        asked_at: askedAt,
        option,
        ...(many ? { options: [...ticked] } : {}),
        text: draftText,
      });
      if (!r.answered) {
        onnote?.(r.detail ?? 'Could not answer.');
        return;
      }
      // Only the draft that was sent. Delivery can wait on the agent long enough for it to ask
      // again and the human to start typing under the new question, in the same shared slot.
      if (blockerDrafts.get(taskId)?.askedAt === askedAt) blockerDrafts.set(taskId, { askedAt: '', text: '' });
      onnote?.(
        r.told === 'tab'
          ? 'Answer sent to the agent.'
          : r.told === 'agent'
            ? 'Answered. No agent in the tab could take it, so Overlord will pass it on once one is running.'
            : 'Answered and moved to Active, but the agent could not be told. The tab is not reachable.',
      );
    } finally {
      sending = false;
    }
  }

  /** The tab the command is FOR (docs/tasks.md §3.1.3): another agent's, when the asker named
   *  one, else the asker's own. */
  const runIn = $derived(b ? runInTarget(task) : null);
  const runTabId = $derived(runIn ? runIn.tabId : (task.tab_id ?? null));
  // A bridge partner that moved to another window isn't in this window's tabs: the bridge knows its name.
  const runInName = $derived.by(() => {
    if (!runIn) return null;
    const away = !!task.tab_id && agentBridgeStore.getPartnerTabId(task.tab_id) === runIn.tabId
      && !agentBridgeStore.isBridgedInWindow(task.tab_id);
    return (away && agentBridgeStore.getPartnerLabel(task.tab_id!)) || tabDisplayName(runIn.tabId);
  });
  /** That tab's ssh host, when it has one: the card says where the command will run. */
  let runInHost = $state<string | null>(null);
  $effect(() => {
    const id = b?.run_in;
    runInHost = null;
    if (!id) return;
    let live = true;
    void workspacesStore.placeOfTab(id).then((p) => {
      if (live) runInHost = p?.sshCommand ? parseSshHost(p.sshCommand) : null;
    });
    return () => { live = false; };
  });

  /** Where Run would run the card's command (docs/tasks.md §3.1.2): a `! …` line into that
   *  tab's Claude agent, anything else in a new tab beside it. */
  const carrierIsClaude = $derived.by(() => {
    const id = runTabId;
    if (!id) return false;
    for (const ws of workspacesStore.workspaces) for (const p of ws.panes) {
      const t = p.tabs.find((x) => x.id === id);
      if (t) return t.runtime === 'claude';
    }
    return false;
  });
  // No Run for a tab that is no longer the asker's peer: Run would refuse it anyway.
  const run = $derived(b?.kind === 'action' && runIn?.ok !== false ? runPlace(b.command, carrierIsClaude) : null);

  /** Run the command shown on the card. It runs what is showing, so it takes the same two guards
   *  as a click answer: a command that just appeared may have replaced the one being read. */
  async function runCommand(e: MouseEvent) {
    if (!b || !run || sending || secondClick(e)) return;
    if (isFresh()) {
      onnote?.('The agent just changed its question. Read it again before running anything.');
      return;
    }
    sending = true;
    try {
      const r = await overlordStore.runBlockerCommand(task.id, b.asked_at);
      if (r.ran) onran?.(r.where);
      onnote?.(
        !r.ran
          ? r.detail
          : r.where === 'agent'
            ? runInName
              ? r.askerTold === 'tab'
                ? `Typed into ${runInName}. That agent sees the output, and the agent that asked was told.`
                : r.askerTold === 'agent'
                  ? `Typed into ${runInName}. That agent sees the output. No agent in the asking tab could take the news, so Overlord will pass it on.`
                  : `Typed into ${runInName}. That agent sees the output, but the agent that asked could not be told.`
              : 'Typed into the agent’s tab. It sees the output, so the question is closed.'
            : 'Running in a new tab. Click I’ve done it once it has finished.',
      );
    } finally {
      sending = false;
    }
  }

  /** Close the question without answering: the human dealt with it in the agent's tab. It
   *  answers nothing, but it does close whatever question is showing, so it takes the same two
   *  guards as a click answer. */
  function dismiss(e: MouseEvent) {
    if (!b || sending || secondClick(e)) return;
    if (isFresh()) {
      onnote?.('The agent just changed its question. Read it again before dismissing it.');
      return;
    }
    const r = overlordStore.dismissBlocker(task.id, b.asked_at);
    onnote?.(r.dismissed ? 'Dismissed and moved to Active. Nothing was sent to the agent.' : (r.detail ?? 'Could not dismiss.'));
  }

  /** Options with files to compare (maiLink 0.37): images side by side, audio or video takes on
   *  one timeline (CompareView). Only when EVERY option has a staged file of the same kind:
   *  anything else keeps the plain list. Keyed on the ids, not the objects, which are replaced
   *  on every task refresh. */
  const assetIds = $derived(b?.kind === 'decision' ? optionAssetIds(b) : null);
  const idsKey = $derived(assetIds?.join('|') ?? '');
  let fileInfos = $state<{ key: string; infos: DecisionFileInfo[] }>({ key: '', infos: [] });
  $effect(() => {
    const key = idsKey;
    if (!key || fileInfos.key === key) return;
    let live = true;
    void mailinkDecisionFiles(key.split('|'))
      .then((infos) => { if (live) fileInfos = { key, infos }; })
      .catch(() => {});
    return () => { live = false; };
  });
  const compareKind = $derived<CompareKind | null>(
    assetIds && fileInfos.key === idsKey ? compareKindOf(assetIds, fileInfos.infos) : null,
  );
  const infoOf = (id: string) => fileInfos.infos.find((f) => f.asset_id === id);
  const compareOptions = $derived(
    compareKind && b?.options
      ? b.options.map((o) => ({ label: o.label, detail: o.detail, recommended: o.recommended, asset_id: o.file!.asset_id!, start_at: o.file?.start_at, info: infoOf(o.file!.asset_id!) }))
      : [],
  );

  /** The open view belongs to the question it was opened on: a re-ask closes it. */
  let comparing = $state<{ askedAt: string; at: number | null } | null>(null);
  const compareOpen = $derived(!!comparing && comparing.askedAt === b?.asked_at && !!compareKind);
  function openCompare(at: number | null) {
    if (b) comparing = { askedAt: b.asked_at, at };
  }

  /** The view's Send is the card's own answer, with its guards: the option chosen there (pick-one)
   *  or the ticks (pick-several), and the note, which is this card's draft. The view closes, so
   *  the outcome shows on the card. A re-ask closes the view before anything could be sent. */
  function compareSend(option: number | undefined, e: MouseEvent | KeyboardEvent) {
    if (e instanceof MouseEvent && secondClick(e)) return;
    if (isFresh()) {
      onnote?.('The agent just changed its question. Read it again before answering.');
      return;
    }
    comparing = null;
    void answer(option);
  }

  /** Typing a note, here or in the compare view. */
  function typed(e: Event & { currentTarget: HTMLInputElement }) {
    if (!b) return;
    // Typing into a question that just appeared: it may have replaced the one being
    // answered, and the field just emptied under the human's hands.
    if (isFresh()) {
      e.currentTarget.value = '';
      onnote?.('The agent just changed its question. Read it again before answering.');
      return;
    }
    setDraft({ askedAt: b.asked_at, text: e.currentTarget.value });
  }
</script>

{#if b}
  <div class="blocker {variant}" data-kind={b.kind} class:held>
    <div class="head">
      <span class="kind">{BLOCKER_LABEL[b.kind]} · {fmtAge(b.asked_at)}</span>
      {#if held}
        <Tooltip text="Answer it yourself: the queen is told to leave it">
          <button class="dismiss take" disabled={sending} onclick={takeOver}>Take over</button>
        </Tooltip>
      {:else}
        <Tooltip text="Already handled in the tab: close this without sending the agent anything">
          <button class="dismiss" disabled={sending} onclick={dismiss}>Dismiss</button>
        </Tooltip>
      {/if}
    </div>
    {#if held}<span class="with">{withCoordinatorText(route?.due_ms, clock)}</span>{/if}
    <span class="q"><TaskText text={b.question} of={task.id} /></span>
    {#if b.context}<div class="ctx"><TaskMarkdown text={b.context} of={task.id} /></div>{/if}
    {#if compareKind && b.options}
      <div class="compare-row">
        {#if compareKind === 'image'}
          {#each compareOptions as o, i (i)}
            <Tooltip text="View {o.label}">
              <button class="thumb" class:rec={o.recommended} onclick={() => openCompare(i)} aria-label="View {o.label}">
                {#if o.info?.available !== false}<img src={decisionUrl(o.asset_id)} alt="" draggable="false" />{:else}<span>gone</span>{/if}
              </button>
            </Tooltip>
          {/each}
        {/if}
        <button class="compare-btn" onclick={() => openCompare(null)}>
          {compareKind === 'audio'
            ? `Listen and compare ${b.options.length} takes`
            : compareKind === 'video'
              ? `Watch and compare ${b.options.length} takes`
              : `Compare ${b.options.length} side by side`}
        </button>
      </div>
    {/if}
    {#if compareOpen && compareKind}
      {#key b.asked_at}
        <CompareView
          question={b.question}
          of={task.id}
          kind={compareKind}
          options={compareOptions}
          {many}
          picked={many ? ticked : []}
          readonly={held || sending}
          startAt={comparing?.at ?? null}
          note={draftText}
          ontype={typed}
          ontick={(i, e) => toggle(e, i)}
          onsend={compareSend}
          onclose={() => (comparing = null)}
        />
      {/key}
    {/if}
    {#if many && b.options?.length}
      <div class="opts" role="group" aria-label="Choose any">
        {#each b.options as o, i (i)}
          <label class="opt tick" class:on={ticked.includes(i)} class:off={sending || held}>
            <input type="checkbox" checked={ticked.includes(i)} disabled={sending || held} onclick={(e) => toggle(e, i)} />
            <span class="body">
              <b><TaskText text={o.label} of={task.id} links={false} />{#if o.recommended}<em>recommended</em>{/if}</b>
              {#if o.detail}<span><TaskText text={o.detail} of={task.id} links={false} /></span>{/if}
              {#if o.file}<span>{fileName(o.file.path)}</span>{/if}
            </span>
          </label>
        {/each}
      </div>
    {:else if b.options?.length}
      <div class="opts">
        {#each b.options as o, i (i)}
          <button class="opt" disabled={sending || held} onclick={(e) => { if (!secondClick(e)) answer(i); }}>
            <b><TaskText text={o.label} of={task.id} links={false} />{#if o.recommended}<em>recommended</em>{/if}</b>
            {#if o.detail}<span><TaskText text={o.detail} of={task.id} links={false} /></span>{/if}
            {#if o.file}<span>{fileName(o.file.path)}</span>{/if}
          </button>
        {/each}
      </div>
    {/if}
    {#if b.command}
      {#if runIn?.ok}
        <!-- maiTerm's words, from the tab itself: the agent only named it. -->
        <div class="runin">For <b>{runInName}</b>{#if runInHost} on <b>{runInHost}</b>{/if}: Run runs it in that tab, not the asking agent’s</div>
      {:else if runIn}
        <div class="runin stale">For <b>{runInName}</b>. There is no Run: it works only in a tab of this window that the asking agent can message, and that one no longer is. Ask the agent where it should run now.</div>
      {/if}
      <div class="cmdrow">
        <code class="cmd">{b.command}</code>
        {#if run && !held}
          <Tooltip text={run.place === 'agent'
            ? runInName
              ? `Type it into ${runInName}: it runs there and that agent sees the output`
              : 'Type it into the agent’s tab: it runs there and the agent sees the output'
            : runInName
              ? `Open a new tab beside ${runInName} and run it there, where it can ask you for a password`
              : 'Open a new tab beside the agent and run it there, where it can ask you for a password'}>
            <button class="send run" disabled={sending} onclick={runCommand}>Run</button>
          </Tooltip>
        {/if}
      </div>
    {/if}
    {#if !held}
    <div class="answer">
      <input
        id="blocker-answer-{task.id}"
        placeholder={many
          ? 'Add a comment (optional)…'
          : b.kind === 'decision'
            ? b.options?.length ? 'Or write an answer…' : 'Your answer…'
            : 'Add a comment (optional)…'}
        value={draftText}
        oninput={typed}
        onkeydown={(e) => {
          if (e.key === 'Enter' && (many || b.kind !== 'decision' || draftText.trim())) answer(undefined);
        }}
      />
      {#if many}
        <Tooltip text={ticked.length ? `Do the ${ticked.length} ticked, not the rest` : 'None of them'}>
          <button class="send" disabled={sending} onclick={(e) => { if (!secondClick(e)) answer(undefined); }}>{ticked.length ? 'Send' : 'Send: none'}</button>
        </Tooltip>
      {:else if b.kind === 'decision'}
        <button class="send" disabled={sending || !draftText.trim()} onclick={(e) => { if (!secondClick(e)) answer(undefined); }}>Send</button>
      {:else}
        <button class="send" disabled={sending} onclick={(e) => { if (!secondClick(e)) answer(undefined); }}>{b.kind === 'action' ? (draftText.trim() ? 'Send' : "I've done it") : 'It arrived'}</button>
      {/if}
    </div>
    {/if}
  </div>
{/if}

<style>
  .blocker {
    --kind: var(--orange, #ff9e64);
    -webkit-user-select: text;
    user-select: text;
    display: flex;
    flex-direction: column;
    gap: 3px;
    padding: 5px 7px;
    border-left: 2px solid var(--kind);
    background: color-mix(in srgb, var(--kind) 8%, transparent);
    border-radius: 0 4px 4px 0;
    font-size: 11px;
    overflow-wrap: anywhere;
  }
  .blocker.card {
    gap: 7px;
    padding: 12px 14px;
    border-left-width: 3px;
    border-radius: 0 8px 8px 0;
    font-size: 12.5px;
  }
  .blocker[data-kind='action'] { --kind: var(--red, #f7768e); }
  .blocker[data-kind='external'] { --kind: var(--cyan, #7dcfff); }
  .blocker.held { --kind: var(--fg-dim); }
  .with { color: var(--fg-dim); }
  .dismiss.take { color: var(--accent); }
  .kind {
    color: var(--kind);
    font-size: 9.5px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .card .kind { font-size: 10.5px; }
  .head { display: flex; align-items: baseline; justify-content: space-between; gap: 8px; }
  .dismiss {
    background: none;
    border: 0;
    padding: 0;
    color: var(--fg-dim);
    font-size: 10px;
    cursor: pointer;
  }
  .card .dismiss { font-size: 11px; }
  .dismiss:hover:not(:disabled), .dismiss:focus-visible { color: var(--fg); text-decoration: underline; }
  .dismiss:disabled { opacity: 0.4; cursor: default; }
  .q { color: var(--fg); font-weight: 600; }
  .card .q { font-size: 15px; line-height: 1.3; }
  .ctx { color: var(--fg); }
  .opts { display: flex; flex-direction: column; gap: 3px; }
  .card .opts { gap: 5px; }
  .opt {
    display: flex;
    flex-direction: column;
    gap: 1px;
    text-align: left;
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    padding: 4px 6px;
    color: var(--fg);
    font-size: inherit;
    cursor: pointer;
  }
  .card .opt { padding: 7px 10px; border-radius: 6px; }
  .opt:hover:not(:disabled), .opt:focus-visible { border-color: var(--kind); }
  .opt em { margin-left: 6px; color: var(--kind); font-style: normal; font-size: 9.5px; font-weight: 400; }
  .opt span { color: var(--fg-dim); }
  .opt.tick { flex-direction: row; align-items: flex-start; gap: 7px; }
  .opt.tick input { margin: 2px 0 0; accent-color: var(--kind); flex: none; cursor: inherit; }
  .opt.tick .body { display: flex; flex-direction: column; gap: 1px; min-width: 0; color: var(--fg); }
  .opt.tick .body > span { color: var(--fg-dim); }
  .opt.tick.on { border-color: color-mix(in srgb, var(--kind) 60%, var(--bg-light)); }
  .opt.tick.off { opacity: 0.4; cursor: default; }
  .opt.tick:hover:not(.off), .opt.tick:focus-within { border-color: var(--kind); }
  .cmd {
    font-family: var(--font-mono, ui-monospace, monospace);
    font-size: 10.5px;
    background: var(--bg-dark);
    padding: 3px 5px;
    border-radius: 3px;
  }
  .runin {
    font-size: 11px;
    color: var(--fg);
    border-left: 2px solid var(--accent);
    padding: 1px 0 1px 6px;
    overflow-wrap: anywhere;
  }
  .runin.stale { color: var(--fg-dim); border-left-color: var(--bg-light); }
  .cmdrow { display: flex; gap: 4px; align-items: flex-start; }
  .cmdrow .cmd { flex: 1; min-width: 0; overflow-wrap: anywhere; }
  .cmdrow :global(.tooltip-wrapper) { flex-shrink: 0; }
  .compare-row { display: flex; flex-wrap: wrap; gap: 4px; align-items: center; }
  .thumb {
    width: 44px;
    height: 44px;
    padding: 0;
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    background: var(--bg-dark);
    overflow: hidden;
    cursor: zoom-in;
    display: grid;
    place-items: center;
    color: var(--fg-dim);
    font-size: 9px;
  }
  .card .thumb { width: 64px; height: 64px; border-radius: 6px; }
  .thumb.rec { border-color: var(--yellow, #e0af68); }
  .thumb:hover, .thumb:focus-visible { border-color: var(--kind); }
  .thumb img { width: 100%; height: 100%; object-fit: cover; }
  .compare-btn {
    background: none;
    border: 1px solid var(--kind);
    border-radius: 4px;
    color: var(--fg);
    font-size: inherit;
    padding: 3px 8px;
    cursor: pointer;
  }
  .compare-btn:hover, .compare-btn:focus-visible { background: color-mix(in srgb, var(--kind) 18%, transparent); }
  .answer { display: flex; gap: 4px; }
  .answer input {
    flex: 1;
    min-width: 0;
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    color: var(--fg);
    font-size: inherit;
    padding: 3px 6px;
  }
  .send {
    background: var(--kind);
    color: var(--bg-dark);
    border: 0;
    border-radius: 4px;
    font-size: 10.5px;
    font-weight: 600;
    padding: 3px 8px;
    cursor: pointer;
  }
  .send:disabled, .opt:disabled { opacity: 0.4; cursor: default; }
</style>
