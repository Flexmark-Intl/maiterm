<!--
  Make this a Hive… (docs/hive.md §3): a guided wizard, one question a step (Goal, Folders, Crew,
  Tools, Stack, Review). The step rail on the left is a running receipt: each step it has passed
  shows what was chosen there, so the human never loses the whole picture to a scroll. Every step
  has defaults but Goal, so Next is all most steps need. Checked as the human types
  (lib/hive/model.ts, a part per step) and again by Rust on Create. Folders are detected as they're
  added (git or plain, Base, trust); an untrusted repo is a warning, never a refusal, with the
  human's own Trust it beside it (§6.6), read from the root the agents launch under.
  The Stack step (§3 step 3) imports: infrastructure another workspace already runs as a
  `shared_from` reference (one that is the repo's own code is offered unticked: it has to run
  per branch), standing in for the suggestion it repeats, and the folders' suggested services as definitions — one whose fixed
  port another workspace is using is refused and named, one with a free fixed port is imported
  as one-copy and flagged (`importVerdict`). Rust re-checks every row (`import_stack`).
-->
<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { open as dialogOpen } from '@tauri-apps/plugin-dialog';
  import { error as logError } from '@tauri-apps/plugin-log';
  import Button from '$lib/components/ui/Button.svelte';
  import IconButton from '$lib/components/ui/IconButton.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import { workspacesStore } from '$lib/stores/workspaces.svelte';
  import { terminalsStore } from '$lib/stores/terminals.svelte';
  import { agentStateStore } from '$lib/stores/agentState.svelte';
  import { tasksStore } from '$lib/stores/tasks.svelte';
  import { navHistoryStore } from '$lib/stores/navHistory.svelte';
  import { stackStore } from '$lib/stores/stack.svelte';
  import { importVerdict, sameService, sharesByDefault, type RunningElsewhere, type StackOffer } from '$lib/stack/model';
  import { normalizeTitle } from '$lib/tasks/model';
  import { hiveCommitFirst, hiveDetectFolder, hiveDetectTools, hiveMediaStatus, hivePreflight, hiveTrustRepo, suggestStack, type StackSuggestion } from '$lib/tauri/commands';
  import type { HiveDetectedTool, HiveFolderInfo, HivePreflight, HiveSpec, Service } from '$lib/tauri/types';
  import { createDrafts } from '$lib/hive/createDraft';
  import { charCount, folderName, MAX_BRIEF, MAX_BRIEF_FILES, MAX_INSTRUCTIONS, slugify, validateAbout, validateCap, validateFolders, validateSpec } from '$lib/hive/model';
  import { MAX_CAP } from '$lib/hive/change';
  import { createHive } from '$lib/hive/create';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { defaultsFromWizard, defaultToolIds, FALLBACK_CAP, fullPacks, HIVE_EFFORTS, HIVE_MODELS, knownTools, pickedItems, summarizeTools, wizardStart } from '$lib/hive/defaults';
  import HiveToolPicker from './HiveToolPicker.svelte';
  import HiveMediaPanel from './HiveMediaPanel.svelte';
  import { createPickTracker, createSetupWatch, flippedIds, isSetupOnly, pickerTools, requestedCapabilities, setupTicks, shouldStartOpen } from '$lib/hive/media';
  import { watchSetupEnds } from '$lib/hive/mediaWatch';

  interface Props {
    workspaceId: string;
    /** Called with the workspace this sheet was opened on, so a late close (a Create finishing
     *  after another sheet replaced this one) closes only itself. */
    onclose: (workspaceId: string) => void;
  }
  let { workspaceId: openedOn, onclose }: Props = $props();
  /** Fixed at mount. The parent keys the sheet by workspace, and a prop read after unmount
   *  follows the parent's current value: a Create still finishing would otherwise clear the
   *  next sheet's draft and close it. */
  const workspaceId = untrack(() => openedOn);

  interface Folder {
    key: number;
    name: string;
    path: string;
    /** "git" | "plain"; a detected repo may be shared as plain, never the reverse. */
    kind: string;
    detectedKind: string;
    base: string;
    detectedBase: string | null;
    setup: string;
    land_check: string;
    primary: boolean;
    trusted: boolean;
    repoTop: string | null;
    /** A new project (§3.6): nothing in it but `.git`. Create starts its repo on `base` and trusts
     *  it, and the queen sets its setup and land check once the code has them. */
    fresh?: boolean;
    /** A repo with files and no commit: refused until the human commits them (`validateFolders`). */
    uncommitted?: boolean;
  }

  const MODELS = HIVE_MODELS;
  const EFFORTS = HIVE_EFFORTS;

  const ws = $derived(workspacesStore.workspaces.find((w) => w.id === workspaceId));
  // ── The draft (lib/hive/createDraft.ts): the answers survive a close, until Create or Start over ──
  interface Draft {
    name: string; goal: string; instructions: string; brief: string; briefFiles: string[]; rulesOpen: boolean;
    folders: Folder[]; cap: number; landing: 'base' | 'integration';
    coordModel: string; coordEffort: string; workerModel: string; workerEffort: string;
    picked: string[]; budgetDollars: number; pushAfterLand: boolean; phone: 'coordinator' | 'all' | 'none';
    suggestions: Record<string, StackSuggestion[] | null>; shareChoice: Record<string, boolean>;
    /** The capabilities the agent's proposal asked for (docs/hive-media.md §8), kept so a reopened sheet still opens them. */
    media?: string[];
    /** The hosts and database sockets the proposal asked workers be given, as the human left them. */
    workerHosts?: string[]; workerSockets?: string[];
    picks: Record<string, { on: boolean; command: string }>; step: number; reached: number;
  }
  const draftFor = () => createDrafts.get<Draft>(workspaceId);
  const saved = draftFor();
  /** An agent's proposal (`proposeHive`, docs/hive.md §3.7), when there's no draft: it fills in
   *  the goal, brief, files, folders and crew; everything else starts from the defaults. Taken
   *  once, so the next open is the draft the human made of it. */
  const seed = saved ? undefined : untrack(() => createDrafts.takeSeed(workspaceId));
  /** The capabilities the proposal asked for, or the kept draft's: the Tools step opens the media
   *  panel open and tags these rows "Asked for". Start over empties it. */
  const askedMedia = requestedCapabilities(saved?.media ?? seed?.media);
  let requestedMedia = $state(askedMedia);
  /** What the panel is handed: `requestedMedia` until the panel has mounted once, then nothing. The
   *  panel's first mount spends it (`onseeded`), so Back, then Next, shows no tags and opens
   *  nothing again. `requestedMedia` stays what the kept draft records. */
  let mediaSeed = $state([...askedMedia]);
  /** Opened on a kept draft: the header offers Start over. */
  let resumed = $state(!!saved);
  /** Who proposed what's in the sheet, until Start over. */
  let proposedBy = $state(seed?.fromLabel ?? null);
  /** The proposal's folders aren't in yet (the preflight, then their detection): closing now
   *  puts the proposal back rather than keeping a draft without them, which a reopen couldn't
   *  recover. Stays set if the preflight fails, since the folders never came in. */
  let seeding = !!seed?.folders.length;
  /** Closed or created: a later unmount (another proposal opened over this one) has nothing
   *  left to keep. */
  let finished = false;
  /** Gone: nothing that answers later (a detection) writes into it. */
  let unmounted = false;
  onDestroy(() => { unmounted = true; if (!finished) keepDraft(); });
  /** Whether the preflight's answer fills in the defaults (the Primary, the cap): a fresh open,
   *  or a Start over made before it answered. */
  let useDefaults = !saved;
  /** The human's defaults for new Hives (Preferences → Hive), resolved against the built-ins.
   *  Everything below starts from them unless a draft says otherwise: a draft is what the human
   *  already typed. Read again on Start over. */
  const initial = wizardStart(preferencesStore.hiveDefaults);
  let fromDefaults = $state(initial);

  let preflight = $state<HivePreflight | null>(null);
  /** Until the preflight (and its default Primary's detection) answers: the
   *  folder list shows a loading line, never an empty list. */
  let primaryPending = $state(true);
  let loadError = $state<string | null>(null);
  let tools = $state<HiveDetectedTool[] | null>(null);

  let name = $state(saved?.name || seed?.name || (workspacesStore.workspaces.find((w) => w.id === workspaceId)?.name ?? ''));
  let folders = $state<Folder[]>(saved?.folders ?? []);
  let folderKey = Math.max(0, ...(saved?.folders ?? []).map((f) => f.key));
  let folderNote = $state<string | null>(null);
  let goal = $state(saved?.goal ?? seed?.goal ?? '');
  let instructions = $state(saved?.instructions ?? initial.rules);
  // The project brief and its files: the queen's alone (docs/hive.md §3.5).
  let brief = $state(saved?.brief ?? seed?.brief ?? '');
  let briefFiles = $state<string[]>(saved?.briefFiles ?? seed?.briefFiles ?? []);
  // Rules for every agent stay folded away until wanted: most Hives need none.
  // Default rules open them: they're already there to read.
  let rulesOpen = $state(saved?.rulesOpen ?? !!initial.rules.trim());
  let cap = $state(saved?.cap ?? seed?.cap ?? initial.cap ?? FALLBACK_CAP);
  let landing = $state<'base' | 'integration'>(saved?.landing ?? 'base');
  let coordModel = $state(saved?.coordModel ?? seed?.coordinatorModel ?? initial.coordModel);
  let coordEffort = $state(saved?.coordEffort ?? seed?.coordinatorEffort ?? initial.coordEffort);
  let workerModel = $state(saved?.workerModel ?? seed?.workerModel ?? initial.workerModel);
  let workerEffort = $state(saved?.workerEffort ?? seed?.workerEffort ?? initial.workerEffort);
  /** The tools a proposal added to the defaults: the first detection ticks those it finds, beside
   *  the defaults it starts from (`pickTracker`). A draft already holds them in `picked`. */
  let proposedTools: string[] = seed?.tools ?? [];
  // Ids not detected on this machine are dropped once detection answers (`knownTools`).
  let picked = $state(new Set<string>((saved?.picked ?? [...initial.tools, ...proposedTools]).filter((id) => !isSetupOnly(id))));
  /** What a proposal asks workers be given beyond the registries: a grant the human approves by
   *  pressing Create, so Review lists each, removable. Rust checks them at Create. */
  let workerHosts = $state<string[]>(saved?.workerHosts ?? seed?.workerHosts ?? []);
  let workerSockets = $state<string[]>(saved?.workerSockets ?? seed?.workerSockets ?? []);
  let budgetDollars = $state(saved?.budgetDollars ?? initial.budgetDollars);
  let pushAfterLand = $state(saved?.pushAfterLand ?? initial.pushAfterLand);
  /** The budget as Create sends it: an emptied or negative field is $0, and the receipt and the
   *  review say what is sent. */
  const budget = $derived(Math.max(0, Number(budgetDollars) || 0));
  /** Rust pushes only lands to Base: an integration branch is never pushed. */
  const pushes = $derived(pushAfterLand && landing === 'base');
  /** Who is a chat on the phone. "none" makes every Hive tab off it: Create launches the
   *  coordinator at once, so there's no later moment to exclude it before its first turn. */
  let phone = $state<'coordinator' | 'all' | 'none'>(saved?.phone ?? initial.phone);
  let creating = $state(false);
  let createError = $state<string | null>(null);
  let suggestions = $state<Record<string, StackSuggestion[] | null>>(saved?.suggestions ?? {});

  let modalEl = $state<HTMLDivElement | undefined>();
  let bodyEl = $state<HTMLDivElement | undefined>();

  // ── The wizard's steps ──
  const STEPS = [
    { key: 'goal', title: 'Goal', ask: 'What should this Hive get done?' },
    { key: 'folders', title: 'Folders', ask: 'Where does the work happen?' },
    { key: 'crew', title: 'Crew', ask: 'Who does the work, and how does it land?' },
    { key: 'tools', title: 'Tools', ask: 'What can it make things with?' },
    { key: 'stack', title: 'Stack', ask: 'Does the work need anything running?' },
    { key: 'review', title: 'Review', ask: 'Ready to start' },
  ] as const;
  type StepKey = (typeof STEPS)[number]['key'];
  let step = $state(saved?.step ?? 0);
  /** The furthest step reached: the rail shows a receipt for each step before it. */
  let reached = $state(saved?.reached ?? 0);
  function keepDraft() {
    // Only while nothing is in the list: a folder already there is work the human would lose.
    if (seeding && seed && !folders.length) {
      createDrafts.clear(workspaceId);
      createDrafts.seed(workspaceId, seed);
      return;
    }
    // Nothing answered yet: nothing to come back to, and the next open finds the defaults again.
    // Default rules prefilled and left alone are not an answer.
    if (name === (ws?.name ?? '') && !goal.trim() && !brief.trim() && instructions.trim() === fromDefaults.rules.trim() && !briefFiles.length && reached === 0) {
      createDrafts.clear(workspaceId);
      return;
    }
    // A suggestion still being read is read again on reopening, never kept as one that is.
    const read = Object.fromEntries(Object.entries(suggestions).filter(([, v]) => v !== null));
    createDrafts.set<Draft>(workspaceId, $state.snapshot({
      // Kept only as edited: a rename of the workspace meanwhile otherwise wins.
      name: name === ws?.name ? '' : name, goal, instructions, brief, briefFiles, rulesOpen, folders, cap, landing, coordModel, coordEffort, workerModel, workerEffort,
      picked: [...picked], budgetDollars, pushAfterLand, phone, suggestions: read, shareChoice, picks, step, reached, media: requestedMedia,
      workerHosts, workerSockets,
    }) as Draft);
  }
  function startOver() {
    createDrafts.clear(workspaceId);
    resumed = false;
    proposedBy = null;
    requestedMedia = [];
    mediaSeed = [];
    proposedTools = [];
    workerHosts = [];
    workerSockets = [];
    useDefaults = true;
    createError = null; trustError = null; folderNote = null;
    name = ws?.name ?? '';
    const d = (fromDefaults = wizardStart(preferencesStore.hiveDefaults));
    goal = ''; instructions = d.rules; brief = ''; briefFiles = []; rulesOpen = !!d.rules.trim();
    folders = []; suggestions = {}; shareChoice = {}; picks = {};
    cap = d.cap ?? preflight?.default_cap ?? FALLBACK_CAP; landing = 'base';
    coordModel = d.coordModel; coordEffort = d.coordEffort; workerModel = d.workerModel; workerEffort = d.workerEffort;
    picked = new Set(tools ? defaultToolIds(d, tools) : d.tools.filter((id) => !isSetupOnly(id)));
    touched = new Set();
    seedPicks = null;
    budgetDollars = d.budgetDollars; pushAfterLand = d.pushAfterLand; phone = d.phone;
    toolsOpen = false; savedDefaults = false;
    step = 0; reached = 0;
    if (preflight?.default_primary) void addFolder(preflight.default_primary);
  }

  const current = $derived(STEPS[step]);
  const isLast = $derived(step === STEPS.length - 1);

  /** What stops leaving a step, in its own words. */
  function stepProblem(k: StepKey): string | null {
    if (k === 'goal') return validateAbout({ name, goal, instructions, brief, brief_files: briefFiles });
    if (k === 'folders') return primaryPending && !folders.length ? 'Finding your folder…' : validateFolders({ folders });
    if (k === 'crew') return validateCap({ cap: Number(cap) });
    if (k === 'stack') return stackProblem;
    return null;
  }
  const here = $derived(stepProblem(current.key));
  /** A step can be opened from the rail when every step before it is complete. */
  function canOpen(i: number): boolean {
    return STEPS.slice(0, i).every((s) => !stepProblem(s.key));
  }
  function go(i: number) {
    if (i < 0 || i >= STEPS.length || !canOpen(i)) return;
    step = i;
    reached = Math.max(reached, i);
  }
  function next() {
    if (isLast) void create();
    else if (!here) go(step + 1);
  }
  // The Goal step opens on its goal field, every other step on its question (a folder's name or
  // the budget is no place to land the caret). Svelte's autofocus is not focus (CLAUDE.md):
  // explicitly, which keeps typing and Escape working.
  $effect(() => {
    const k = current.key;
    requestAnimationFrame(() => {
      const el = k === 'goal' ? bodyEl?.querySelector<HTMLElement>('input') : bodyEl?.querySelector<HTMLElement>('h3');
      (el ?? modalEl)?.focus();
    });
  });
  /** Enter in a one-line field goes on (Cmd/Ctrl+Enter from anywhere, a textarea included). */
  function onBodyKey(e: KeyboardEvent) {
    if (e.key !== 'Enter' || e.isComposing) return;
    const t = e.target as HTMLElement;
    const lineField = t instanceof HTMLInputElement && !['checkbox', 'radio'].includes(t.type);
    if (!(e.metaKey || e.ctrlKey) && !lineField) return;
    e.preventDefault();
    next();
  }

  // ── The rail's receipts and the review, in words ──
  const cap1 = (w: string) => w.charAt(0).toUpperCase() + w.slice(1);
  const folderList = $derived(
    [...folders].sort((a, b) => Number(b.primary) - Number(a.primary)).map((f) => f.name.trim() || f.path),
  );
  const pickedTools = $derived((tools ?? []).filter((t) => picked.has(t.id)).map((t) => t.label));
  /** The picks in words: a pack picked whole is one item, "gstack (54 skills)". */
  const pickedWords = $derived(pickedItems(tools ?? [], picked));
  const PHONE_TEXT = { coordinator: 'The queen only', all: 'The queen and its workers', none: 'Nobody' } as const;
  function receipt(k: StepKey): string | null {
    switch (k) {
      case 'goal': return goal.trim() || null;
      case 'folders': return folderList.length ? folderList.join(', ') : null;
      case 'crew': return validateCap({ cap: Number(cap) }) ? null : `Up to ${cap} ${cap1(workerModel)} workers`;
      case 'tools': return `${pickedTools.length ? `${pickedTools.length} tool${pickedTools.length === 1 ? '' : 's'}` : 'No tools'}, $${budget} budget`;
      case 'stack': return stackRows.length ? `${stackRows.length} service${stackRows.length === 1 ? '' : 's'}` : 'Nothing to run yet';
      default: return null;
    }
  }

  (async () => {
    // The window's active tab gives the default Primary, even when it's the shell this Hive
    // replaces; failing a folder there, the tab looked at before it (§3). Rust takes the first
    // that has a local folder a Hive may use.
    const active = workspacesStore.activeTab?.id ?? null;
    const before = navHistoryStore.peekMostRecent((e) => e.tabId !== active)?.tabId ?? null;
    const ids = [active, before].filter((id): id is string => !!id);
    // Each terminal's OSC 7 folder: Rust's saved one lags a `cd` made just before opening this.
    const live = ids.map((id) => {
      const osc = terminalsStore.getOsc(id);
      return { tab_id: id, cwd: osc?.cwd ?? null, host: osc?.cwdHost ?? null };
    });
    try {
      const p = await hivePreflight(workspaceId, ids, live);
      preflight = p;
      // A cap set in the defaults stands; otherwise Create's own.
      if (useDefaults && fromDefaults.cap === null && !seed?.cap) cap = p.default_cap;
      // Trust may have changed while it was closed (Trust it, or claude run in another tab).
      else void recheckTrust();
      // A proposal's folders, in its order (the first is the Primary), instead of the default.
      // One that can't be added is named, never dropped in silence: the next would quietly
      // become the Primary.
      if (seed?.folders.length && folders.length === 0) {
        const failed: string[] = [];
        for (const f of seed.folders) {
          const why = await addFolder(f);
          if (why) failed.push(`${f}: ${why}`);
        }
        seeding = false;
        if (!folders.length && p.default_primary) await addFolder(p.default_primary);
        if (failed.length) folderNote = `Couldn't add ${failed.length === 1 ? 'a folder' : 'folders'} from the proposal. ${failed.join(' ')}`;
      } else {
        // The human added a folder before the preflight answered: theirs stand, and what they
        // do from here is a draft like any.
        seeding = false;
        if (p.default_primary && folders.length === 0) await addFolder(p.default_primary);
      }
    } catch (e) {
      loadError = String(e);
      logError(`hive: preflight failed: ${e}`);
    } finally {
      primaryPending = false;
    }
  })();
  // ── A used tab in the way (§3) ──
  // A Hive replaces only an empty workspace or one fresh shell, so a shell `claude` ran in (to
  // trust a repo, say) stops it. When that one tab is all that's in the way and nothing runs in
  // it, the sheet offers to close it, on the human's click, rather than send them away.
  const lone = $derived.by(() => {
    const tabs = ws?.panes.flatMap((p) => p.tabs) ?? [];
    return tabs.length === 1 ? tabs[0] : null;
  });
  // Rust names it only when its shell is idle at its prompt (`closable_tab`); a session state or
  // a task that arrived since is checked here too.
  const closable = $derived(
    !!preflight && !preflight.eligible && !!lone && preflight.closable_tab === lone.id
      && !agentStateStore.getState(lone.id)
      && !tasksStore.forWorkspace(workspaceId).some((k) => k.tab_id === lone.id && k.status !== 'done' && k.status !== 'dropped'),
  );
  let closingLone = $state(false);
  async function closeLone() {
    const t = lone;
    const pane = ws?.panes.find((p) => p.tabs.some((x) => x.id === t?.id));
    if (!t || !pane || closingLone) return;
    closingLone = true;
    try {
      // Asked again at the click: something may have started in that shell since.
      // Asked with no tabs to read a folder from: the first answer's default Primary stands.
      const keep = (p: HivePreflight): HivePreflight => ({ ...p, default_primary: preflight?.default_primary ?? p.default_primary });
      const now = await hivePreflight(workspaceId, [], []);
      if (now.closable_tab !== t.id) {
        preflight = keep(now);
        return;
      }
      await workspacesStore.deleteTab(workspaceId, pane.id, t.id);
      preflight = keep(await hivePreflight(workspaceId, [], []));
    } catch (e) {
      loadError = String(e);
      logError(`hive: closing the used tab failed: ${e}`);
    } finally {
      closingLone = false;
    }
  }

  /** Tool ids the human ticked or unticked in the picker: a setup never ticks one of these
   *  (`picksAfterRedetect`). Start over forgets them. */
  let touched = new Set<string>();
  function pickTools(next: Set<string>) {
    for (const id of flippedIds(picked, next)) touched.add(id);
    picked = next;
  }
  /** Detection's newest request: an older answer (the first detection, overtaken by a setup's) is
   *  dropped rather than written over a newer list. Its setup notice isn't: the tracker keeps every
   *  notice's ready tools until an answer is applied. */
  let detectSeq = 0;
  /** The picks a draft or the defaults start from, read by the first answer that succeeds (a failed
   *  first detection empties `picked`, so it is kept here). Start over resets it. */
  let seedPicks: Set<string> | null = null;
  const pickTracker = createPickTracker(
    // The first answer: a default (or a draft's pick) this machine no longer has is dropped,
    // silently: Create sends only what the queen can really use. Defaults also bring every current
    // member of a pack picked whole, a skill added to it since included.
    // A proposal's tools are ADDED to the defaults here: the defaults alone would drop them.
    (t) => new Set(useDefaults ? [...defaultToolIds(fromDefaults, t), ...knownTools(proposedTools.filter((id) => !isSetupOnly(id)), t)] : knownTools(seedPicks ?? picked, t)),
  );

  /** Detect this Mac's tools. `ready` is null for the first detection; after a setup in the media
   *  panel it is what the setup newly made ready, which is ticked unless the human chose otherwise. */
  function detectTools(ready: string[] | null) {
    pickTracker.notice(ready ?? []);
    const mine = ++detectSeq;
    hiveDetectTools()
      .then((found) => {
        if (unmounted || mine !== detectSeq) return;
        // Setup plumbing (cli:brew) is detected for hive_media_status but is never a worker's tool.
        const t = pickerTools(found);
        picked = pickTracker.answered(picked, t, touched);
        seedPicks = null;
        tools = t;
        toolsFailed = false;
      })
      .catch((e) => {
        if (unmounted || mine !== detectSeq) return;
        logError(`hive: tool detection failed: ${e}`);
        // A failed re-detection keeps the list it had; a failure before any success leaves none,
        // and keeps the draft's or defaults' picks aside for the first answer that succeeds.
        if (pickTracker.applied) return;
        if (seedPicks === null) seedPicks = new Set(picked);
        tools = [];
        toolsFailed = true;
        picked = new Set();
      });
  }
  detectTools(null);

  /** What this sheet's media panel set up, watched for this sheet's whole life (docs/hive-media.md
   *  §6): the panel unmounts at Next, and an install can exit minutes later, at Stack or Review.
   *  Only the ends of steps its own setup sheets started count. */
  const setupWatch = createSetupWatch();
  let mediaPanel = $state<ReturnType<typeof HiveMediaPanel> | null>(null);

  /** The one rule for setup ticks: read the status here, tick what the setups here made ready since
   *  they started (`setupTicks`), detect again. Run on every watched end, mounted panel or not, and
   *  on the panel's `onchanged`. Two runs for one end (the watcher and an open sheet's Verify) are
   *  harmless: the baseline and the tracker tick nothing twice, and detection keeps the newest. */
  function detectFromSetups() {
    void setupTicks(setupWatch, () => hiveMediaStatus(workspaceId)).then((ids) => {
      if (!unmounted) detectTools(ids);
    });
  }
  const stopWatch = watchSetupEnds(setupWatch, () => {
    // The panel's rows, when it is there, show the end too; display only.
    mediaPanel?.refresh();
    detectFromSetups();
  });
  onDestroy(stopWatch);
  /** Detection failed: Save as my defaults keeps every default tool rather than clear them. */
  let toolsFailed = $state(false);

  // ── The Tools step: the defaults as one line, the grouped picker behind Change ──
  /** The default tools this machine has. */
  const defaultTools = $derived(tools ? defaultToolIds(fromDefaults, tools) : []);
  /** The summary line stands for the list while the picks are still exactly the defaults. */
  let toolsOpen = $state(false);
  const toolsSummary = $derived(
    !toolsOpen && defaultTools.length > 0 && picked.size === defaultTools.length && defaultTools.every((id) => picked.has(id)),
  );
  // Once the picker is on screen it stays: picks that happen to equal the defaults again (or a
  // Save as my defaults) must never swap it for the summary under the human's pointer.
  $effect(() => {
    if (current.key === 'tools' && tools?.length && !toolsSummary) untrack(() => (toolsOpen = true));
  });
  let savedDefaults = $state(false);
  let saveDefaultsError = $state<string | null>(null);
  /** "Save as my defaults": this wizard's tool picks and crew choices become Preferences → Hive. */
  async function saveAsDefaults() {
    saveDefaultsError = null;
    const next = defaultsFromWizard(
      { coordModel, coordEffort, workerModel, workerEffort, cap: Number(cap), budgetDollars: budget, pushAfterLand, phone, tools: [...picked], packs: fullPacks(picked, tools ?? []) },
      preferencesStore.hiveDefaults,
      // Defaults not detected right now (a ComfyUI that isn't running) are kept.
      toolsFailed ? null : tools,
    );
    try {
      await preferencesStore.setHiveDefaults(next);
      fromDefaults = wizardStart(preferencesStore.hiveDefaults);
      savedDefaults = true;
    } catch (e) {
      saveDefaultsError = String(e).replace(/^Error: /, '');
      logError(`hive: saving defaults failed: ${e}`);
    }
  }
  // A change after saving makes "Saved" untrue.
  $effect(() => {
    void [coordModel, coordEffort, workerModel, workerEffort, cap, budgetDollars, pushAfterLand, phone, picked];
    untrack(() => (savedDefaults = false));
  });

  /** The folder's stack suggestions, read once. */
  function readSuggestions(path: string) {
    if (path in suggestions) return;
    suggestions = { ...suggestions, [path]: null };
    suggestStack(path)
      .then((s) => (suggestions = { ...suggestions, [path]: s.filter((x) => x.recommended) }))
      .catch(() => (suggestions = { ...suggestions, [path]: [] }));
  }
  // A draft's folders whose suggestions were still being read when it closed.
  for (const f of untrack(() => folders)) readSuggestions(f.path);

  /** Why it wasn't added (also shown as the folder note), or null. */
  async function addFolder(path: string, at?: number): Promise<string | null> {
    folderNote = null;
    try {
      const info = await hiveDetectFolder(path);
      if (folders.some((f, i) => f.path === info.path && i !== at)) {
        folderNote = `${info.path} is already in the list.`;
        return folderNote;
      }
      const taken = folders.filter((_, i) => i !== at).map((f) => f.name);
      // An empty folder is a new project, inside another repo or not: Create makes it one of its own.
      const fresh = info.empty;
      const kind = fresh ? 'git' : info.kind;
      const f: Folder = {
        key: ++folderKey,
        name: folderName(info.path, taken),
        path: info.path,
        kind,
        detectedKind: kind,
        base: info.base ?? (fresh ? 'main' : ''),
        detectedBase: info.base,
        // A fresh worktree has no dependencies, and a worker can't install them in its own
        // shell: the lockfile's install, shown and editable.
        setup: info.setup ?? '',
        land_check: '',
        primary: at !== undefined ? folders[at].primary : !folders.some((x) => x.primary),
        trusted: info.trusted,
        repoTop: fresh ? null : info.repo_top,
        fresh,
        uncommitted: info.unborn && !info.empty,
      };
      folders = at !== undefined ? folders.map((x, i) => (i === at ? f : x)) : [...folders, f];
      readSuggestions(info.path);
      return null;
    } catch (e) {
      folderNote = String(e);
      return folderNote;
    }
  }

  /** Each untrusted repo's trust read again, as Rust reads it: trusting it from another tab
   *  needs no restart of the wizard. On reopening a draft and whenever the window regains focus. */
  const trustTip = $derived(
    "Claude asks whether to trust a folder the first time it runs there, and nothing in maiTerm may answer that for you: this button is you answering it. " +
      "A trusted repo's project settings, hooks and MCP servers run without asking, and trusting it covers every copy the Hive makes of it" +
      (preflight?.trust_account
        ? `. It's recorded for “${preflight.trust_account}”, the account this Hive's agents run as.`
        : preflight?.trust_root_dir
          ? `. It's recorded in the Claude config at ${preflight.trust_root_dir} (your CLAUDE_CONFIG_DIR), the one this Hive's agents run as.`
          : '.'),
  );
  // An empty folder is trusted by Create itself (§3.6): nothing in it for trust to let run.
  const untrusted = $derived(folders.filter((f) => f.kind === 'git' && !f.trusted && !f.fresh));

  async function recheckTrust() {
    for (const f of untrusted) {
      try {
        const info = await hiveDetectFolder(f.path);
        if (info.trusted) patch(f.key, { trusted: true });
      } catch {
        // The folder's own row says what's wrong when it's next detected.
      }
    }
  }
  $effect(() => {
    const onFocus = () => void recheckTrust();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  });

  /** Trust it (§6.6): the human's click is the human trusting their repo, written by Rust into
   *  the root the Hive's agents launch under. The other remedy, `claude` in this workspace's own
   *  shell, would use up the fresh shell the Hive replaces. */
  let trusting = $state<number | null>(null);
  let trustError = $state<{ key: number; text: string } | null>(null);
  async function trustRepo(f: Folder) {
    if (trusting !== null) return;
    trusting = f.key;
    trustError = null;
    try {
      const info = await hiveTrustRepo(f.path);
      patch(f.key, { trusted: info.trusted });
      if (!info.trusted) trustError = { key: f.key, text: 'Written, but Claude still reads it as untrusted.' };
    } catch (e) {
      trustError = { key: f.key, text: String(e).replace(/^Error: /, '') };
      logError(`hive: trusting ${f.path} failed: ${e}`);
    } finally {
      trusting = null;
    }
  }

  /** Commit these files (§3.6): the human's click makes the repo's files (what .gitignore leaves)
   *  its first commit, so workers' copies have them. The row keeps what was typed in it. */
  let committing = $state<number | null>(null);
  let commitError = $state<{ key: number; text: string } | null>(null);
  async function commitFirst(f: Folder) {
    if (committing !== null) return;
    committing = f.key;
    commitError = null;
    const apply = (info: HiveFolderInfo) => {
      // The row as it is now: what was typed into it while git ran stays.
      const now = folders.find((x) => x.key === f.key);
      if (!now) return;
      patch(f.key, {
        uncommitted: info.kind === 'git' && info.unborn,
        detectedBase: info.base,
        base: now.base.trim() ? now.base : (info.base ?? ''),
        setup: now.setup.trim() ? now.setup : (info.setup ?? ''),
        trusted: info.trusted,
      });
    };
    try {
      apply(await hiveCommitFirst(f.path));
    } catch (e) {
      commitError = { key: f.key, text: String(e).replace(/^Error: /, '') };
      logError(`hive: committing ${f.path} failed: ${e}`);
      // It may have been committed some other way meanwhile: the row follows the folder.
      hiveDetectFolder(f.path).then(apply).catch(() => {});
    } finally {
      committing = null;
    }
  }

  const fileName = (p: string) => p.split(/[\\/]/).filter(Boolean).pop() ?? p;

  async function attachBriefFiles() {
    const picked = await dialogOpen({ directory: false, multiple: true, title: 'Attach files to the project brief' }).catch(() => null);
    const paths = (Array.isArray(picked) ? picked : picked ? [picked] : []).filter((p): p is string => typeof p === 'string' && !!p);
    briefFiles = [...briefFiles, ...paths.filter((p) => !briefFiles.includes(p))];
  }

  async function pickFolder() {
    const path = await dialogOpen({ directory: true, multiple: false, title: 'Add a folder to the Hive' }).catch(() => null);
    if (typeof path === 'string' && path) await addFolder(path);
  }

  function removeFolder(key: number) {
    const gone = folders.find((f) => f.key === key);
    folders = folders.filter((f) => f.key !== key);
    if (gone?.primary && folders.length) folders = folders.map((f, i) => ({ ...f, primary: i === 0 }));
  }

  function setPrimary(key: number) {
    folders = folders.map((f) => ({ ...f, primary: f.key === key }));
  }

  function patch(key: number, p: Partial<Folder>) {
    folders = folders.map((f) => (f.key === key ? { ...f, ...p } : f));
  }

  /** Every service up in another workspace of this window, on its own folder. */
  const upElsewhere = $derived(
    workspacesStore.workspaces
      .filter((w) => w.id !== workspaceId)
      .flatMap((w) =>
        stackStore.services(w.id)
          .filter((s) => !s.shared_from && ['running', 'ready', 'starting'].includes(stackStore.status(s.id)))
          .map((s) => ({ s, ws: w })),
      ),
  );
  /** Services the human already runs, in another workspace, from inside one of these folders:
   *  offered as `shared_from` references, so the Hive never starts a second one. */
  const runningElsewhere = $derived(
    upElsewhere
      .filter(({ s }) => folders.some((f) => s.cwd === f.path || s.cwd.startsWith(f.path + '/')))
      .map(({ s, ws }) => ({ id: s.id, name: s.name, workspace: ws.name, workspaceId: ws.id, service: s })),
  );
  const clashes = $derived<RunningElsewhere[]>(
    upElsewhere.map(({ s, ws }) => ({ name: s.name, workspace: ws.name, command: s.command, cwd: s.cwd, port: s.port ?? null })),
  );

  /** The step's choices: shared sources by service id (default on for infrastructure only,
   *  `sharesByDefault`), suggestions by `path|name` (default on for the recommended ones), with
   *  the command as edited. */
  let shareChoice = $state<Record<string, boolean>>(saved?.shareChoice ?? {});
  const offers = $derived<StackOffer[]>(folders.flatMap((f) => suggestions[f.path] ?? []));
  function shareOn(r: (typeof runningElsewhere)[number]): boolean {
    return shareChoice[r.id] ?? sharesByDefault(r.service, offers);
  }
  /** The ticked reference a suggestion repeats, which stands in for it: never imported beside
   *  it, so the sheet can't block its own default with a name clash. */
  function coveredBy(s: StackSuggestion, command: string) {
    return runningElsewhere.find((r) => shareOn(r) && sameService(r.service, { name: s.name, command, cwd: s.cwd }));
  }
  let picks = $state<Record<string, { on: boolean; command: string }>>(saved?.picks ?? {});
  function pickOf(path: string, s: StackSuggestion) {
    return picks[`${path}|${s.name}`] ?? { on: true, command: s.command };
  }
  function setPick(path: string, s: StackSuggestion, p: Partial<{ on: boolean; command: string }>) {
    picks = { ...picks, [`${path}|${s.name}`]: { ...pickOf(path, s), ...p } };
  }

  /** What Create sends as `stack`. A refused suggestion is never sent. */
  const stackRows = $derived.by(() => {
    const now = new Date().toISOString();
    const row = (over: Partial<Service> & Pick<Service, 'name' | 'command' | 'cwd'>): Service => ({
      id: '', normalized_name: '', env: [], ssh_command: null, restart: 'on_crash', ready_pattern: null,
      port: null, url: null, origin: 'suggested',
      // A Hive's services start through its run queue, not with the workspace.
      auto_start: false,
      created_at: now, updated_at: now, ...over,
    });
    const out: Service[] = [];
    for (const r of runningElsewhere) {
      if (!shareOn(r)) continue;
      out.push(row({ name: r.name, command: r.service.command, cwd: r.service.cwd, origin: 'human', shared_from: { workspace_id: r.workspaceId, service_id: r.id } }));
    }
    for (const f of folders) {
      for (const s of suggestions[f.path] ?? []) {
        const p = pickOf(f.path, s);
        if (!p.on || coveredBy(s, p.command) || importVerdict({ command: p.command, cwd: s.cwd, env: s.env }, clashes).kind === 'refused') continue;
        out.push(row({
          name: s.name,
          command: p.command.trim(),
          cwd: s.cwd,
          ...(s.env?.length ? { env: s.env } : {}),
          ...(s.restart === 'never' || s.restart === 'on_crash' ? { restart: s.restart } : {}),
          ...(s.ready_pattern ? { ready_pattern: s.ready_pattern } : {}),
        }));
      }
    }
    return out;
  });
  /** Every folder read and nothing found anywhere: the Stack step says why, in words. */
  const nothingToRun = $derived(!runningElsewhere.length && folders.length > 0 && folders.every((f) => suggestions[f.path]?.length === 0));
  /** "a", "a and b", "a, b and c". */
  const andList = (xs: string[]) => (xs.length < 2 ? xs.join('') : `${xs.slice(0, -1).join(', ')} and ${xs[xs.length - 1]}`);
  const stackProblem = $derived.by(() => {
    const seen = new Set<string>();
    for (const r of stackRows) {
      const k = normalizeTitle(r.name);
      if (seen.has(k)) return `Two stack services are called ${r.name}: untick one.`;
      seen.add(k);
    }
    return null;
  });

  const slug = $derived(slugify(name));
  const instructionCount = $derived(charCount(instructions));
  const briefCount = $derived(charCount(brief));
  const problem = $derived(validateSpec({ name, goal, instructions, brief, brief_files: briefFiles, folders, cap: Number(cap) }));
  const blocked = $derived(
    !preflight ? 'Checking the workspace…'
      : !preflight.eligible ? (preflight.reason ?? "This workspace can't become a Hive.")
      : !preflight.platform_ok ? "A Hive needs Claude's sandbox, which native Windows doesn't have."
      : !preflight.claude_ok ? (preflight.claude_detail ?? 'Claude Code 2.1.295 or newer is needed.')
      : null,
  );
  const canCreate = $derived(!creating && !blocked && !problem && !stackProblem);

  async function create() {
    if (!canCreate) return;
    creating = true;
    createError = null;
    const spec: HiveSpec = {
      name: name.trim(),
      goal: goal.trim(),
      instructions,
      brief,
      brief_files: briefFiles,
      folders: folders.map((f) => ({
        name: f.name.trim(),
        path: f.path,
        kind: f.kind,
        base: f.kind === 'git' ? (f.base.trim() || null) : null,
        // A new project's setup is the queen's to set once the code has one (§3.6).
        setup: f.kind === 'git' && !f.fresh ? (f.setup.trim() || null) : null,
        land_check: f.kind === 'git' ? (f.land_check.trim() || null) : null,
        primary: f.primary,
        local_remotes: [],
      })),
      cap: Number(cap),
      landing_mode: landing,
      models: {
        coordinator: { runtime: 'claude', model: coordModel, effort: coordEffort },
        worker: { runtime: 'claude', model: workerModel, effort: workerEffort },
      },
      tools: [...picked].filter((id) => !isSetupOnly(id)),
      budget_cents: Math.round(budget * 100),
      push_after_land: pushes,
      stack: $state.snapshot(stackRows) as Service[],
      keep_off_phone: phone === 'none',
      workers_on_phone: phone === 'all',
      worker_hosts: [...workerHosts],
      worker_sockets: [...workerSockets],
    };
    try {
      await createHive(workspaceId, spec);
      finished = true;
      createDrafts.clear(workspaceId);
      onclose(workspaceId);
    } catch (e) {
      createError = String(e);
      logError(`hive: create failed: ${e}`);
      creating = false;
    }
  }

  function close() {
    if (creating) return;
    keepDraft();
    finished = true;
    onclose(workspaceId);
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') { e.stopPropagation(); close(); }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events -->
<div class="backdrop" role="presentation" onclick={(e) => { if (e.target === e.currentTarget) close(); }}>
  <div class="modal" role="dialog" aria-modal="true" aria-labelledby="hive-sheet-title" tabindex="-1" bind:this={modalEl} onkeydown={handleKeydown}>
    <div class="header">
      <h2 id="hive-sheet-title">Make “{ws?.name ?? ''}” a Hive</h2>
      {#if resumed}
        <span class="resumed">Picked up where you left off. <button type="button" class="link" onclick={startOver}>Start over</button></span>
      {:else if proposedBy}
        <span class="resumed">Filled in from {proposedBy}'s proposal. Nothing starts until you press Create.</span>
      {/if}
      <IconButton tooltip="Close" style="font-size: 1.538rem;padding:4px 8px;width:auto;height:auto" onclick={close}>&times;</IconButton>
    </div>

    <div class="wizard">
      <nav class="rail" aria-label="Steps">
        <ol>
          {#each STEPS as s, i (s.key)}
            {@const done = i <= reached && i !== step && !stepProblem(s.key)}
            {@const r = i <= reached && i !== step ? receipt(s.key) : null}
            <li>
              <button
                type="button"
                class="stp"
                class:current={i === step}
                class:done
                disabled={!canOpen(i)}
                aria-current={i === step ? 'step' : undefined}
                onclick={() => go(i)}
              >
                <span class="dot" aria-hidden="true">{#if done}<svg viewBox="0 0 12 12" width="10" height="10"><path d="M2.5 6.2l2.3 2.3 4.7-4.9" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" /></svg>{:else}{i + 1}{/if}</span>
                <span class="stp-text">
                  <span class="stp-title">{s.title}</span>
                  {#if r}<span class="stp-receipt">{r}</span>{/if}
                </span>
              </button>
            </li>
          {/each}
        </ol>
      </nav>

      <!-- svelte-ignore a11y_no_static_element_interactions -->
      <div class="body" bind:this={bodyEl} onkeydown={onBodyKey}>
        <h3 tabindex="-1">{current.ask}</h3>

        {#if loadError}
          <p class="error">{loadError}</p>
        {:else if blocked && preflight}
          <p class="error">{blocked}</p>
          {#if closable && lone}
            <div class="trust">
              <span class="trust-text">Nothing is running in it.{#if lone.runtime} Its agent's conversation stays in its history, so you can resume it from another tab.{/if}</span>
              <Button variant="secondary" disabled={closingLone} onclick={() => void closeLone()}>{closingLone ? 'Closing…' : `Close “${lone.name}” and use this workspace`}</Button>
            </div>
          {/if}
        {/if}

        {#if current.key === 'goal'}
          <p class="lede">
            A queen agent works toward the goal, starting worker agents on the Hive's folders and
            landing what they finish. It reads code in its own copies, never in your checkouts.
          </p>
          {#if preflight?.login_warning}
            <!-- A warning, never a block: a login Claude can't vouch for (a token) isn't reported. -->
            <p class="warn login" role="status">{preflight.login_warning}</p>
          {/if}
          <label class="field">
            <span class="label">Goal</span>
            <input bind:value={goal} placeholder="One line: what done looks like" />
            <span class="hint">Shown on the Hive's header. The queen won't start workers on this line alone.</span>
          </label>
          <label class="field">
            <span class="label">Name</span>
            <input bind:value={name} placeholder="Session store rewrite" />
            <span class="hint">The workspace's name, and the workstream's on the task board.{#if landing === 'integration' && slug} Branch: <code>hive/{slug}</code>{/if}</span>
          </label>
          <label class="field">
            <span class="label">Project brief <span class="opt">optional</span></span>
            <textarea rows="7" bind:value={brief} placeholder="What the queen needs to start: the plan, who it's for, constraints, links. Or where to get them: “Bridge to the API tab for the specs.”"></textarea>
            <span class="hint">Given to the queen only; workers get what she tells them.</span>
            <span class="hint count" class:over={briefCount > MAX_BRIEF}>{briefCount.toLocaleString()} / 32,000 characters</span>
          </label>
          <div class="brief-files">
            {#each briefFiles as f (f)}
              <div class="brief-file">
                <code>{fileName(f)}</code>
                <IconButton tooltip="Remove {fileName(f)}" onclick={() => (briefFiles = briefFiles.filter((x) => x !== f))} aria-label="Remove {fileName(f)}">&times;</IconButton>
              </div>
            {/each}
            {#if briefFiles.length < MAX_BRIEF_FILES}
              <Button variant="secondary" onclick={attachBriefFiles}>Attach files…</Button>
            {/if}
            <span class="hint">A plan, a spec, notes. Copied for the queen when the Hive is made.</span>
          </div>
          {#if rulesOpen || instructions.trim()}
            <label class="field">
              <span class="label">Rules for every agent <span class="opt">optional</span></span>
              <textarea rows="4" bind:value={instructions} placeholder="Rules for all work, whatever the task: “use pnpm”, “don't touch legacy/”, “British English”"></textarea>
              <span class="hint">Every worker gets these too, so keep them short.</span>
              <span class="hint count" class:over={instructionCount > MAX_INSTRUCTIONS}>{instructionCount.toLocaleString()} / 16,000 characters</span>
            </label>
          {:else}
            <button type="button" class="reveal" onclick={() => (rulesOpen = true)}>Add rules for every agent</button>
          {/if}

        {:else if current.key === 'folders'}
          <p class="lede">Workers get their own copies of each git folder, and land their work back into it. A plain folder is shared read-only. Setup and land check can wait: the queen can set them as the project takes shape.</p>
          {#if folders.length === 0 && primaryPending}
            <p class="hint">Finding the folder you were working in…</p>
          {:else if folders.length === 0}
            <p class="hint">Add the Primary folder: where workers work unless a task says otherwise.</p>
          {/if}
          <div class="list">
            {#each folders as f, i (f.key)}
              <div class="row" class:primary={f.primary}>
                <div class="row-top">
                  <label class="radio">
                    <input type="radio" name="hive-primary" checked={f.primary} onchange={() => setPrimary(f.key)} />
                    Primary
                  </label>
                  <input class="fname" aria-label="Folder name" value={f.name} oninput={(e) => patch(f.key, { name: (e.currentTarget as HTMLInputElement).value })} />
                  {#if f.detectedKind === 'git'}
                    <select aria-label="Folder kind" value={f.kind} onchange={(e) => patch(f.key, { kind: (e.currentTarget as HTMLSelectElement).value })}>
                      <option value="git">git repo</option>
                      <option value="plain">plain, read-only</option>
                    </select>
                  {:else}
                    <span class="kind">plain, read-only</span>
                  {/if}
                  <IconButton tooltip="Remove this folder" onclick={() => removeFolder(f.key)} aria-label="Remove {f.name}">&times;</IconButton>
                </div>
                <div class="mono path">{f.path}</div>
                {#if f.repoTop}
                  <div class="note-line">
                    Inside the repo at <span class="mono">{f.repoTop}</span>. As a git folder it has to be the whole repo.
                    <button class="link" onclick={() => addFolder(f.repoTop!, i)}>Use the whole repo</button>
                  </div>
                {/if}
                {#if f.kind === 'git' && f.fresh}
                  <p class="note-line">
                    A new project. At Create, maiTerm {f.detectedBase === null ? 'makes it a git repo' : 'gives it a first commit'} on {f.base.trim() || 'main'} and trusts it.
                    The queen adds the setup and land check once the code has them.
                  </p>
                {:else if f.kind === 'git'}
                  {#if f.uncommitted}
                    <div class="trust">
                      <span class="trust-text">This repo has no commit yet, and a worker's copy starts from one.</span>
                      <Button variant="secondary" disabled={committing === f.key} onclick={() => void commitFirst(f)}>{committing === f.key ? 'Committing…' : 'Commit these files'}</Button>
                      {#if commitError?.key === f.key}<span class="err">{commitError.text}</span>{/if}
                    </div>
                  {/if}
                  <div class="grid">
                    <label><span>Base</span><input value={f.base} placeholder={f.detectedBase ?? 'branch'} oninput={(e) => patch(f.key, { base: (e.currentTarget as HTMLInputElement).value })} /></label>
                    <label><span>Setup</span><input value={f.setup} placeholder="optional" oninput={(e) => patch(f.key, { setup: (e.currentTarget as HTMLInputElement).value })} /></label>
                    <label><span>Land check</span><input value={f.land_check} placeholder="optional" oninput={(e) => patch(f.key, { land_check: (e.currentTarget as HTMLInputElement).value })} /></label>
                  </div>
                  {#if !f.trusted}
                    <div class="trust">
                      <Tooltip text={trustTip}>
                        <span class="trust-text">Claude doesn't trust this repo yet{preflight?.trust_account ? ` under “${preflight.trust_account}”` : ''}. You can carry on and trust it any time before Create.</span>
                      </Tooltip>
                      <Button variant="secondary" disabled={trusting === f.key} onclick={() => void trustRepo(f)}>{trusting === f.key ? 'Trusting…' : 'Trust this repo'}</Button>
                      {#if trustError?.key === f.key}<span class="err">{trustError.text}</span>{/if}
                    </div>
                  {/if}
                {/if}
              </div>
            {/each}
          </div>
          <div class="actions-row">
            <Button variant="secondary" onclick={pickFolder}>Add folder…</Button>
            {#if folderNote}<span class="warn">{folderNote}</span>{/if}
          </div>

        {:else if current.key === 'crew'}
          <div class="field">
            <span class="label">Workers at once</span>
            <div class="inline">
              <input class="num" type="number" min="1" max={MAX_CAP} bind:value={cap} />
              <Tooltip text="The queen starts only as many as the plan needs. If memory runs short, maiTerm holds new workers until it eases, and builds and tests take turns in the run queue.">
                <span class="hint">At most this many; the queen decides how many it needs</span>
              </Tooltip>
            </div>
          </div>
          <div class="field">
            <span class="label">Models</span>
            <div class="models">
              <span>Queen</span>
              <select aria-label="Queen model" bind:value={coordModel}>{#each MODELS as m (m)}<option value={m}>Claude {m}</option>{/each}</select>
              <select aria-label="Queen effort" bind:value={coordEffort}>{#each EFFORTS as e (e)}<option value={e}>{e} effort</option>{/each}</select>
              <span>Workers</span>
              <select aria-label="Worker model" bind:value={workerModel}>{#each MODELS as m (m)}<option value={m}>Claude {m}</option>{/each}</select>
              <select aria-label="Worker effort" bind:value={workerEffort}>{#each EFFORTS as e (e)}<option value={e}>{e} effort</option>{/each}</select>
            </div>
            <span class="hint">Both can be changed later in the Hive's settings.</span>
          </div>
          <fieldset class="field">
            <legend class="label">How work lands <span class="opt">can't be changed later</span></legend>
            <label class="choice"><input type="radio" name="hive-landing" value="base" bind:group={landing} /><span><b>Straight into Base</b><span class="hint">The queen merges each finished worker into its repo's Base branch.</span></span></label>
            <label class="choice"><input type="radio" name="hive-landing" value="integration" bind:group={landing} /><span><b>Into a branch of its own</b><span class="hint">The queen lands each finished worker into the Hive's branch. Base stays untouched until you approve landing that branch into it, on a card.</span></span></label>
          </fieldset>
          {#if landing === 'base'}
            <label class="choice">
              <input type="checkbox" bind:checked={pushAfterLand} />
              <span><b>Push after each land</b><span class="hint">Each land to Base also pushes that repo's Base.</span></span>
            </label>
          {/if}
          <fieldset class="field">
            <legend class="label">Chats on your phone</legend>
            <label class="choice"><input type="radio" name="hive-phone" value="coordinator" bind:group={phone} /><span><b>The queen only</b><span class="hint">It speaks for its workers.</span></span></label>
            <label class="choice"><input type="radio" name="hive-phone" value="all" bind:group={phone} /><span><b>The queen and its workers</b></span></label>
            <label class="choice"><input type="radio" name="hive-phone" value="none" bind:group={phone} /><span><b>Nobody</b><span class="hint">No agent of this Hive is a chat in maiLink. Can't be changed later.</span></span></label>
          </fieldset>

        {:else if current.key === 'tools'}
          <!-- "What it can make" (docs/hive-media.md §7): read-only, above the picker, which it never touches.
               The panel reads startOpen once, at mount, and mounts only while this step shows, so the
               goal and folders it reads are the ones the human just left (or a restored draft's). The
               one place it is computed. A proposal's `media` is its third argument and is also handed over as
               `requested`: the panel tags those rows, and its first mount spends the seed (`onseeded`). -->
          <HiveMediaPanel bind:this={mediaPanel} {workspaceId} startOpen={shouldStartOpen(goal, folders, mediaSeed)} requested={mediaSeed} onseeded={() => (mediaSeed = [])} onchanged={detectFromSetups} onstarted={(st) => setupWatch.started(st)} />
          <div class="field">
            <span class="label">Tools</span>
            {#if tools === null}
              <p class="hint">Looking for tools…</p>
            {:else if tools.length === 0}
              <p class="hint">Nothing detected: no MCP servers, ffmpeg, ImageMagick, SoX, Blender, skills or ComfyUI.</p>
            {:else}
              <span class="hint">Tick what this Hive's workers may use.</span>
              {#if toolsSummary}
                <p class="summary">
                  From your defaults: {summarizeTools(pickedWords)}
                  <button type="button" class="link" onclick={() => (toolsOpen = true)}>Change</button>
                </p>
              {:else}
                <HiveToolPicker {tools} {picked} onchange={pickTools} />
              {/if}
            {/if}
          </div>
          <div class="field">
            <span class="label">Budget for paid generation</span>
            <div class="inline">
              <span>$</span><input class="num" type="number" min="0" step="1" bind:value={budgetDollars} />
            </div>
            <span class="hint">A rule agents follow and a total you watch, not a wall: spends already under way can carry the total past it, and the only hard limit is your provider account's own credit.</span>
          </div>
          <div class="save-defaults">
            {#if savedDefaults}
              <span class="hint">Saved. New Hives start from these tools and crew choices.</span>
            {:else}
              <Tooltip text="Your tool picks, models, workers at once, budget, push after land and phone choice become the starting point for new Hives (Preferences → Hive).">
                <button type="button" class="link" disabled={!!validateCap({ cap: Number(cap) })} onclick={() => void saveAsDefaults()}>Save as my defaults</button>
              </Tooltip>
            {/if}
            {#if saveDefaultsError}<span class="error">{saveDefaultsError}</span>{/if}
          </div>

        {:else if current.key === 'stack'}
          <p class="lede">What workers start to try their work, such as a dev server, an API or a database. Found in your folders and your other workspaces.</p>
          {#if folders.length === 0}
            <p class="hint">Add a folder to see what it runs.</p>
          {:else if nothingToRun}
            {@const fresh = folders.filter((f) => f.fresh)}
            {@const found = folders.filter((f) => !f.fresh)}
            {#if fresh.length}
              <p class="hint">{andList(fresh.map((f) => f.name))} {fresh.length === 1 ? 'is a new project' : 'are new projects'}, so there's nothing to run yet. The queen adds a dev server or other services to the workspace's stack once the code has them.</p>
            {/if}
            {#if found.length}
              <p class="hint">No dev server, database or other service was found in {andList(found.map((f) => f.name))}. If the work needs one later, the queen can add it.</p>
            {/if}
          {/if}
          {#if runningElsewhere.length}
            <div class="stack-group">
              <span class="label">Already running in another workspace</span>
              <span class="hint">Used from there, never started twice.</span>
            </div>
          {/if}
          {#each runningElsewhere as s (s.id)}
            {@const on = shareOn(s)}
            {@const code = !sharesByDefault(s.service, offers)}
            <label class="check stack-row">
              <input type="checkbox" checked={on}
                onchange={() => (shareChoice = { ...shareChoice, [s.id]: !on })} />
              <span class="mono">{s.name}</span>
              {#if code && !on}
                <span class="hint">running in {s.workspace}, but it's this repo's code: the Hive runs it per branch — add <code>{'{port}'}</code> to its suggestion below</span>
              {:else if code}
                <span class="warn">use the one running in {s.workspace}: no branch can run it</span>
              {:else}
                <span class="hint">use the one running in {s.workspace}</span>
              {/if}
            </label>
          {/each}
          {#each folders as f (f.key)}
            {@const list = suggestions[f.path]}
            {#if list === undefined || list === null}
              <p class="hint">Looking in {f.name}…</p>
            {:else if list.length}
              <div class="stack-group">
                <span class="label">Found in {f.name}</span>
                <span class="hint">A command with <code>{'{port}'}</code> gives each worker's branch its own copy on its own port. Without it, the workers take turns.</span>
              </div>
              {#each list as s (s.name)}
                {@const p = pickOf(f.path, s)}
                {@const v = importVerdict({ command: p.command, cwd: s.cwd, env: s.env }, clashes)}
                {@const cover = coveredBy(s, p.command)}
                <div class="stack-pick">
                  <label class="check">
                    <input type="checkbox" checked={p.on && !cover && v.kind !== 'refused'} disabled={!!cover || v.kind === 'refused'}
                      onchange={() => setPick(f.path, s, { on: !p.on })} />
                    <span class="mono">{s.name}</span>
                    <span class="hint">{s.source}</span>
                  </label>
                  <input class="mono cmd" aria-label="Command for {s.name}" value={p.command}
                    oninput={(e) => setPick(f.path, s, { command: (e.currentTarget as HTMLInputElement).value })} />
                  {#if cover}
                    <span class="hint">the {cover.name} running in {cover.workspace} is used instead; untick it above to import this</span>
                  {:else}
                    <span class={v.kind === 'copies' ? 'hint' : v.kind === 'fixed' ? 'warn' : 'error'}>{v.detail}</span>
                  {/if}
                </div>
              {/each}
            {/if}
          {/each}

        {:else}
          <div class="review">
            <p>
              A queen on <b>Claude {coordModel}</b> ({coordEffort} effort) works toward
              “{goal.trim()}”. It starts up to <b>{cap}</b> workers on <b>Claude {workerModel}</b> ({workerEffort} effort)
              in <b>{folderList.join(', ')}</b>, and lands each finished worker
              {landing === 'base' ? "straight into its repo's Base" : `into the Hive's branch hive/${slug}`}{pushes ? ', then pushes it' : ''}.
            </p>
            <p>
              {pickedWords.length ? `It can make things with ${pickedWords.join(', ')}` : 'No extra tools'}, with
              a ${budget} budget for paid generation.
              {stackRows.length ? `Its stack: ${stackRows.map((r) => r.name).join(', ')}.` : 'It has no stack services.'}
              On your phone: {PHONE_TEXT[phone].toLowerCase()}.
            </p>
            <p>
              {#if brief.trim() || briefFiles.length}
                It starts from your project brief{briefFiles.length ? ` and ${briefFiles.length} attached file${briefFiles.length === 1 ? '' : 's'}` : ''},
              {:else}
                With no project brief it asks you what it needs,
              {/if}
              and you confirm its completion criteria before any worker starts.
              {#if instructions.trim()}Every agent also follows your {instructionCount.toLocaleString()} characters of rules.{/if}
            </p>
            {#if workerHosts.length}
              <div class="grant">
                <Tooltip text="Every worker's sandbox may connect to these, beyond the package registries, from its first launch. Proposed by the agent; pressing Create grants them. You can change them later in the Hive's settings.">
                  <span class="label">Workers may also reach</span>
                </Tooltip>
                <div class="brief-files">
                  {#each workerHosts as h (h)}
                    <div class="brief-file">
                      <code>{h}</code>
                      <IconButton tooltip="Don't grant {h}" onclick={() => (workerHosts = workerHosts.filter((x) => x !== h))} aria-label="Remove {h}">&times;</IconButton>
                    </div>
                  {/each}
                </div>
              </div>
            {/if}
            {#if workerSockets.length}
              <div class="grant">
                <Tooltip text="Local database sockets every worker may connect to, from its first launch. Proposed by the agent; pressing Create grants them. You can change them later in the Hive's settings.">
                  <span class="label">Workers may connect to</span>
                </Tooltip>
                <div class="brief-files">
                  {#each workerSockets as s (s)}
                    <div class="brief-file">
                      <code>{s}</code>
                      <IconButton tooltip="Don't grant {s}" onclick={() => (workerSockets = workerSockets.filter((x) => x !== s))} aria-label="Remove {s}">&times;</IconButton>
                    </div>
                  {/each}
                </div>
              </div>
            {/if}
            {#each untrusted as f (f.key)}
              <div class="trust">
                <Tooltip text={trustTip}>
                  <span class="trust-text">Claude doesn't trust <b>{f.name}</b> yet: the queen and its workers would stop at Claude's trust question there.</span>
                </Tooltip>
                <Button variant="secondary" disabled={trusting === f.key} onclick={() => void trustRepo(f)}>{trusting === f.key ? 'Trusting…' : 'Trust this repo'}</Button>
                {#if trustError?.key === f.key}<span class="err">{trustError.text}</span>{/if}
              </div>
            {/each}
            <p class="hint">Creating it replaces this workspace's shell with the queen, which starts at once.</p>
          </div>
        {/if}
      </div>
    </div>

    <div class="footer">
      {#if createError}
        <span class="error foot">{createError}</span>
      {:else if here && !blocked}
        <span class="hint foot">{here}</span>
      {:else if isLast && (problem ?? stackProblem) && !blocked}
        <span class="hint foot">{problem ?? stackProblem}</span>
      {:else}
        <span class="foot"></span>
      {/if}
      <Button variant="secondary" onclick={close} disabled={creating}>Cancel</Button>
      {#if step > 0}<Button variant="secondary" onclick={() => go(step - 1)} disabled={creating}>Back</Button>{/if}
      {#if isLast}
        <Button variant="primary" onclick={create} disabled={!canCreate}>{creating ? 'Creating…' : 'Create Hive'}</Button>
      {:else}
        <Button variant="primary" onclick={next} disabled={!!here}>Next: {STEPS[step + 1].title}</Button>
      {/if}
    </div>
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.6);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }
  .modal {
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 10px;
    width: 780px;
    max-width: calc(100vw - 32px);
    height: min(640px, 88vh);
    display: flex;
    flex-direction: column;
    box-shadow: 0 8px 32px rgba(0, 0, 0, 0.4);
    outline: none;
  }
  .header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 16px 20px 12px;
    border-bottom: 1px solid var(--bg-light);
  }
  .header h2 { font-size: 1.154rem; font-weight: 600; color: var(--fg); margin: 0; overflow-wrap: anywhere; }

  /* The wizard: the step rail beside the step's body. */
  .wizard { flex: 1; min-height: 0; display: flex; }
  .rail { flex: 0 0 196px; border-right: 1px solid var(--bg-light); padding: 14px 10px; overflow-y: auto; background: color-mix(in srgb, var(--bg-dark) 35%, transparent); }
  .rail ol { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; position: relative; }
  /* The thread the steps hang on. */
  .rail ol::before { content: ''; position: absolute; left: 17px; top: 14px; bottom: 14px; width: 1px; background: var(--bg-light); }
  .stp {
    position: relative;
    display: flex;
    align-items: flex-start;
    gap: 10px;
    width: 100%;
    text-align: left;
    background: none;
    border: none;
    border-radius: 6px;
    padding: 7px 6px;
    color: var(--fg-dim);
    font: inherit;
    cursor: pointer;
  }
  .stp:hover:not(:disabled) { background: var(--bg-medium); }
  .stp:disabled { cursor: default; opacity: 0.55; }
  .stp:focus-visible { outline: 2px solid var(--accent); outline-offset: -2px; }
  .dot {
    flex: 0 0 auto;
    width: 22px;
    height: 22px;
    border-radius: 50%;
    display: grid;
    place-items: center;
    font-size: 0.769rem;
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    color: var(--fg-dim);
    transition: background 0.15s, border-color 0.15s, color 0.15s;
  }
  .stp.done .dot { background: color-mix(in srgb, var(--green, #9ece6a) 18%, var(--bg-medium)); border-color: color-mix(in srgb, var(--green, #9ece6a) 55%, transparent); color: var(--green, #9ece6a); }
  .stp.current .dot { background: var(--accent); border-color: var(--accent); color: var(--bg-dark); }
  .stp-text { display: flex; flex-direction: column; gap: 2px; min-width: 0; padding-top: 2px; }
  .stp-title { font-size: 0.923rem; color: inherit; }
  .stp.current .stp-title { color: var(--fg); font-weight: 600; }
  .stp.done .stp-title { color: var(--fg); }
  /* The receipt: what was chosen at that step, two lines at most. */
  .stp-receipt {
    font-size: 0.808rem;
    color: var(--fg-dim);
    line-height: 1.35;
    overflow-wrap: anywhere;
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }

  .body { flex: 1; min-width: 0; padding: 18px 22px; overflow-y: auto; display: flex; flex-direction: column; gap: 16px; }
  .body h3 { margin: 0; font-size: 1.308rem; font-weight: 600; color: var(--fg); letter-spacing: -0.01em; outline: none; }
  .lede { font-size: 0.923rem; color: var(--fg-dim); margin: -6px 0 0; line-height: 1.5; max-width: 62ch; }
  .field { display: flex; flex-direction: column; gap: 5px; margin: 0; padding: 0; border: 0; min-width: 0; }
  .label { font-size: 0.923rem; font-weight: 600; color: var(--fg); padding: 0; }
  .opt { font-weight: 400; color: var(--fg-dim); margin-left: 6px; font-size: 0.846rem; }
  input:not([type='checkbox']):not([type='radio']), textarea, select {
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    color: var(--fg);
    font: inherit;
    font-size: 0.923rem;
    padding: 6px 8px;
    min-width: 0;
  }
  input:focus, textarea:focus, select:focus { outline: none; border-color: var(--accent); }
  textarea { resize: vertical; line-height: 1.45; }
  input[type='checkbox'], input[type='radio'] { accent-color: var(--accent); }
  .hint { font-size: 0.846rem; color: var(--fg-dim); overflow-wrap: anywhere; line-height: 1.45; }
  .count { align-self: flex-end; font-variant-numeric: tabular-nums; }
  .count.over { color: var(--red, #f7768e); }
  .brief-files { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 8px; }
  .brief-files .hint { flex-basis: 100%; }
  .brief-file { display: inline-flex; align-items: center; gap: 2px; min-width: 0; max-width: 100%; border: 1px solid var(--bg-light); border-radius: 6px; padding-left: 8px; }
  .brief-file code { font-size: 0.846rem; overflow-wrap: anywhere; }
  .reveal { align-self: flex-start; background: none; border: 0; padding: 2px 0; color: var(--accent); font: inherit; font-size: 0.923rem; cursor: pointer; }
  .reveal:hover { text-decoration: underline; }
  .reveal:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; border-radius: 3px; }
  .list { display: flex; flex-direction: column; gap: 8px; }
  .row { border: 1px solid var(--bg-light); border-radius: 8px; padding: 10px 12px; display: flex; flex-direction: column; gap: 6px; }
  .row.primary { border-color: color-mix(in srgb, var(--accent) 50%, var(--bg-light)); }
  .row-top { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .fname { flex: 1; min-width: 120px; }
  .kind { font-size: 0.846rem; color: var(--fg-dim); }
  .path { color: var(--fg-dim); }
  .grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 6px; }
  .grid label { display: flex; flex-direction: column; gap: 3px; font-size: 0.846rem; color: var(--fg-dim); }
  .radio, .check { display: flex; align-items: center; gap: 6px; font-size: 0.923rem; color: var(--fg); cursor: pointer; flex-wrap: wrap; }
  /* A choice with a line under it saying what it does. */
  .choice { display: flex; align-items: flex-start; gap: 8px; font-size: 0.923rem; color: var(--fg); cursor: pointer; padding: 3px 0; }
  .choice input { margin-top: 3px; }
  .choice > span { display: flex; flex-direction: column; gap: 1px; min-width: 0; }
  .choice b { font-weight: 500; }
  fieldset.field { gap: 4px; }
  legend.label { margin-bottom: 4px; }
  .actions-row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .inline { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .num { width: 80px; }
  .models { display: grid; grid-template-columns: auto 1fr 1fr; gap: 6px 8px; align-items: center; font-size: 0.923rem; color: var(--fg); }
  .summary { margin: 0; font-size: 0.923rem; color: var(--fg); overflow-wrap: anywhere; line-height: 1.5; }
  .summary .link { margin-left: 6px; font-size: 0.923rem; }
  .save-defaults { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; margin-top: auto; padding-top: 4px; }
  .stack-group { display: flex; flex-direction: column; gap: 2px; margin-top: 4px; }
  .stack-row { display: flex; gap: 8px; align-items: baseline; flex-wrap: wrap; }
  .stack-pick { display: flex; flex-direction: column; gap: 4px; padding: 4px 0; }
  .cmd { width: 100%; }
  .review { display: flex; flex-direction: column; gap: 12px; max-width: 62ch; }
  .review p { margin: 0; font-size: 1rem; line-height: 1.6; color: var(--fg); }
  .review p.hint { font-size: 0.846rem; color: var(--fg-dim); }
  .review b { font-weight: 600; }
  .grant { display: flex; flex-direction: column; gap: 6px; }
  .mono { font-family: var(--font-mono, ui-monospace, monospace); font-size: 0.846rem; color: var(--fg); overflow-wrap: anywhere; }
  code { font-family: var(--font-mono, ui-monospace, monospace); font-size: 0.9em; background: var(--bg-dark); padding: 1px 4px; border-radius: 3px; }
  .note-line { font-size: 0.846rem; color: var(--fg-dim); overflow-wrap: anywhere; }
  .warn { font-size: 0.846rem; color: var(--yellow, #e0af68); overflow-wrap: anywhere; }
  .login { margin: 0; }
  .error { color: var(--red, #f7768e); font-size: 0.923rem; overflow-wrap: anywhere; margin: 0; }
  .link { background: none; border: none; padding: 0; color: var(--accent); cursor: pointer; font: inherit; font-size: 0.846rem; }
  .link:disabled { color: var(--fg-dim); cursor: default; }
  .trust { display: flex; flex-wrap: wrap; align-items: center; gap: 6px 10px; padding: 8px 10px; border-radius: 6px; background: color-mix(in srgb, var(--yellow, #e0af68) 10%, transparent); }
  .trust-text { font-size: 0.846rem; color: var(--fg); overflow-wrap: anywhere; flex: 1 1 220px; }
  .trust .err { flex-basis: 100%; font-size: 0.846rem; color: var(--red, #f7768e); }
  .resumed { font-size: 0.846rem; color: var(--fg-dim); margin-left: auto; margin-right: 8px; }
  .footer { display: flex; justify-content: flex-end; align-items: center; gap: 8px; padding: 12px 20px; border-top: 1px solid var(--bg-light); flex-wrap: wrap; }
  .foot { margin-right: auto; flex: 1 1 200px; }

  /* Narrow: the rail becomes a row of numbered dots above the step. */
  @media (max-width: 620px) {
    .wizard { flex-direction: column; }
    .rail { flex: 0 0 auto; border-right: 0; border-bottom: 1px solid var(--bg-light); padding: 8px 10px; }
    .rail ol { flex-direction: row; justify-content: space-between; }
    .rail ol::before { left: 20px; right: 20px; top: 50%; bottom: auto; width: auto; height: 1px; }
    .stp { width: auto; }
    .stp-text { display: none; }
  }
  @media (prefers-reduced-motion: reduce) {
    .dot { transition: none; }
  }
</style>
