<script lang="ts">
  /** Preferences → Agent Defaults (docs/agent-defaults.md).
   *
   *  The values each agent's new sessions start with, written into that agent's OWN settings
   *  file. Rust (`agent_defaults`) owns all of it: this pane draws what is on disk and asks for
   *  one change at a time. "Agent's default" means the key is absent. Every answer is the
   *  file's state after the write, so the pane never shows what it only hoped happened.
   *
   *  maiTerm changes only the settings the human ticked (§2.1): a ticked one is set here and on
   *  every bridged SSH host to the RECORDED value, removals included; an unticked one is never
   *  changed anywhere, so its control is read-only. The section switch turns all of it off.
   *
   *  Text values (days, a Codex model) are committed on Enter or leaving the field, never per
   *  keystroke: typing "500" must not save "5" on the way, and a 5-day retention sweeps the
   *  transcripts on the next Claude start. */
  import { onMount } from 'svelte';
  import PrefRow from '$lib/components/preferences/PrefRow.svelte';
  import PrefSection from '$lib/components/preferences/PrefSection.svelte';
  import PrefSwitch from '$lib/components/preferences/PrefSwitch.svelte';
  import RichText from '$lib/components/preferences/RichText.svelte';
  import { setting } from '$lib/preferences/catalog';
  import { prefsNav } from '$lib/preferences/nav.svelte';
  import * as commands from '$lib/tauri/commands';
  import type { AgentDefaultsRuntime, AgentDefaultsStatus } from '$lib/tauri/commands';

  type Option = { value: string; label: string };

  /** The select value for "absent". Never a real value: Antigravity's agent mode has "" as one. */
  const ABSENT = '\u0000absent';

  const CLAUDE_ADVISORS: Option[] = [
    { value: 'fable', label: 'Fable' },
    { value: 'opus', label: 'Opus' },
    { value: 'sonnet', label: 'Sonnet' },
  ];
  const CLAUDE_MODELS: Option[] = [
    { value: 'opus', label: 'Opus' },
    { value: 'sonnet', label: 'Sonnet' },
    { value: 'fable', label: 'Fable' },
    { value: 'haiku', label: 'Haiku' },
  ];
  const CLAUDE_EFFORTS: Option[] = ['low', 'medium', 'high', 'xhigh'].map((v) => ({ value: v, label: v }));
  /** Claude's `autoCompactWindow`, in tokens. Absent, Claude Code 2.1.335+ compacts a 1M model
   *  near 400k; maiTerm sets the whole window once where nothing is set (agent_defaults.rs). */
  const CLAUDE_COMPACT_WINDOWS: Option[] = [
    { value: '1000000', label: 'Whole window (1M)' },
    { value: '800000', label: '800k' },
    { value: '600000', label: '600k' },
    { value: '400000', label: '400k' },
    { value: '200000', label: '200k' },
  ];
  const CODEX_EFFORTS: Option[] = ['minimal', 'low', 'medium', 'high', 'xhigh', 'max'].map((v) => ({ value: v, label: v }));
  const CODEX_REVIEWERS: Option[] = [
    { value: 'user', label: 'You (user)' },
    { value: 'auto_review', label: 'Automatic review (auto_review)' },
  ];
  const CODEX_SCREENS: Option[] = [
    { value: 'false', label: 'Scrollback' },
    { value: 'true', label: 'Fullscreen' },
  ];
  const AGY_MODES: Option[] = [
    { value: '', label: 'Default' },
    { value: 'accept-edits', label: 'Accept edits' },
    { value: 'plan', label: 'Plan' },
    { value: 'auto', label: 'Auto' },
  ];
  const AGY_THINKING: Option[] = [
    { value: 'true', label: 'Shown' },
    { value: 'false', label: 'Hidden' },
  ];
  const AGY_QUEUED: Option[] = [
    { value: 'queue', label: 'Queue until the turn ends' },
    { value: 'send-immediately', label: 'Send immediately' },
  ];

  let status = $state<AgentDefaultsStatus | null>(null);
  let busy = $state<string | null>(null);
  /** One message at a time, on the part it is about. */
  let feedback = $state<{ runtime: AgentDefaultsRuntime | null; text: string } | null>(null);
  /** Parts the human opened or closed; one whose agent isn't installed starts closed. */
  let opened = $state<Record<AgentDefaultsRuntime, boolean | null>>({ claude: null, codex: null, agy: null });

  // Search can lead to a setting of an agent that isn't installed here, whose part is closed.
  $effect(() => {
    const part = prefsNav.wanted?.match(/^ad-(claude|codex|agy)-/)?.[1];
    if (part) opened[part as AgentDefaultsRuntime] = true;
  });

  async function load() {
    try {
      status = await commands.agentDefaultsStatus();
      feedback = null;
    } catch (e) {
      feedback = { runtime: null, text: String(e) };
    }
  }

  onMount(() => {
    void load();
  });

  function isOpen(rt: AgentDefaultsRuntime, installed: boolean): boolean {
    return opened[rt] ?? installed;
  }

  /** `el`/`was`: the control and what it showed before, put back when the write is refused, so
   *  a control never shows a value the file doesn't hold. */
  async function change(runtime: AgentDefaultsRuntime, key: string, value: string | null, el: HTMLInputElement | HTMLSelectElement, was: string) {
    if (busy) {
      el.value = was;
      return;
    }
    busy = `${runtime}:${key}`;
    feedback = null;
    try {
      status = await commands.agentDefaultsSet(runtime, key, value);
    } catch (e) {
      el.value = was;
      feedback = { runtime, text: String(e) };
      await load().catch(() => {});
      // load() clears feedback on success; keep the refusal visible.
      feedback = { runtime, text: String(e) };
    } finally {
      busy = null;
    }
  }

  function managedId(runtime: AgentDefaultsRuntime, key: string): string {
    return `${runtime}.${key}`;
  }

  function isManaged(runtime: AgentDefaultsRuntime, key: string): boolean {
    return !!status && managedId(runtime, key) in status.managed;
  }

  /** The control can't change anything: unticked, the section off, the file unreadable, or a
   *  write in flight. */
  function locked(runtime: AgentDefaultsRuntime, key: string, error: string | null): boolean {
    return !status?.enabled || !isManaged(runtime, key) || !!error || busy !== null;
  }

  /** The value hosts are given, when this machine's file no longer holds it (changed with the
   *  agent's own /config, say). Hosts keep getting the recorded one: `{ recorded }`, null for
   *  no difference. */
  function drift(runtime: AgentDefaultsRuntime, key: string, local: string | null): { recorded: string | null } | null {
    if (!status || !isManaged(runtime, key)) return null;
    const recorded = status.managed[managedId(runtime, key)] ?? null;
    return recorded === local ? null : { recorded };
  }

  /** Tick or untick; also "give hosts this machine's value" (ticking again re-records it). */
  async function manage(runtime: AgentDefaultsRuntime, key: string, on: boolean, el: HTMLInputElement | null) {
    if (busy) {
      if (el) el.checked = !on;
      return;
    }
    busy = `${runtime}:${key}`;
    feedback = null;
    try {
      status = await commands.agentDefaultsManage(runtime, key, on);
    } catch (e) {
      if (el) el.checked = !on;
      feedback = { runtime, text: String(e) };
    } finally {
      busy = null;
    }
  }

  /** Write the advisor again: its switch goes with it. A select can't re-pick the value it
   *  already shows, so the "not running" warning offers this instead — only when the value
   *  hosts are given is this one already (it re-records it) and one maiTerm offers. */
  async function setSwitch(advisor: string | null) {
    if (busy || advisor === null) return;
    busy = 'claude:advisor';
    feedback = null;
    try {
      status = await commands.agentDefaultsSet('claude', 'advisor', advisor);
    } catch (e) {
      feedback = { runtime: 'claude', text: String(e) };
    } finally {
      busy = null;
    }
  }

  async function enable(on: boolean) {
    if (busy) return;
    busy = 'enable';
    feedback = null;
    try {
      status = await commands.agentDefaultsEnable(on);
    } catch (e) {
      feedback = { runtime: null, text: String(e) };
    } finally {
      busy = null;
    }
  }

  /** The options, plus the on-disk value when it isn't one of them: a value set by hand or
   *  by a newer CLI is shown as it is, never as a blank that could be saved over. */
  function withCurrent(options: Option[], current: string | null): Option[] {
    if (current === null || options.some((o) => o.value === current)) return options;
    return [...options, { value: current, label: `${current} (set elsewhere)` }];
  }

  function onSelect(runtime: AgentDefaultsRuntime, key: string, current: string | null, e: Event) {
    const el = e.currentTarget as HTMLSelectElement;
    const v = el.value;
    void change(runtime, key, v === ABSENT ? null : v, el, current ?? ABSENT);
  }

  /** Commit a text field: empty is "the agent's default"; unchanged writes nothing. */
  function commitText(runtime: AgentDefaultsRuntime, key: string, current: string | null, input: HTMLInputElement) {
    const v = input.value.trim();
    if ((v === '' ? null : v) === current) {
      input.value = current ?? '';
      return;
    }
    void change(runtime, key, v === '' ? null : v, input, current ?? '');
  }

  function textKeys(e: KeyboardEvent, current: string | null) {
    const input = e.currentTarget as HTMLInputElement;
    if (e.key === 'Enter') input.blur();
    if (e.key === 'Escape') {
      input.value = current ?? '';
      input.blur();
    }
  }

  /** The file's effort rows, plus one for a setting still recorded for a model whose entry
   *  is gone here (an older build's model list), so it can be unticked. */
  function effortRows(rows: AgentDefaultsStatus['claude']['effort']): AgentDefaultsStatus['claude']['effort'] {
    const extra = Object.keys(status?.managed ?? {})
      .filter((k) => k.startsWith('claude.effort:'))
      .map((k) => k.slice('claude.effort:'.length))
      .filter((id) => !rows.some((r) => r.model_id === id))
      .map((id) => ({ model_id: id, label: null, level: null }));
    return [...rows, ...extra];
  }

  const advisorStuck = $derived(
    !!status?.claude.advisor && status.claude.flags_off && !status.claude.advisor_switch,
  );
</script>

{#snippet choice(runtime: AgentDefaultsRuntime, key: string, current: string | null, options: Option[], disabled: boolean, label: string)}
  <select
    aria-label={label}
    value={current ?? ABSENT}
    disabled={disabled || busy !== null}
    onchange={(e) => onSelect(runtime, key, current, e)}
  >
    <option value={ABSENT}>Agent's default</option>
    {#each withCurrent(options, current) as o (o.value)}
      <option value={o.value}>{o.label}</option>
    {/each}
  </select>
{/snippet}

{#snippet tick(runtime: AgentDefaultsRuntime, key: string, label: string, error: string | null)}
  <input
    class="tick"
    type="checkbox"
    aria-label={`maiTerm sets ${label} here and on SSH hosts`}
    checked={isManaged(runtime, key)}
    disabled={!status?.enabled || !!error || busy !== null}
    onchange={(e) => manage(runtime, key, e.currentTarget.checked, e.currentTarget)}
  />
{/snippet}

{#snippet drifted(runtime: AgentDefaultsRuntime, key: string, local: string | null, error: string | null)}
  {@const d = drift(runtime, key, local)}
  {#if d && !error}
    <p class="warn">
      This machine's file now has {local ?? "the agent's default"}, changed outside maiTerm. SSH
      hosts are still given {d.recorded ?? "the agent's default"}. Pick a value to set both, or
      <button class="link" disabled={busy !== null} onclick={() => manage(runtime, key, true, null)}>give hosts this machine's</button>.
    </p>
  {/if}
{/snippet}

{#snippet header(runtime: AgentDefaultsRuntime, file: string, installed: boolean)}
  <div class="file">
    <code class="selectable">{file}</code>
    {#if !installed}
      <span>Not installed here.</span>
      <button
        class="link"
        onclick={() => (opened[runtime] = !isOpen(runtime, installed))}
        aria-expanded={isOpen(runtime, installed)}
      >{isOpen(runtime, installed) ? 'Hide its settings' : 'Show its settings'}</button>
    {/if}
  </div>
{/snippet}

{#snippet message(runtime: AgentDefaultsRuntime, error: string | null)}
  {#if error}
    <p class="error">{error}</p>
  {/if}
  {#if feedback && feedback.runtime === runtime}
    <p class="error">{feedback.text}</p>
  {/if}
{/snippet}

<PrefSection heading="How it works">
  {#if status}
    <PrefRow id="ad-enabled" hint={status.enabled ? undefined : 'Off: maiTerm sets none of them, here or on a host. Your ticks are kept.'}>
      <PrefSwitch
        id="ad-enabled"
        on={status.enabled}
        disabled={busy !== null || !!status.managed_error}
        label="maiTerm sets the ticked settings"
        onchange={(v) => enable(v)}
      />
    </PrefRow>
    {#if status.managed_error}
      <p class="error">{status.managed_error}. maiTerm changes nothing until it reads.</p>
    {/if}
  {/if}
  <p class="hint">
    The values each agent's new sessions start with, written into that agent's own settings file, so
    they hold in every terminal. <strong>Tick</strong> the ones maiTerm should set: it sets them here
    and on every SSH host a tab bridges to, straight away and each time one connects. It never
    changes an unticked one.
  </p>
  <p class="hint">
    "Agent's default" leaves a setting out, everywhere if it's ticked. Changes apply to new sessions,
    and a session's own <code>/model</code>, <code>/effort</code> or launch flag still wins there.
    What you change with the agent's own <code>/config</code> shows here.
  </p>
  {#if feedback && feedback.runtime === null}
    <p class="error">{feedback.text}</p>
  {/if}
  {#if !status}<p class="hint">Reading…</p>{/if}
</PrefSection>

{#if status}
    {@const c = status.claude}
    <PrefSection heading="Claude Code">
      {@render header('claude', '~/.claude/settings.json', c.installed)}
      {#if isOpen('claude', c.installed)}
        <div class="rows">
          {@render message('claude', c.error)}

          <div class="row" data-setting="ad-claude-advisor">
            {@render tick('claude', 'advisor', 'the Claude advisor', c.error)}
            <div class="text">
              <span class="label">{setting('ad-claude-advisor').label}</span>
              <p class="hint"><RichText text={setting('ad-claude-advisor').hint ?? ''} /></p>
              {#if advisorStuck}
                <p class="warn">
                  Not running: telemetry is off in Claude's settings, and the advisor then needs
                  a switch that isn't set.
                  {#if status?.enabled && isManaged('claude', 'advisor') && !c.error && !drift('claude', 'advisor', c.advisor) && CLAUDE_ADVISORS.some((o) => o.value === c.advisor)}
                    <button class="link" disabled={busy !== null} onclick={() => setSwitch(c.advisor)}>Set it</button>.
                  {:else if isManaged('claude', 'advisor')}
                    Pick an advisor here (with the section on) and maiTerm sets the switch with it.
                  {:else}
                    Tick the advisor (with the section on) and maiTerm sets it with the advisor.
                  {/if}
                </p>
              {/if}
              {@render drifted('claude', 'advisor', c.advisor, c.error)}
            </div>
            {@render choice('claude', 'advisor', c.advisor, CLAUDE_ADVISORS, locked('claude', 'advisor', c.error), 'Claude advisor')}
          </div>

          <div class="row" data-setting="ad-claude-model">
            {@render tick('claude', 'model', "Claude's default model", c.error)}
            <div class="text">
              <span class="label">{setting('ad-claude-model').label}</span>
              {@render drifted('claude', 'model', c.model, c.error)}
            </div>
            {@render choice('claude', 'model', c.model, CLAUDE_MODELS, locked('claude', 'model', c.error), 'Claude default model')}
          </div>

          <div class="row column" data-setting="ad-claude-effort">
            <div class="text">
              <span class="label">{setting('ad-claude-effort').label}</span>
              <p class="hint"><RichText text={setting('ad-claude-effort').hint ?? ''} /></p>
            </div>
            <div class="effort">
              {#each effortRows(c.effort) as row (row.model_id)}
                <div class="effort-row">
                  {#if row.label || isManaged('claude', `effort:${row.model_id}`)}
                    <!-- An entry recorded for a model this build no longer offers can still be unticked. -->
                    {@render tick('claude', `effort:${row.model_id}`, `${row.label ?? row.model_id} effort`, c.error)}
                  {:else}
                    <span class="tick-space"></span>
                  {/if}
                  <span class="effort-model">{row.label ?? row.model_id}</span>
                  {#if row.label}
                    {@render choice('claude', `effort:${row.model_id}`, row.level, CLAUDE_EFFORTS, locked('claude', `effort:${row.model_id}`, c.error), `${row.label} effort`)}
                  {:else}
                    <span class="readonly">{row.level}</span>
                  {/if}
                </div>
                {#if row.label}
                  {@render drifted('claude', `effort:${row.model_id}`, row.level, c.error)}
                {/if}
              {/each}
            </div>
          </div>

          <div class="row" data-setting="ad-claude-compact">
            {@render tick('claude', 'compact_window', 'when Claude compacts on its own', c.error)}
            <div class="text">
              <span class="label">{setting('ad-claude-compact').label}</span>
              <p class="hint"><RichText text={setting('ad-claude-compact').hint ?? ''} /></p>
              {#if c.compact_overrides.length > 0}
                <p class="hint">
                  Set per model with <code>/autocompact</code>, which wins for that model:
                  {c.compact_overrides.map((o) => `${o.model_id} ${o.value}`).join(', ')}.
                </p>
              {/if}
              {@render drifted('claude', 'compact_window', c.compact_window, c.error)}
            </div>
            {@render choice('claude', 'compact_window', c.compact_window, CLAUDE_COMPACT_WINDOWS, locked('claude', 'compact_window', c.error), 'Claude compaction window')}
          </div>

          <div class="row" data-setting="ad-claude-retention">
            {@render tick('claude', 'retention', 'how long Claude keeps transcripts', c.error)}
            <div class="text">
              <span class="label">{setting('ad-claude-retention').label}</span>
              <p class="hint"><RichText text={setting('ad-claude-retention').hint ?? ''} /></p>
              {@render drifted('claude', 'retention', c.retention_days, c.error)}
            </div>
            <input
              class="days"
              type="text"
              inputmode="numeric"
              aria-label="Days Claude keeps transcripts"
              placeholder="30"
              value={c.retention_days ?? ''}
              disabled={locked('claude', 'retention', c.error)}
              onkeydown={(e) => textKeys(e, c.retention_days)}
              onblur={(e) => commitText('claude', 'retention', c.retention_days, e.currentTarget)}
            />
          </div>
        </div>
      {/if}
    </PrefSection>

    {@const x = status.codex}
    <PrefSection heading="Codex">
      {@render header('codex', '${CODEX_HOME:-~/.codex}/config.toml', x.installed)}
      {#if isOpen('codex', x.installed)}
        <div class="rows">
          {@render message('codex', x.error)}
          <div class="row" data-setting="ad-codex-model">
            {@render tick('codex', 'model', "Codex's default model", x.error)}
            <div class="text">
              <span class="label">{setting('ad-codex-model').label}</span>
              <p class="hint"><RichText text={setting('ad-codex-model').hint ?? ''} /></p>
              {@render drifted('codex', 'model', x.model, x.error)}
            </div>
            <input
              class="model"
              type="text"
              spellcheck="false"
              aria-label="Codex default model"
              placeholder="Codex's default"
              value={x.model ?? ''}
              disabled={locked('codex', 'model', x.error)}
              onkeydown={(e) => textKeys(e, x.model)}
              onblur={(e) => commitText('codex', 'model', x.model, e.currentTarget)}
            />
          </div>
          <div class="row" data-setting="ad-codex-effort">
            {@render tick('codex', 'effort', "Codex's reasoning effort", x.error)}
            <div class="text">
              <span class="label">{setting('ad-codex-effort').label}</span>
              {@render drifted('codex', 'effort', x.effort, x.error)}
            </div>
            {@render choice('codex', 'effort', x.effort, CODEX_EFFORTS, locked('codex', 'effort', x.error), 'Codex reasoning effort')}
          </div>
          <div class="row" data-setting="ad-codex-reviewer">
            {@render tick('codex', 'reviewer', "Codex's approvals reviewer", x.error)}
            <div class="text">
              <span class="label">{setting('ad-codex-reviewer').label}</span>
              <p class="hint"><RichText text={setting('ad-codex-reviewer').hint ?? ''} /></p>
              {@render drifted('codex', 'reviewer', x.reviewer, x.error)}
            </div>
            {@render choice('codex', 'reviewer', x.reviewer, CODEX_REVIEWERS, locked('codex', 'reviewer', x.error), 'Codex approvals reviewer')}
          </div>
          <div class="row" data-setting="ad-codex-screen">
            {@render tick('codex', 'fullscreen', "Codex's screen", x.error)}
            <div class="text">
              <span class="label">{setting('ad-codex-screen').label}</span>
              <p class="hint"><RichText text={setting('ad-codex-screen').hint ?? ''} /></p>
              {@render drifted('codex', 'fullscreen', x.fullscreen, x.error)}
            </div>
            {@render choice('codex', 'fullscreen', x.fullscreen, CODEX_SCREENS, locked('codex', 'fullscreen', x.error), 'Codex screen')}
          </div>
        </div>
      {/if}
    </PrefSection>

    {@const g = status.agy}
    <PrefSection heading="Antigravity">
      {@render header('agy', '~/.gemini/antigravity-cli/settings.json', g.installed)}
      {#if isOpen('agy', g.installed)}
        <div class="rows">
          {@render message('agy', g.error)}
          <div class="row" data-setting="ad-agy-mode">
            {@render tick('agy', 'agent_mode', "Antigravity's agent mode", g.error)}
            <div class="text">
              <span class="label">{setting('ad-agy-mode').label}</span>
              <p class="hint"><RichText text={setting('ad-agy-mode').hint ?? ''} /></p>
              {@render drifted('agy', 'agent_mode', g.agent_mode, g.error)}
            </div>
            {@render choice('agy', 'agent_mode', g.agent_mode, AGY_MODES, locked('agy', 'agent_mode', g.error), 'Antigravity agent mode')}
          </div>
          <div class="row" data-setting="ad-agy-thinking">
            {@render tick('agy', 'show_thinking', "Antigravity's thinking display", g.error)}
            <div class="text">
              <span class="label">{setting('ad-agy-thinking').label}</span>
              {@render drifted('agy', 'show_thinking', g.show_thinking, g.error)}
            </div>
            {@render choice('agy', 'show_thinking', g.show_thinking, AGY_THINKING, locked('agy', 'show_thinking', g.error), 'Antigravity thinking display')}
          </div>
          <div class="row" data-setting="ad-agy-queued">
            {@render tick('agy', 'queued_messages', "Antigravity's queued messages", g.error)}
            <div class="text">
              <span class="label">{setting('ad-agy-queued').label}</span>
              {@render drifted('agy', 'queued_messages', g.queued_messages, g.error)}
            </div>
            {@render choice('agy', 'queued_messages', g.queued_messages, AGY_QUEUED, locked('agy', 'queued_messages', g.error), 'Antigravity queued messages')}
          </div>
          <p class="hint">Antigravity's model and effort aren't kept in its settings file, so they aren't offered here.</p>
        </div>
      {/if}
    </PrefSection>
{/if}

<style>


  .hint {
    color: var(--fg-dim);
    font-size: 0.923rem;
    line-height: 1.5;
    margin: 0;
    overflow-wrap: anywhere;
  }

  .error,
  .warn {
    font-size: 0.923rem;
    line-height: 1.5;
    margin: 0;
    overflow-wrap: anywhere;
  }

  .error {
    color: var(--red, #f7768e);
  }

  .warn {
    color: var(--yellow, #e0af68);
  }








  .file {
    color: var(--fg-dim);
    display: flex;
    flex-wrap: wrap;
    font-size: 0.923rem;
    gap: 2px 10px;
  }

  .rows {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }

  .row {
    align-items: flex-start;
    display: flex;
    gap: 16px;
    justify-content: space-between;
  }

  .row.column {
    flex-direction: column;
    gap: 8px;
  }

  .text {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }

  .label {
    color: var(--fg);
    font-size: 1rem;
  }

  select,
  input {
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    color: var(--fg);
    flex: none;
    font-size: 1rem;
    padding: 5px 8px;
  }

  select {
    cursor: pointer;
    min-width: 150px;
  }

  select:hover:not(:disabled),
  input:focus {
    border-color: var(--accent);
    outline: none;
  }

  select:disabled,
  input:disabled {
    opacity: 0.6;
  }

  input.days {
    width: 80px;
  }

  input.model {
    width: 180px;
  }

  .effort {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-left: 12px;
  }

  .effort-row {
    align-items: center;
    display: flex;
    gap: 12px;
  }

  .effort-row .effort-model {
    flex: 1;
  }

  .effort-model {
    color: var(--fg);
    font-size: 0.923rem;
    overflow-wrap: anywhere;
  }

  .tick {
    accent-color: var(--accent);
    cursor: pointer;
    flex: none;
    margin: 3px 0 0;
  }

  .tick:disabled {
    cursor: default;
  }

  .tick-space {
    flex: none;
    width: 13px;
  }



  .link {
    background: none;
    border: none;
    color: var(--accent);
    cursor: pointer;
    font: inherit;
    padding: 0;
    text-decoration: underline;
  }

  .link:disabled {
    cursor: default;
    opacity: 0.6;
  }

  .readonly {
    color: var(--fg-dim);
    font-size: 0.923rem;
  }

  code {
    font-size: 0.92em;
    overflow-wrap: anywhere;
  }
</style>
