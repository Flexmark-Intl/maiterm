<script lang="ts">
  import { overlordVisibility } from '$lib/overlord/visibility';
  import { slide } from 'svelte/transition';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { DEFAULT_OVERLORD_RULES, seedDefaultOverlordRules } from '$lib/overlord/defaults';
  import * as commands from '$lib/tauri/commands';
  import Icon from '$lib/components/Icon.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import {
    conditionChip, conditionSource, describeCondition, describeGate, DEFAULT_AGENT_STATES,
    fmtSeconds, guardsForCondition, ruleWarnings, scopeLabel, sequenceSummary,
  } from '$lib/overlord/format';
  import '$lib/overlord/deck.css';
  import type {
    OverlordCondition, OverlordGate, OverlordRule, OverlordStep, OverlordAgentStateName,
  } from '$lib/tauri/types';

  /**
   * Overlord rules editor (docs/overlord.md §5).
   *
   * A rule types into a live terminal with the human's own authority, so the editor's
   * first job is COMPREHENSION: every rule states itself as a sentence before you ever
   * open it, the directive text is presented verbatim as the payload it is, and guard
   * combinations that would make a rule silently dead are called out inline.
   *
   * The guards block lives here and only here — it is unreachable from Overlord's
   * proposeRuleChanges MCP surface (§10 field tiers), which is what makes envelope-free
   * injection safe. That's stated in the UI, not just in the docs.
   */

  // The playbook is edited as text, one entry per line, and saved on blur — not per keystroke,
  // which would re-split a half-typed line into entries. Re-seeded when the stored list
  // changes underneath (an approved proposal from the agent), unless the field has focus.
  //
  // A save is a three-way merge against what was stored at FOCUS, not a write of the draft:
  // an entry approved meanwhile (the phone, another window) is not in the draft, and writing
  // the draft back would delete it with nothing to say so.
  let playbookDraft = $state(preferencesStore.overlordPlaybook.join('\n'));
  let playbookFocused = false;
  let playbookAtFocus: string[] = [];
  $effect(() => {
    const stored = preferencesStore.overlordPlaybook.join('\n');
    if (!playbookFocused) playbookDraft = stored;
  });
  function focusPlaybook() {
    playbookFocused = true;
    playbookAtFocus = [...preferencesStore.overlordPlaybook];
  }
  /** Merge the draft into the stored list. Also run while the field still has focus (the
   *  window losing focus or closing), so the baseline moves to what was just written — a
   *  stale baseline would read my own saved edits as "added elsewhere" and resurrect any I
   *  then delete. */
  function flushPlaybook() {
    if (!playbookFocused) return;
    const mine = playbookDraft.split('\n').map((l) => l.trim()).filter(Boolean);
    const base = playbookAtFocus;
    const theirs = [...preferencesStore.overlordPlaybook];
    if (mine.join('\n') === base.join('\n')) {
      playbookAtFocus = theirs;
      return;
    }
    // My edits, minus what was removed elsewhere since focus, plus what was added there.
    const merged = [
      ...mine.filter((l) => !(base.includes(l) && !theirs.includes(l))),
      ...theirs.filter((l) => !base.includes(l)),
    ];
    const next = [...new Set(merged)];
    playbookAtFocus = next;
    if (next.join('\n') !== theirs.join('\n')) void preferencesStore.setOverlordPlaybook(next);
  }
  function savePlaybook() {
    flushPlaybook();
    playbookFocused = false;
    playbookDraft = preferencesStore.overlordPlaybook.join('\n');
  }
  // Escape and Cmd+W close the Preferences window outright, and a closing webview need not
  // blur the field first — so an edit would die unsaved. Same last-ditch flush the comms
  // fields use (routes/preferences/+page.svelte).
  // The keys themselves are caught in the CAPTURE phase, which runs before the page's own
  // window keydown handler closes the window.
  $effect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' || (e.key === 'w' && (e.metaKey || e.ctrlKey))) flushPlaybook();
    };
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('pagehide', flushPlaybook);
    window.addEventListener('blur', flushPlaybook);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('pagehide', flushPlaybook);
      window.removeEventListener('blur', flushPlaybook);
      flushPlaybook();
    };
  });

  let expandedId = $state<string | null>(null);
  let confirmDeleteId = $state<string | null>(null);

  // All workspaces across windows, for scope chips (preferences is its own window, so
  // the per-window workspacesStore is empty here).
  let allWorkspaces = $state<{ id: string; name: string }[]>([]);
  $effect(() => {
    // Preferences has no terminal registry. Use persisted suspension markers
    // across windows and refresh when returning from another window.
    const refresh = () => commands.getAppData().then((data) => {
      allWorkspaces = data.windows.flatMap((w) =>
        overlordVisibility(w.workspaces, () => true).workspaces
          .filter((ws) => !ws.overlord).map((ws) => ({ id: ws.id, name: ws.name })),
      );
    }).catch(() => {});
    void refresh();
    window.addEventListener('focus', refresh);
    return () => window.removeEventListener('focus', refresh);
  });

  const rules = $derived(preferencesStore.overlordRules);
  const activeCount = $derived(rules.filter((r) => r.enabled).length);
  const wsName = (id: string) => allWorkspaces.find((w) => w.id === id)?.name ?? 'unavailable workspace';

  function setRules(next: OverlordRule[]) { preferencesStore.setOverlordRules(next); }

  function updateRule(id: string, patch: Partial<OverlordRule>, markModified = true) {
    setRules(rules.map((r) => {
      if (r.id !== id) return r;
      const next = { ...r, ...patch };
      if (markModified && r.default_id) next.user_modified = true;
      return next;
    }));
  }

  function addRule() {
    const rule: OverlordRule = {
      id: crypto.randomUUID(),
      name: 'New rule',
      description: null,
      enabled: false,
      workspaces: [],
      cooldown: 1800,
      origin: 'user',
      when: { event: 'context_pct', at_or_above: 55 },
      guards: {
        agent_state: ['idle'],
        min_quiet_ms: 3000,
        require_live_repl: true,
        max_per_hour: 1,
        only_if_no_outstanding: true,
      },
      sequence: [{ kind: 'process', text: '', await: { until: 'turn_end' }, timeout_seconds: 600, on_timeout: 'abort' }],
    };
    setRules([rule, ...rules]);
    expandedId = rule.id;
  }

  function deleteRule(rule: OverlordRule) {
    if (confirmDeleteId !== rule.id) { confirmDeleteId = rule.id; return; }
    confirmDeleteId = null;
    if (rule.default_id) {
      preferencesStore.setHiddenDefaultOverlordRules([
        ...preferencesStore.hiddenDefaultOverlordRules, rule.default_id,
      ]);
    }
    setRules(rules.filter((r) => r.id !== rule.id));
  }

  function restoreDefault(rule: OverlordRule) {
    if (!rule.default_id) return;
    const tmpl = DEFAULT_OVERLORD_RULES[rule.default_id];
    if (!tmpl) return;
    const next = rules.map((r) => (r.id === rule.id ? { ...r, ...structuredClone(tmpl), user_modified: false } : r));
    // Back on the default, a rule split out of it arrives now (`SPLIT_FROM`, defaults.ts).
    const snapshot = $state.snapshot(next) as OverlordRule[];
    setRules(seedDefaultOverlordRules(snapshot, preferencesStore.hiddenDefaultOverlordRules) ?? snapshot);
  }

  function restoreAllDefaults() {
    preferencesStore.setHiddenDefaultOverlordRules([]);
    const seeded = seedDefaultOverlordRules($state.snapshot(rules) as OverlordRule[], []);
    if (seeded) setRules(seeded);
  }

  // ── Condition ───────────────────────────────────────────────────────────────
  const CONDITION_EVENTS = [
    { value: 'context_pct', label: 'Context reaches', unit: '%', param: 'at_or_above' },
    { value: 'commit', label: 'A commit lands', unit: '', param: null },
    { value: 'turn_end', label: 'Every turn ends', unit: '', param: null },
    { value: 'tab_idle', label: 'Tab goes idle for', unit: 'min', param: 'minutes' },
    { value: 'no_todo_list', label: 'Work is not on the task list', unit: '', param: null },
    { value: 'task_stale', label: 'Board task stale for', unit: 'days', param: 'days' },
    { value: 'agent_unready', label: 'Agent running but unbound', unit: '', param: null },
    { value: 'permission_pending', label: 'Permission waits for', unit: 'min', param: 'minutes' },
    { value: 'directive_unacked', label: 'Directive unacked for', unit: 'min', param: 'minutes' },
  ] as const;

  function conditionUnit(when: OverlordCondition): string {
    return CONDITION_EVENTS.find((c) => c.value === when.event)?.unit ?? '';
  }
  function conditionParam(when: OverlordCondition): number | null {
    if ('at_or_above' in when) return when.at_or_above;
    if ('minutes' in when) return when.minutes;
    if ('days' in when) return when.days;
    return null;
  }

  function setConditionEvent(rule: OverlordRule, event: string) {
    const def = CONDITION_EVENTS.find((c) => c.value === event);
    if (!def) return;
    let when: OverlordCondition;
    if (def.param === 'at_or_above') when = { event: 'context_pct', at_or_above: 55 };
    else if (def.param === 'minutes') when = { event, minutes: 10 } as OverlordCondition;
    else if (def.param === 'days') when = { event: 'task_stale', days: 3 };
    else when = { event } as OverlordCondition;
    // Some conditions are dead under the default guards — adjust the coupled guard so
    // picking a condition never silently produces a rule that can't fire. Shared with the
    // MCP create path, which used to know about only one of the three.
    updateRule(rule.id, { when, guards: guardsForCondition(rule.guards, when.event) });
  }

  function setConditionParam(rule: OverlordRule, value: number) {
    const w = { ...rule.when } as Record<string, unknown>;
    if ('at_or_above' in w) w.at_or_above = value;
    else if ('minutes' in w) w.minutes = value;
    else if ('days' in w) w.days = value;
    updateRule(rule.id, { when: w as unknown as OverlordCondition });
  }

  /** Blank or 0 removes the floor. */
  function setMinTokens(rule: OverlordRule, value: number) {
    if (rule.when.event !== 'context_pct') return;
    const { min_tokens: _, ...when } = rule.when;
    updateRule(rule.id, { when: value > 0 ? { ...when, min_tokens: value } : when });
  }

  // ── Steps ───────────────────────────────────────────────────────────────────
  const GATES = [
    { value: 'none', label: "Don't wait" },
    { value: 'turn_end', label: 'Wait for turn end' },
    { value: 'ack', label: 'Wait for ack' },
    { value: 'context_below', label: 'Wait for context under' },
    { value: 'idle_ms', label: 'Wait for quiet' },
  ] as const;
  const RUNTIMES = ['claude', 'codex', 'gemini'] as const;

  const gateValue = (s: OverlordStep) => s.await?.until ?? 'none';
  function gateParam(s: OverlordStep): number | null {
    if (s.await?.until === 'context_below') return s.await.pct;
    if (s.await?.until === 'idle_ms') return s.await.ms;
    return null;
  }
  const gateUnit = (s: OverlordStep) =>
    s.await?.until === 'context_below' ? '%' : s.await?.until === 'idle_ms' ? 'ms' : '';

  function updateStep(rule: OverlordRule, idx: number, patch: Partial<OverlordStep>) {
    updateRule(rule.id, { sequence: rule.sequence.map((s, i) => (i === idx ? { ...s, ...patch } : s)) });
  }

  function setStepGate(rule: OverlordRule, idx: number, until: string) {
    let gate: OverlordGate | null = null;
    if (until === 'turn_end') gate = { until: 'turn_end' };
    else if (until === 'ack') gate = { until: 'ack' };
    else if (until === 'context_below') gate = { until: 'context_below', pct: 30 };
    else if (until === 'idle_ms') gate = { until: 'idle_ms', ms: 5000 };
    updateStep(rule, idx, { await: gate });
  }

  function setStepGateParam(rule: OverlordRule, idx: number, value: number) {
    const step = rule.sequence[idx];
    if (step.await?.until === 'context_below') updateStep(rule, idx, { await: { until: 'context_below', pct: value } });
    else if (step.await?.until === 'idle_ms') updateStep(rule, idx, { await: { until: 'idle_ms', ms: value } });
  }

  function addStep(rule: OverlordRule) {
    updateRule(rule.id, {
      sequence: [...rule.sequence, { kind: 'process', text: '', await: { until: 'turn_end' }, timeout_seconds: 600, on_timeout: 'abort' }],
    });
  }
  function removeStep(rule: OverlordRule, idx: number) {
    if (rule.sequence.length <= 1) return;
    updateRule(rule.id, { sequence: rule.sequence.filter((_, i) => i !== idx) });
  }

  // ── Scope + guards ──────────────────────────────────────────────────────────
  const AGENT_STATES: OverlordAgentStateName[] = ['idle', 'active', 'permission'];

  function toggleGuardState(rule: OverlordRule, st: OverlordAgentStateName) {
    const cur = rule.guards.agent_state ?? DEFAULT_AGENT_STATES;
    const next = cur.includes(st) ? cur.filter((s) => s !== st) : [...cur, st];
    updateRule(rule.id, { guards: { ...rule.guards, agent_state: next.length ? next : ['idle'] } });
  }
  function toggleWorkspace(rule: OverlordRule, wsId: string) {
    const next = rule.workspaces.includes(wsId)
      ? rule.workspaces.filter((id) => id !== wsId)
      : [...rule.workspaces, wsId];
    updateRule(rule.id, { workspaces: next });
  }
  /** The key a rule is superseded BY. `rulesForWorkspace` matches on either the id or the
   *  default_id, and a default rule's id is re-minted when it is re-seeded — so pin to the
   *  default_id where there is one, or the override outlives exactly one update. */
  function supersedeKey(r: OverlordRule): string {
    return r.default_id ?? r.id;
  }

  /**
   * A scoped override: this rule REPLACES another wherever it applies.
   *
   * The field has always existed and the engine has always honoured it, but nothing in the
   * editor could set it — the only way to get one was to ask the agent to propose it, for
   * something the doc presents as the human's own escape hatch for scoped overrides.
   */
  function toggleSupersedes(rule: OverlordRule, other: OverlordRule) {
    const key = supersedeKey(other);
    const cur = rule.supersedes ?? [];
    const next = cur.includes(key) ? cur.filter((k) => k !== key) : [...cur, key];
    updateRule(rule.id, { supersedes: next.length ? next : undefined });
  }

  function toggleStepRuntime(rule: OverlordRule, idx: number, rt: (typeof RUNTIMES)[number]) {
    const step = rule.sequence[idx];
    const cur = step.runtimes ?? [...RUNTIMES];
    const next = cur.includes(rt) ? cur.filter((r) => r !== rt) : [...cur, rt];
    updateStep(rule, idx, { runtimes: next.length === RUNTIMES.length ? undefined : next });
  }
</script>

<div class="ov-rules">
  <!-- ══ Masthead ═══════════════════════════════════════════════════════════ -->
  <div class="masthead">
    <span class="masthead-mark">♔</span>
    <div class="masthead-copy">
      <p class="ov-label-lead">Overlord</p>
      <p class="lede">
        A per-window supervisor. It watches context pressure, commits, idleness and todo
        hygiene across your agent tabs, and types directives into them <em>with your
        authority</em> — the agent on the other end can't tell Overlord from you. Every
        injection is recorded verbatim in the ledger on the Overlord board.
      </p>
    </div>
  </div>

  <div class="settings">
    <div class="setting">
      <div class="setting-copy">
        <label for="overlord-enabled">Enable Overlord</label>
        <p class="setting-hint">
          Runs the supervisor in every window and adds the ♔ row to the sidebar. While this
          is off nothing is watched and nothing is typed into any tab.
        </p>
      </div>
      <button
        id="overlord-enabled"
        class="toggle"
        class:active={preferencesStore.overlordEnabled}
        onclick={() => preferencesStore.setOverlordEnabled(!preferencesStore.overlordEnabled)}
        aria-pressed={preferencesStore.overlordEnabled}
        aria-label="Toggle Overlord"
      >
        <span class="toggle-knob"></span>
      </button>
    </div>

    <div class="setting">
      <div class="setting-copy">
        <label for="overlord-propose">Ask before every directive</label>
        <p class="setting-hint">
          Rules land on the Overlord board as proposals you click to send, instead of typing
          into tabs on their own. Recommended until you trust the ruleset.
        </p>
      </div>
      <button
        id="overlord-propose"
        class="toggle"
        class:active={preferencesStore.overlordProposeMode}
        onclick={() => preferencesStore.setOverlordProposeMode(!preferencesStore.overlordProposeMode)}
        aria-pressed={preferencesStore.overlordProposeMode}
        aria-label="Toggle propose mode"
      >
        <span class="toggle-knob"></span>
      </button>
    </div>

    <!-- Who answers a tab's decision (docs/overlord.md §9.1.2). Off: the tab asks you and the
         agent leaves it alone. On: the tab escalates and waits, and the agent answers. Either
         way there is one asker per question. Inert while the Overlord is off, like follow-ups. -->
    <div class="setting" class:inert={!preferencesStore.overlordEnabled}>
      <div class="setting-copy">
        <label for="overlord-answers">Overlord agent answers escalations</label>
        <p class="setting-hint">
          {#if preferencesStore.overlordEnabled}
            Tabs bring their decisions to the Overlord agent instead of asking you, and it
            answers them from the playbook below — asking you only when the playbook doesn't
            cover a consequential call. While this is off, tabs ask you directly and the agent
            never repeats their questions.
          {:else}
            Lets the Overlord agent answer tabs' decisions for you. Turn on the Overlord first.
          {/if}
        </p>
      </div>
      <button
        id="overlord-answers"
        class="toggle"
        class:active={preferencesStore.escalationsToOverlord}
        disabled={!preferencesStore.overlordEnabled}
        onclick={() => {
          // Same WebKit guard as follow-ups: a click on a disabled button still lands.
          if (!preferencesStore.overlordEnabled) return;
          preferencesStore.setOverlordAnswersEscalations(!preferencesStore.overlordAnswersEscalations);
        }}
        aria-pressed={preferencesStore.escalationsToOverlord}
        aria-label="Toggle Overlord agent answering escalations"
      >
        <span class="toggle-knob"></span>
      </button>
    </div>

    <!-- Shown whenever the Overlord is on: the agent follows it for routine prompts in both
         modes, and an approved entry must be reviewable without switching answering on. -->
    {#if preferencesStore.overlordEnabled}
      <div class="setting playbook" transition:slide={{ duration: 160 }}>
        <div class="setting-copy">
          <label for="overlord-playbook">Overlord playbook</label>
          <p class="setting-hint">
            Your standing answers, one per line — what the agent may decide for you and how.
            It follows them when it answers a prompt{#if preferencesStore.escalationsToOverlord}
            or an escalation; when it has to ask you, it can propose adding your answer here{/if}.
            Nothing is added without your approval.
          </p>
          <textarea
            id="overlord-playbook"
            class="ov-textarea playbook-text"
            rows="5"
            spellcheck="false"
            placeholder={'Dependency installs and lockfile updates: approve.\nNever push to main without asking me.'}
            value={playbookDraft}
            onfocus={focusPlaybook}
            oninput={(e) => (playbookDraft = e.currentTarget.value)}
            onblur={savePlaybook}
          ></textarea>
        </div>
      </div>
    {/if}

    <!-- A sub-feature of the Overlord (docs/follow-ups.md §4): shown always, so it can be
         found, but inert until the Overlord is on — its own value is kept, not overwritten. -->
    <div class="setting" class:inert={!preferencesStore.overlordEnabled}>
      <div class="setting-copy">
        <label for="overlord-follow-ups">Enable follow-ups</label>
        <p class="setting-hint">
          {#if preferencesStore.overlordEnabled}
            Agents can schedule a prompt back to themselves — at a time, when a service
            comes up or a task finishes, or when a check they wrote passes (it runs only once
            you approve it) — so they pick work up later without you. While this is off,
            agents aren't told the feature exists.
          {:else}
            Lets agents schedule a prompt back to themselves for later. Turn on the Overlord
            first.
          {/if}
        </p>
      </div>
      <button
        id="overlord-follow-ups"
        class="toggle"
        class:active={preferencesStore.followUpsLive}
        disabled={!preferencesStore.overlordEnabled}
        onclick={() => {
          // `disabled` alone doesn't hold: WebKit still runs this for a click dispatched at a
          // disabled button (seen in testing), which flipped the saved value while the switch
          // showed off — the one thing an inert setting must not do.
          if (!preferencesStore.overlordEnabled) return;
          preferencesStore.setFollowUpsEnabled(!preferencesStore.followUpsEnabled);
        }}
        aria-pressed={preferencesStore.followUpsLive}
        aria-label="Toggle follow-ups"
      >
        <span class="toggle-knob"></span>
      </button>
    </div>

    <div class="setting" class:inert={!preferencesStore.followUpsLive}>
      <div class="setting-copy">
        <label for="overlord-follow-ups-resume">Restart the agent for a follow-up</label>
        <p class="setting-hint">
          When a follow-up comes due and its tab's agent has exited, type the agent's own resume
          command at the shell prompt, then deliver. This starts a session, and uses your
          plan, while you're away. Off: the follow-up waits until you start the agent.
        </p>
      </div>
      <button
        id="overlord-follow-ups-resume"
        class="toggle"
        class:active={preferencesStore.followUpsLive && preferencesStore.followUpsResumeAgent}
        disabled={!preferencesStore.followUpsLive}
        onclick={() => {
          // Same as above: a click on a disabled button still lands in WebKit.
          if (!preferencesStore.followUpsLive) return;
          preferencesStore.setFollowUpsResumeAgent(!preferencesStore.followUpsResumeAgent);
        }}
        aria-pressed={preferencesStore.followUpsLive && preferencesStore.followUpsResumeAgent}
        aria-label="Toggle restarting the agent for a follow-up"
      >
        <span class="toggle-knob"></span>
      </button>
    </div>

    <div class="setting" class:inert={!preferencesStore.followUpsLive}>
      <div class="setting-copy">
        <label for="overlord-restart-resume">Resume working agents after a restart</label>
        <p class="setting-hint">
          When maiTerm quits, updates or is redeployed while agents are working, each one is
          told to carry on once maiTerm is back, a few at a time. That includes an agent
          whose turn was over but still had a subagent or a background command running.
        </p>
      </div>
      <button
        id="overlord-restart-resume"
        class="toggle"
        class:active={preferencesStore.restartResumeLive}
        disabled={!preferencesStore.followUpsLive}
        onclick={() => {
          // Same as above: a click on a disabled button still lands in WebKit.
          if (!preferencesStore.followUpsLive) return;
          preferencesStore.setRestartResumeAgents(!preferencesStore.restartResumeAgents);
        }}
        aria-pressed={preferencesStore.restartResumeLive}
        aria-label="Toggle resuming working agents after a restart"
      >
        <span class="toggle-knob"></span>
      </button>
    </div>

    <div class="setting" class:inert={!preferencesStore.restartResumeLive}>
      <div class="setting-copy">
        <label for="overlord-restart-ask">Ask to resume agents on quit</label>
        <p class="setting-hint">
          Quitting from the menu or with the keyboard asks first, when an agent is working.
          Quitting from the Dock, an update and a deploy never ask: they always resume.
        </p>
      </div>
      <button
        id="overlord-restart-ask"
        class="toggle"
        class:active={preferencesStore.restartResumeLive && preferencesStore.restartResumeAsk}
        disabled={!preferencesStore.restartResumeLive}
        onclick={() => {
          // Same as above: a click on a disabled button still lands in WebKit.
          if (!preferencesStore.restartResumeLive) return;
          preferencesStore.setRestartResumeAsk(!preferencesStore.restartResumeAsk);
        }}
        aria-pressed={preferencesStore.restartResumeLive && preferencesStore.restartResumeAsk}
        aria-label="Toggle asking to resume agents on quit"
      >
        <span class="toggle-knob"></span>
      </button>
    </div>

    <div class="setting" class:inert={!preferencesStore.followUpsLive}>
      <div class="setting-copy">
        <label for="overlord-follow-ups-scripts">Run watch scripts without asking</label>
        <p class="setting-hint">
          An agent can wait on a condition by writing a script that maiTerm runs on a schedule.
          It runs later, as you, outside the agent's own permission checks, so each new script
          asks you first. On: they run without asking. Only for agents you already let run
          commands unattended.
        </p>
      </div>
      <button
        id="overlord-follow-ups-scripts"
        class="toggle"
        class:active={preferencesStore.followUpsLive && preferencesStore.followUpsScriptsUnattended}
        disabled={!preferencesStore.followUpsLive}
        onclick={() => {
          // Same as above: a click on a disabled button still lands in WebKit.
          if (!preferencesStore.followUpsLive) return;
          preferencesStore.setFollowUpsScriptsUnattended(!preferencesStore.followUpsScriptsUnattended);
        }}
        aria-pressed={preferencesStore.followUpsLive && preferencesStore.followUpsScriptsUnattended}
        aria-label="Toggle running watch scripts without asking"
      >
        <span class="toggle-knob"></span>
      </button>
    </div>

    <div class="status" class:live={preferencesStore.overlordEnabled}>
      <span class="status-led"></span>
      <span class="status-text">
        {#if !preferencesStore.overlordEnabled}
          Standby — {activeCount} of {rules.length} rules would be active.
        {:else if activeCount === 0}
          Running, but no rules are enabled — nothing will fire.
        {:else}
          Running · {activeCount} of {rules.length} rules evaluated every 5 seconds
          {#if preferencesStore.overlordProposeMode}· proposals only{/if}
        {/if}
      </span>
    </div>
  </div>

  <div class="ov-tickrule rules-rule"></div>

  <div class="rules-bar">
    <span class="ov-label">Ruleset</span>
    <span class="rules-bar-line"></span>
    <button class="ov-btn" onclick={addRule}>+ New rule</button>
    {#if preferencesStore.hiddenDefaultOverlordRules.length > 0}
      <button class="ov-btn" onclick={restoreAllDefaults}>Restore defaults</button>
    {/if}
  </div>

  <!-- ══ Rules ══════════════════════════════════════════════════════════════ -->
  {#each rules as rule, i (rule.id)}
    {@const open = expandedId === rule.id}
    {@const warnings = ruleWarnings(rule)}
    <article class="rule ov-panel ov-in" class:open class:off={!rule.enabled} style:--i={Math.min(i, 8)}>

      <div class="rule-head">
        <button class="pill" class:on={rule.enabled}
                onclick={() => updateRule(rule.id, { enabled: !rule.enabled }, false)}
                aria-pressed={rule.enabled} aria-label="Toggle rule">
          <span class="pill-knob"></span>
        </button>

        <button class="rule-summary" onclick={() => (expandedId = open ? null : rule.id)}>
          <span class="rule-name">
            {rule.name || 'Unnamed'}
            {#if rule.origin === 'proposed'}<span class="ov-chip tag">proposed</span>{/if}
            {#if rule.user_modified}<span class="ov-chip tag">edited</span>{/if}
          </span>
          <span class="rule-sentence">
            When {describeCondition(rule.when)} → {sequenceSummary(rule.sequence)}
            <span class="sep">·</span> {scopeLabel(rule, wsName)}
            <span class="sep">·</span> {fmtSeconds(rule.cooldown)} cooldown
          </span>
        </button>

        <span class="rule-chips">
          <span class="ov-chip ov-chip-tone" style:--tone="var(--ov-live)">{conditionChip(rule.when)}</span>
        </span>

        {#if rule.default_id}
          <Tooltip text={rule.user_modified
            ? "Restore this default's original wording"
            : 'Unchanged from the default — nothing to restore'}>
            <button class="ov-btn rule-reset" disabled={!rule.user_modified}
                    onclick={() => restoreDefault(rule)}>Reset</button>
          </Tooltip>
        {/if}

        {#if confirmDeleteId === rule.id}
          <span class="confirm">
            <span class="ov-label">Delete?</span>
            <button class="ov-btn ov-btn-danger" onclick={() => deleteRule(rule)}>Yes</button>
            <button class="ov-btn" onclick={() => (confirmDeleteId = null)}>No</button>
          </span>
        {:else}
          <Tooltip text="Delete rule">
            <button class="icon-btn" onclick={() => deleteRule(rule)}><Icon name="trash" /></button>
          </Tooltip>
        {/if}
      </div>

      {#if warnings.length}
        <div class="warnings">
          {#each warnings as w (w)}
            <p class="warning"><span class="warning-mark">!</span>{w}</p>
          {/each}
        </div>
      {/if}

      {#if open}
        <div class="rule-body" transition:slide={{ duration: 160 }}>

          <div class="field-grid">
            <label class="field">
              <span class="ov-label">Name</span>
              <input class="ov-input" type="text" value={rule.name}
                     onchange={(e) => updateRule(rule.id, { name: e.currentTarget.value })} />
            </label>
            <label class="field">
              <span class="ov-label">What it's for</span>
              <input class="ov-input" type="text" value={rule.description ?? ''} placeholder="Optional note to your future self"
                     onchange={(e) => updateRule(rule.id, { description: e.currentTarget.value || null })} />
            </label>
          </div>

          <!-- 01 WHEN -->
          <section class="stage">
            <div class="stage-head"><span class="stage-num ov-mono">01</span><span class="ov-label">When</span><span class="stage-rule"></span></div>
            <div class="row">
              <select class="ov-select" value={rule.when.event} onchange={(e) => setConditionEvent(rule, e.currentTarget.value)}>
                {#each CONDITION_EVENTS as c (c.value)}<option value={c.value}>{c.label}</option>{/each}
              </select>
              {#if conditionParam(rule.when) !== null}
                <input class="ov-input ov-num" type="number" min="1" value={conditionParam(rule.when)}
                       onchange={(e) => setConditionParam(rule, Number(e.currentTarget.value))} />
                <span class="unit">{conditionUnit(rule.when)}</span>
              {/if}
              {#if rule.when.event === 'context_pct'}
                <span class="unit">and</span>
                <input class="ov-input ov-tokens" type="number" min="0" step="10000" placeholder="any"
                       aria-label="Minimum tokens"
                       value={rule.when.min_tokens ?? ''}
                       onchange={(e) => setMinTokens(rule, Number(e.currentTarget.value))} />
                <span class="unit">tokens</span>
              {/if}
              <span class="spacer"></span>
              <span class="ov-label">then rest</span>
              <input class="ov-input ov-num" type="number" min="0" value={rule.cooldown}
                     onchange={(e) => updateRule(rule.id, { cooldown: Number(e.currentTarget.value) })} />
              <span class="unit">s per tab</span>
            </div>
            <p class="hint">Read from {conditionSource(rule.when)}.</p>
          </section>

          <!-- 02 DO -->
          <section class="stage">
            <div class="stage-head"><span class="stage-num ov-mono">02</span><span class="ov-label">Then say</span><span class="stage-rule"></span></div>

            <div class="sequence">
              {#each rule.sequence as step, idx (idx)}
                <div class="step">
                  <div class="step-rail"><span class="step-num ov-mono">{idx + 1}</span></div>
                  <div class="step-body">
                    <div class="row">
                      <div class="kinds">
                        <button class="kind" class:on={step.kind === 'process'} onclick={() => updateStep(rule, idx, { kind: 'process' })}>Directive</button>
                        <button class="kind" class:on={step.kind === 'slash'} onclick={() => updateStep(rule, idx, { kind: 'slash' })}>Slash command</button>
                      </div>
                      {#if step.kind === 'slash'}
                        <span class="runtimes">
                          <span class="ov-label">valid for</span>
                          {#each RUNTIMES as rt (rt)}
                            <button class="rt" class:on={(step.runtimes ?? [...RUNTIMES]).includes(rt)}
                                    onclick={() => toggleStepRuntime(rule, idx, rt)}>{rt}</button>
                          {/each}
                        </span>
                      {/if}
                      {#if rule.sequence.length > 1}
                        <Tooltip text="Remove step">
                          <button class="icon-btn step-del" onclick={() => removeStep(rule, idx)}><Icon name="trash" /></button>
                        </Tooltip>
                      {/if}
                    </div>

                    <textarea class="ov-textarea" rows="2" value={step.text}
                              placeholder={step.kind === 'slash' ? '/compact' : 'Typed into the tab exactly as written — write it the way you would.'}
                              onchange={(e) => updateStep(rule, idx, { text: e.currentTarget.value })}></textarea>

                    <div class="row gate-row">
                      <select class="ov-select" value={gateValue(step)} onchange={(e) => setStepGate(rule, idx, e.currentTarget.value)}>
                        {#each GATES as g (g.value)}<option value={g.value}>{g.label}</option>{/each}
                      </select>
                      {#if gateParam(step) !== null}
                        <input class="ov-input ov-num" type="number" min="0" value={gateParam(step)}
                               onchange={(e) => setStepGateParam(rule, idx, Number(e.currentTarget.value))} />
                        <span class="unit">{gateUnit(step)}</span>
                      {/if}
                      {#if step.await}
                        <span class="ov-label">give up after</span>
                        <input class="ov-input ov-num" type="number" min="10" value={step.timeout_seconds ?? 600}
                               onchange={(e) => updateStep(rule, idx, { timeout_seconds: Number(e.currentTarget.value) })} />
                        <span class="unit">s, then</span>
                        <select class="ov-select" value={step.on_timeout ?? 'abort'}
                                onchange={(e) => updateStep(rule, idx, { on_timeout: e.currentTarget.value as OverlordStep['on_timeout'] })}>
                          <option value="abort">stop the whole sequence</option>
                          <option value="continue">carry on regardless</option>
                          <option value="notify_human">notify me</option>
                          <option value="escalate_to_overlord">escalate to Overlord</option>
                        </select>
                      {/if}
                    </div>
                    <p class="hint">Sends, then {describeGate(step.await)}.</p>
                  </div>
                </div>
              {/each}
            </div>
            <button class="ov-btn add-step" onclick={() => addStep(rule)}>+ Add step</button>
          </section>

          <!-- 03 WHERE -->
          <section class="stage">
            <div class="stage-head"><span class="stage-num ov-mono">03</span><span class="ov-label">Where</span><span class="stage-rule"></span></div>
            <div class="scope">
              <button class="scope-chip" class:on={rule.workspaces.length === 0}
                      onclick={() => updateRule(rule.id, { workspaces: [] })}>Everywhere</button>
              {#each allWorkspaces as ws (ws.id)}
                <button class="scope-chip" class:on={rule.workspaces.includes(ws.id)}
                        onclick={() => toggleWorkspace(rule, ws.id)}>{ws.name}</button>
              {/each}
            </div>

            <!-- The override half of scoping. Without this the field was reachable only by
                 asking the agent to propose it — for the human's own escape hatch. -->
            {#if rules.length > 1}
              <div class="row supersede-row">
                <span class="ov-label">Replaces</span>
                <div class="scope">
                  {#each rules.filter((r) => r.id !== rule.id) as other (other.id)}
                    <button class="scope-chip small"
                            class:on={(rule.supersedes ?? []).includes(supersedeKey(other))}
                            onclick={() => toggleSupersedes(rule, other)}>{other.name}</button>
                  {/each}
                </div>
              </div>
              <p class="hint">
                A replaced rule stops running wherever this one applies — that is how a
                workspace rule overrides a global one instead of both firing.
              </p>
            {/if}
          </section>

          <!-- 04 GUARDS -->
          <section class="stage guards">
            <div class="stage-head">
              <span class="stage-num ov-mono">04</span><span class="ov-label">Guards</span>
              <span class="ov-chip sealed">sealed · human only</span>
              <span class="stage-rule"></span>
            </div>
            <p class="hint guards-note">
              Because directives are indistinguishable from you typing, these are the mechanical
              floor that keeps it safe. Overlord can propose changes to anything else in this rule —
              never to these.
            </p>

            <div class="row">
              <span class="ov-label">Inject only while the agent is</span>
              {#each AGENT_STATES as st (st)}
                <button class="scope-chip small" class:on={(rule.guards.agent_state ?? DEFAULT_AGENT_STATES).includes(st)}
                        onclick={() => toggleGuardState(rule, st)}>{st}</button>
              {/each}
            </div>

            <label class="ov-check guard-line">
              <input type="checkbox" checked={rule.guards.require_live_repl}
                     onchange={(e) => updateRule(rule.id, { guards: { ...rule.guards, require_live_repl: e.currentTarget.checked } })} />
              Require a live agent REPL
              <span class="hint inline">otherwise a directive can land in a bash shell</span>
            </label>

            <label class="ov-check guard-line">
              <input type="checkbox" checked={rule.guards.only_if_no_outstanding}
                     onchange={(e) => updateRule(rule.id, { guards: { ...rule.guards, only_if_no_outstanding: e.currentTarget.checked } })} />
              Serialize — one directive per tab at a time
            </label>

            <div class="row">
              <span class="ov-label">Wait for</span>
              <input class="ov-input ov-num" type="number" min="0" value={rule.guards.min_quiet_ms ?? 3000}
                     onchange={(e) => updateRule(rule.id, { guards: { ...rule.guards, min_quiet_ms: Number(e.currentTarget.value) } })} />
              <span class="unit">ms of silence · at most</span>
              <input class="ov-input ov-num" type="number" min="1" value={rule.guards.max_per_hour ?? 1}
                     onchange={(e) => updateRule(rule.id, { guards: { ...rule.guards, max_per_hour: Number(e.currentTarget.value) } })} />
              <span class="unit">fires per hour, per tab</span>
            </div>
          </section>
        </div>
      {/if}
    </article>
  {/each}

  {#if rules.length === 0}
    <div class="empty ov-panel ov-bracket">
      <p class="ov-label">No rules</p>
      <p class="hint">Add one, or restore the defaults to start from the checkpoint, review-after-commit and todo-hygiene set.</p>
    </div>
  {/if}
</div>

<style>
  .ov-rules { padding-bottom: 24px; }

  /* ── Masthead ─────────────────────────────────────────────────────────── */
  .masthead { display: flex; gap: 14px; align-items: flex-start; margin-bottom: 18px; }
  .masthead-mark {
    font-size: 1.6rem;
    line-height: 1.1;
    color: var(--ov-live);
    text-shadow: 0 0 16px color-mix(in srgb, var(--ov-live) 45%, transparent);
  }
  .masthead-copy { flex: 1; }
  .lede {
    color: var(--ov-ink-dim);
    font-size: 0.92rem;
    line-height: 1.65;
    max-width: 74ch;
    margin-top: 7px;
  }
  .lede em { color: var(--ov-ink-mid); font-style: italic; }

  /* ── Settings rows — deliberately the SAME shape as every other preference row
     (label + hint on the left, 40x22 pill on the right). An earlier pass styled these
     as instrument cards with an LED; they read as status readouts and the primary
     on/off control went unnoticed. Affordance beats atmosphere for a switch. ── */
  .settings { display: flex; flex-direction: column; gap: 16px; }

  .setting {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 20px;
  }

  .setting-copy label {
    font-size: 1rem;
    color: var(--fg);
    cursor: default;
  }

  .setting-hint {
    font-size: 0.846rem;
    color: var(--fg-dim);
    line-height: 1.55;
    max-width: 62ch;
    margin: 3px 0 0;
  }

  .toggle {
    position: relative;
    width: 40px;
    height: 22px;
    background: var(--bg-light);
    border-radius: 11px;
    border: none;
    cursor: pointer;
    flex-shrink: 0;
    margin-top: 1px;
    transition: background-color 0.2s;
  }
  .toggle.active { background: var(--accent); }

  .toggle-knob {
    position: absolute;
    top: 2px;
    left: 2px;
    width: 18px;
    height: 18px;
    background: white;
    border-radius: 50%;
    transition: transform 0.2s;
  }
  .toggle.active .toggle-knob { transform: translateX(18px); }
  .toggle:disabled { cursor: not-allowed; }

  /* A setting that depends on another one being on. Dimmed rather than hidden, so it can be
     found; the switch shows the effective state (off) while it can't take effect. */
  .setting.inert { opacity: 0.5; }

  .setting.playbook .setting-copy { flex: 1; min-width: 0; }
  .playbook-text { width: 100%; margin-top: 8px; box-sizing: border-box; resize: vertical; }

  /* Live status line — a readout, and clearly only a readout. */
  .status {
    display: flex;
    align-items: center;
    gap: 9px;
    padding: 8px 11px;
    border: 1px solid var(--ov-hair);
    border-radius: var(--ov-radius);
    background: color-mix(in srgb, var(--bg-dark) 45%, transparent);
  }
  .status-led {
    width: 8px; height: 8px;
    border-radius: 50%;
    background: var(--ov-ink-dim);
    flex-shrink: 0;
    transition: background 0.2s ease, box-shadow 0.2s ease;
  }
  .status.live .status-led {
    background: var(--ov-ok);
    box-shadow: 0 0 9px color-mix(in srgb, var(--ov-ok) 70%, transparent);
  }
  .status-text { font-size: 0.846rem; color: var(--ov-ink-mid); }

  .rules-rule { margin: 20px 0 14px; }

  .rules-bar { display: flex; align-items: center; gap: 12px; margin-bottom: 12px; }
  .rules-bar-line { flex: 1; height: 1px; background: var(--ov-hair); }

  /* ── Rule card ────────────────────────────────────────────────────────── */
  .rule { margin-bottom: 8px; transition: border-color 0.16s ease, opacity 0.16s ease; }
  .rule.off { opacity: 0.62; }
  .rule.open { border-color: color-mix(in srgb, var(--ov-live) 45%, transparent); }
  .rule:hover { border-color: color-mix(in srgb, var(--ov-live) 30%, var(--ov-hair)); }

  .rule-head { display: flex; align-items: center; gap: 11px; padding: 10px 12px; }

  .pill {
    position: relative;
    width: 32px; height: 17px;
    border-radius: 9px;
    background: var(--ov-hair-strong);
    flex-shrink: 0;
    transition: background 0.18s ease;
  }
  .pill.on { background: color-mix(in srgb, var(--ov-ok) 75%, transparent); }
  .pill-knob {
    position: absolute;
    top: 2px; left: 2px;
    width: 13px; height: 13px;
    border-radius: 50%;
    background: var(--bg-dark);
    transition: transform 0.18s cubic-bezier(0.3, 0.8, 0.3, 1);
  }
  .pill.on .pill-knob { transform: translateX(15px); }

  .rule-summary { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 4px; text-align: left; }
  .rule-name {
    display: flex;
    align-items: center;
    gap: 7px;
    font-family: var(--ov-face);
    font-size: 1rem;
    font-weight: 600;
    color: var(--ov-ink);
  }
  .rule-summary:hover .rule-name { color: var(--ov-live); }
  .tag { height: 15px; font-size: 0.65rem; }

  .rule-sentence {
    font-size: 0.85rem;
    color: var(--ov-ink-dim);
    line-height: 1.45;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sep { opacity: 0.45; margin: 0 3px; }

  .rule-chips { display: flex; gap: 5px; flex-shrink: 0; }
  .rule-head :global(.tooltip-wrapper) { flex-shrink: 0; }
  .rule-reset { flex-shrink: 0; }
  .confirm { display: flex; align-items: center; gap: 6px; flex-shrink: 0; }

  .icon-btn {
    color: var(--ov-ink-dim);
    padding: 3px;
    border-radius: 2px;
    flex-shrink: 0;
    transition: color 0.14s ease;
  }
  .icon-btn:hover { color: var(--ov-critical); }

  /* ── Warnings ─────────────────────────────────────────────────────────── */
  .warnings { padding: 0 12px 10px 55px; display: flex; flex-direction: column; gap: 5px; }
  .warning {
    display: flex;
    align-items: baseline;
    gap: 8px;
    font-size: 0.84rem;
    line-height: 1.5;
    color: color-mix(in srgb, var(--ov-warn) 80%, var(--fg));
  }
  .warning-mark {
    font-family: var(--ov-mono);
    font-weight: 700;
    color: var(--ov-warn);
    flex-shrink: 0;
  }

  /* ── Body ─────────────────────────────────────────────────────────────── */
  .rule-body { padding: 4px 12px 14px 55px; border-top: 1px solid var(--ov-hair); }

  .field-grid { display: grid; grid-template-columns: 1fr 1.6fr; gap: 10px; margin: 12px 0 4px; }
  .field { display: flex; flex-direction: column; gap: 5px; }

  .stage { margin-top: 18px; }
  .stage-head { display: flex; align-items: center; gap: 9px; margin-bottom: 9px; }
  .stage-num {
    font-size: 0.72rem;
    color: var(--ov-live);
    opacity: 0.8;
  }
  .stage-rule { flex: 1; height: 1px; background: var(--ov-hair); }

  .row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; margin: 7px 0; }
  .supersede-row { align-items: flex-start; margin-top: 12px; }
  .supersede-row .ov-label { padding-top: 4px; }
  .spacer { flex: 1; min-width: 8px; }
  .unit { font-size: 0.82rem; color: var(--ov-ink-dim); }

  .hint { font-size: 0.79rem; color: var(--ov-ink-dim); line-height: 1.5; }
  .hint.inline { margin-left: 4px; opacity: 0.8; }

  /* ── Sequence ─────────────────────────────────────────────────────────── */
  .sequence { display: flex; flex-direction: column; }

  .step { display: flex; gap: 11px; }
  .step-rail {
    position: relative;
    width: 20px;
    flex-shrink: 0;
    display: flex;
    justify-content: center;
  }
  /* Connector line running down the sequence rail. */
  .step-rail::before {
    content: '';
    position: absolute;
    top: 22px; bottom: -2px;
    width: 1px;
    background: var(--ov-hair);
  }
  .step:last-child .step-rail::before { display: none; }
  .step-num {
    width: 20px; height: 20px;
    border-radius: 50%;
    border: 1px solid var(--ov-hair-strong);
    background: var(--bg-dark);
    color: var(--ov-ink-dim);
    font-size: 0.7rem;
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1;
  }
  .step-body { flex: 1; min-width: 0; padding-bottom: 14px; }

  .kinds { display: flex; border: 1px solid var(--ov-hair); border-radius: 2px; overflow: hidden; }
  .kind {
    font-family: var(--ov-face);
    font-size: 0.76rem;
    font-weight: 600;
    letter-spacing: 0.05em;
    text-transform: uppercase;
    padding: 4px 11px;
    color: var(--ov-ink-dim);
    transition: color 0.14s ease, background 0.14s ease;
  }
  .kind:hover { color: var(--ov-ink); }
  .kind.on { color: var(--ov-ink); background: color-mix(in srgb, var(--ov-live) 20%, transparent); }

  .runtimes { display: flex; align-items: center; gap: 5px; }
  .rt {
    font-family: var(--ov-mono);
    font-size: 0.74rem;
    padding: 2px 7px;
    border-radius: 2px;
    border: 1px solid var(--ov-hair);
    color: var(--ov-ink-dim);
    transition: all 0.14s ease;
  }
  .rt.on { color: var(--ov-live); border-color: color-mix(in srgb, var(--ov-live) 50%, transparent); }

  /* Placement moves to the tooltip wrapper, which is the flex item once it wraps. */
  .step-body .row :global(.tooltip-wrapper) { margin-left: auto; }
  .step-del { margin-left: auto; }
  .gate-row { margin-top: 6px; }
  .add-step { margin-left: 31px; }

  /* ── Scope chips ──────────────────────────────────────────────────────── */
  .scope { display: flex; flex-wrap: wrap; gap: 6px; }
  .scope-chip {
    font-family: var(--ov-face);
    font-size: 0.8rem;
    font-weight: 500;
    padding: 4px 11px;
    border-radius: 2px;
    border: 1px solid var(--ov-hair);
    color: var(--ov-ink-dim);
    transition: all 0.14s ease;
  }
  .scope-chip:hover { color: var(--ov-ink); border-color: var(--ov-hair-strong); }
  .scope-chip.on {
    color: var(--ov-live);
    border-color: color-mix(in srgb, var(--ov-live) 55%, transparent);
    background: color-mix(in srgb, var(--ov-live) 12%, transparent);
  }
  .scope-chip.small { padding: 3px 9px; font-size: 0.76rem; text-transform: uppercase; letter-spacing: 0.06em; }

  /* ── Guards: visibly sealed ───────────────────────────────────────────── */
  .guards {
    border: 1px solid color-mix(in srgb, var(--ov-warn) 22%, var(--ov-hair));
    border-radius: var(--ov-radius);
    padding: 12px 14px 14px;
    background:
      repeating-linear-gradient(135deg,
        color-mix(in srgb, var(--ov-warn) 4%, transparent) 0 6px,
        transparent 6px 12px);
  }
  .sealed {
    border-color: color-mix(in srgb, var(--ov-warn) 45%, transparent);
    color: color-mix(in srgb, var(--ov-warn) 85%, var(--fg));
    background: color-mix(in srgb, var(--ov-warn) 10%, transparent);
  }
  .guards-note { max-width: 76ch; margin-bottom: 6px; }
  .guard-line { margin: 7px 0; }

  /* ── Empty ────────────────────────────────────────────────────────────── */
  .empty { padding: 26px; text-align: center; }
  .empty .hint { margin-top: 6px; }
</style>
