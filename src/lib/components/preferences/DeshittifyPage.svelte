<script lang="ts">
  /** Deshittification. Each rule owns state outside maiTerm's preferences (~/.claude/settings.json,
   *  the global git config), so the backend's on-disk reading IS the switch's position: nothing
   *  here is saved as a preference. */
  import { deshittifySetRule, deshittifySetRules, deshittifyStatus } from '$lib/tauri/commands';
  import type { DeshittifyStatus } from '$lib/tauri/commands';
  import { ruleSettingId } from '$lib/preferences/catalog';
  import { DESHITTIFY_GROUPS, type DeshittifyGroup } from '$lib/preferences/deshittify';
  import PrefSection from './PrefSection.svelte';
  import PrefSwitch from './PrefSwitch.svelte';
  import RichText from './RichText.svelte';

  let rules = $state<Record<string, { applied: boolean; blocked: boolean; detail?: string }>>({});
  let loaded = $state(false);
  let busy = $state(false);
  let errors = $state<string[]>([]);

  function absorb(status: DeshittifyStatus) {
    rules = Object.fromEntries(status.rules.map((r) => [r.id, { applied: r.applied, blocked: r.blocked, detail: r.detail }]));
    loaded = true;
  }

  async function read() {
    try {
      absorb(await deshittifyStatus());
    } catch (e) {
      errors = [...errors, String(e)];
      loaded = true;
    }
  }

  // Read each time the page opens: a rule's state can change outside maiTerm (an agent editing
  // settings.json, a `git config` by hand).
  void read();

  const applied = (id: string) => rules[id]?.applied ?? false;
  const blocked = (id: string) => rules[id]?.blocked ?? false;

  /** The rules maiTerm can move right now. */
  const actionable = (group: DeshittifyGroup) => group.rules.filter((r) => !blocked(r.id));

  /** A detail carried by more than one rule has a single cause (an unreadable settings.json
   *  blocks several at once): said once, above them. */
  function sharedDetail(group: DeshittifyGroup): string | null {
    const details = group.rules.map((r) => rules[r.id]?.detail).filter((d): d is string => !!d);
    return details.length > 1 && details.every((d) => d === details[0]) ? details[0] : null;
  }

  /** Counted over the actionable rules only: one maiTerm refuses to apply must not hold the
   *  group at 'partial' forever, since its switch only turns off once the group reads 'on'. */
  function groupState(group: DeshittifyGroup): 'on' | 'partial' | 'off' {
    const can = actionable(group);
    const on = can.filter((r) => applied(r.id)).length;
    return on === 0 ? 'off' : on === can.length ? 'on' : 'partial';
  }

  function summary(group: DeshittifyGroup): string {
    if (!loaded) return 'Checking…';
    const can = actionable(group);
    const unavailable = group.rules.length - can.length;
    return `${can.filter((r) => applied(r.id)).length} of ${can.length} on${unavailable ? `, ${unavailable} unavailable` : ''}`;
  }

  /** Run a change and take the state it answers with. A failed one reads the disk again, and its
   *  error stays. */
  async function change(run: () => Promise<{ status: DeshittifyStatus; errors: string[] }>) {
    if (busy) return;
    busy = true;
    errors = [];
    try {
      const done = await run();
      absorb(done.status);
      errors = done.errors;
    } catch (e) {
      errors = [String(e)];
      await read();
    } finally {
      busy = false;
    }
  }

  function setRule(id: string) {
    return change(async () => ({ status: await deshittifySetRule(id, !applied(id)), errors: [] }));
  }

  /** Anything short of fully on turns the rest on; only a full group turns off. */
  function setGroup(group: DeshittifyGroup) {
    const enable = groupState(group) !== 'on';
    return change(async () => {
      const [status, failed] = await deshittifySetRules(group.rules.map((r) => r.id), enable);
      return { status, errors: failed };
    });
  }
</script>

<p class="pref-note lead">
  Switches off the parts of an AI coding agent that serve its vendor rather than you: telemetry,
  feedback nags, credit lines in your commits. maiTerm edits the agent’s own config files, so these
  hold in every terminal, and each switch shows what is really on disk.
</p>

{#if errors.length}
  <div class="errors selectable" role="alert">
    {#each errors as error}<p>{error}</p>{/each}
  </div>
{/if}

{#each DESHITTIFY_GROUPS as group (group.id)}
  {@const shared = sharedDetail(group)}
  <PrefSection heading={group.label}>
    <div class="all">
      <div class="words">
        <span class="label" id="ds-all-{group.id}">All of them</span>
        <p class="pref-note">{summary(group)}</p>
        <details>
          <summary>Where this is written</summary>
          <p class="pref-note selectable"><RichText text={group.blurb} /></p>
        </details>
      </div>
      <PrefSwitch
        on={groupState(group) === 'on'}
        partial={groupState(group) === 'partial'}
        disabled={!loaded || busy || actionable(group).length === 0}
        label="All {group.label} rules"
        onchange={() => setGroup(group)}
      />
    </div>
    {#if shared}<p class="pref-note warn selectable">{shared}</p>{/if}

    {#each group.rules as rule (rule.id)}
      {@const detail = rules[rule.id]?.detail}
      <div class="rule" data-setting={ruleSettingId(rule.id)}>
        <div class="words">
          <span class="label">{rule.label}</span>
          <p class="pref-note">{rule.summary}</p>
          {#if detail && detail !== shared}<p class="pref-note warn selectable">{detail}</p>{/if}
          <details>
            <summary>Details</summary>
            <p class="pref-note selectable">{rule.hint}</p>
          </details>
        </div>
        <PrefSwitch
          id={ruleSettingId(rule.id)}
          on={applied(rule.id)}
          disabled={!loaded || busy || blocked(rule.id)}
          label={rule.label}
          onchange={() => setRule(rule.id)}
        />
      </div>
    {/each}
  </PrefSection>
{/each}

<style>
  .lead {
    margin: 0 0 16px;
  }

  .all,
  .rule {
    align-items: flex-start;
    display: flex;
    gap: 24px;
    justify-content: space-between;
  }

  .words {
    flex: 1;
    min-width: 0;
  }

  .label {
    color: var(--fg);
    display: block;
    font-size: 1rem;
    line-height: 1.45;
  }

  summary {
    color: var(--accent);
    cursor: pointer;
    font-size: 0.846rem;
    margin-top: 2px;
    width: fit-content;
  }

  .errors {
    border: 1px solid var(--red, #f7768e);
    border-radius: 6px;
    color: var(--red, #f7768e);
    font-size: 0.923rem;
    line-height: 1.5;
    margin-bottom: 16px;
    overflow-wrap: anywhere;
    padding: 8px 12px;
  }
</style>
