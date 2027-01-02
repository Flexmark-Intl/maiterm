<!--
  Preferences → Hive: defaults for new Hives (docs/hive.md §3). The Make this a Hive wizard starts
  from these when there's no draft; each Hive can still change them. `hive_defaults` is not in
  `preference_meta`, so no agent can change what a new Hive may spend or use.
-->
<script lang="ts">
  import { error as logError } from '@tauri-apps/plugin-log';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { hiveDetectTools } from '$lib/tauri/commands';
  import type { HiveDefaults, HiveDetectedTool } from '$lib/tauri/types';
  import { BUILTIN, clampDefault, defaultsPicked, packsToStore, HIVE_EFFORTS, HIVE_MODELS, MAX_BUDGET, wizardStart } from '$lib/hive/defaults';
  import { MAX_CAP } from '$lib/hive/change';
  import { isSetupOnly, pickerTools } from '$lib/hive/media';
  import { MAX_INSTRUCTIONS, charCount } from '$lib/hive/model';
  import { setting } from '$lib/preferences/catalog';
  import PrefRow from '$lib/components/preferences/PrefRow.svelte';
  import PrefSection from '$lib/components/preferences/PrefSection.svelte';
  import PrefSelect from '$lib/components/preferences/PrefSelect.svelte';
  import PrefToggle from '$lib/components/preferences/PrefToggle.svelte';
  import HiveToolPicker from './HiveToolPicker.svelte';
  import HiveMediaPanel from './HiveMediaPanel.svelte';

  const d = $derived(preferencesStore.hiveDefaults);
  /** What the wizard will show: an unset field reads as its built-in. */
  const start = $derived(wizardStart(d));

  let tools = $state<HiveDetectedTool[] | null>(null);
  hiveDetectTools().then((t) => (tools = pickerTools(t))).catch((e) => { tools = []; logError(`hive defaults: tool detection failed: ${e}`); });

  // A stored pack counts its members detected since as picked, as the wizard does.
  const picked = $derived(defaultsPicked(d, tools ?? []));
  /** Saved picks this computer doesn't have: kept (they may come back), and said. */
  const missing = $derived(tools ? d.tools.filter((id) => !isSetupOnly(id) && !tools!.some((t) => t.id === id)) : []);

  /** A write that failed is rolled back by the store; this says so. */
  let saveError = $state<string | null>(null);
  async function save(patch: Partial<HiveDefaults>) {
    saveError = null;
    try {
      await preferencesStore.setHiveDefaults(patch);
    } catch (e) {
      saveError = `Couldn't save that: ${String(e).replace(/^Error: /, '')}`;
      logError(`hive defaults: save failed: ${e}`);
    }
  }

  /** Within bounds (Rust keeps a u32), and the field shows what was kept. */
  async function setNumber(el: HTMLInputElement, field: 'cap' | 'budget_dollars') {
    const s = el.value.trim();
    const v = s ? (field === 'cap' ? clampDefault(Number(s), 1, MAX_CAP) : clampDefault(Number(s), 0, MAX_BUDGET)) : null;
    if (s && v === null) { el.value = String(d[field] ?? ''); return; }
    await save({ [field]: v });
    el.value = String(preferencesStore.hiveDefaults[field] ?? '');
  }

  // ── Rules: typed into a local draft, saved shortly after typing stops and on blur. Closing
  // the Preferences window doesn't blur the field first, so a close flushes too (as the
  // playbook and the comms fields do). ──
  let rulesDraft = $state(preferencesStore.hiveDefaults.rules);
  let rulesFocused = false;
  let rulesTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => {
    const stored = preferencesStore.hiveDefaults.rules;
    if (!rulesFocused) rulesDraft = stored;
  });
  function flushRules() {
    if (rulesTimer) { clearTimeout(rulesTimer); rulesTimer = null; }
    if (rulesDraft !== preferencesStore.hiveDefaults.rules) void save({ rules: rulesDraft });
  }
  function onRulesInput() {
    if (rulesTimer) clearTimeout(rulesTimer);
    rulesTimer = setTimeout(flushRules, 400);
  }
  $effect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape' || (e.key === 'w' && (e.metaKey || e.ctrlKey))) flushRules();
    };
    window.addEventListener('keydown', onKey, true);
    window.addEventListener('pagehide', flushRules);
    return () => {
      window.removeEventListener('keydown', onKey, true);
      window.removeEventListener('pagehide', flushRules);
      flushRules();
    };
  });
  const rulesCount = $derived(charCount(rulesDraft));
</script>

<p class="pref-note lead">The Make this a Hive wizard starts from these. Each Hive can still change them.</p>
{#if saveError}<p class="pref-note bad" role="alert">{saveError}</p>{/if}

<PrefSection heading="Tools">
  <!-- Read-only (docs/hive-media.md §7). No workspace yet, so nothing is judged against one.
       Folded: open it is ~1300px tall and would push the defaults this page is for off the first
       screen; the one-line summary stays, and the human opens it. -->
  <div data-setting="hive-def-media">
    <HiveMediaPanel workspaceId={null} startOpen={false} />
  </div>
  <PrefRow id="hive-def-tools" unlabelled stacked>
    {#if tools === null}
      <p class="pref-note">Looking for tools…</p>
    {:else if tools.length === 0}
      <p class="pref-note">Nothing detected: no MCP servers, ffmpeg, ImageMagick, SoX, Blender, skills or ComfyUI.</p>
    {:else}
      <!-- A pack picked whole is stored by name too, so a skill it adds later comes with it. -->
      <HiveToolPicker {tools} {picked} onchange={(next) => void save({ tools: [...next], packs: packsToStore(next, tools!, d.packs) })} />
    {/if}
    {#if missing.length}
      <p class="pref-note">
        {missing.length} saved tool{missing.length === 1 ? " isn't" : "s aren't"} detected on this computer.
        <button type="button" class="link" onclick={() => void save({ tools: d.tools.filter((id) => !missing.includes(id)) })}>Remove {missing.length === 1 ? 'it' : 'them'}</button>
      </p>
    {/if}
  </PrefRow>
</PrefSection>

<PrefSection heading="Crew">
  <PrefRow id="hive-def-models" unlabelled stacked>
    <div class="models">
      <span>Queen</span>
      <select class="pref-input" aria-label="Queen model" value={start.coordModel} onchange={(e) => void save({ coordinator_model: e.currentTarget.value })}>
        {#each HIVE_MODELS as m (m)}<option value={m}>Claude {m}</option>{/each}
      </select>
      <select class="pref-input" aria-label="Queen effort" value={start.coordEffort} onchange={(e) => void save({ coordinator_effort: e.currentTarget.value })}>
        {#each HIVE_EFFORTS as x (x)}<option value={x}>{x} effort</option>{/each}
      </select>
      <span>Workers</span>
      <select class="pref-input" aria-label="Worker model" value={start.workerModel} onchange={(e) => void save({ worker_model: e.currentTarget.value })}>
        {#each HIVE_MODELS as m (m)}<option value={m}>Claude {m}</option>{/each}
      </select>
      <select class="pref-input" aria-label="Worker effort" value={start.workerEffort} onchange={(e) => void save({ worker_effort: e.currentTarget.value })}>
        {#each HIVE_EFFORTS as x (x)}<option value={x}>{x} effort</option>{/each}
      </select>
    </div>
  </PrefRow>
  <PrefRow id="hive-def-cap">
    <input id="hive-def-cap" class="pref-input num" type="number" min="1" max={MAX_CAP} placeholder="default" value={d.cap ?? ''} onchange={(e) => void setNumber(e.currentTarget, 'cap')} />
  </PrefRow>
  <PrefRow id="hive-def-budget" hint={`${setting('hive-def-budget').hint} Empty is $${BUILTIN.budgetDollars}.`}>
    <span>$</span>
    <input id="hive-def-budget" class="pref-input num" type="number" min="0" max={MAX_BUDGET} step="1" placeholder="10" value={d.budget_dollars ?? ''} onchange={(e) => void setNumber(e.currentTarget, 'budget_dollars')} />
  </PrefRow>
</PrefSection>

<PrefSection heading="Who approves">
  <PrefSelect
    id="hive-def-access"
    value={d.access_approval || 'coordinator'}
    options={[
      { value: 'coordinator', label: 'Queen' },
      { value: 'ask', label: 'Ask me' },
    ]}
    onchange={(v) => save({ access_approval: v })}
  />
  <PrefSelect
    id="hive-def-settings"
    value={d.settings_approval || 'ask'}
    options={[
      { value: 'ask', label: 'Ask me' },
      { value: 'coordinator', label: 'Queen' },
    ]}
    onchange={(v) => save({ settings_approval: v })}
  />
</PrefSection>

<PrefSection heading="Work">
  <PrefToggle id="hive-def-push" on={d.push_after_land} onchange={(v) => save({ push_after_land: v })} />
  <PrefSelect
    id="hive-def-phone"
    value={start.phone}
    options={[
      { value: 'coordinator', label: 'The queen only' },
      { value: 'all', label: 'The queen and its workers' },
      { value: 'none', label: 'Nobody' },
    ]}
    onchange={(v) => save({ phone: v })}
  />
  <PrefRow id="hive-def-rules" stacked>
    <textarea
      id="hive-def-rules"
      class="pref-input"
      rows="4"
      placeholder="Rules for all work, whatever the task: “use pnpm”, “don't touch legacy/”, “British English”"
      bind:value={rulesDraft}
      oninput={onRulesInput}
      onfocus={() => (rulesFocused = true)}
      onblur={() => { rulesFocused = false; flushRules(); }}
    ></textarea>
    <span class="count" class:over={rulesCount > MAX_INSTRUCTIONS}>{rulesCount.toLocaleString()} / 16,000 characters</span>
  </PrefRow>
</PrefSection>

<style>
  .lead { margin: 0 0 16px; }
  .count { align-self: flex-end; color: var(--fg-dim); font-size: 0.923rem; font-variant-numeric: tabular-nums; }
  .count.over { color: var(--red, #f7768e); }
  .models { display: grid; grid-template-columns: auto 1fr 1fr; gap: 6px 8px; align-items: center; max-width: 480px; }
  .num { width: 84px; }
  .link { color: var(--accent); cursor: pointer; font: inherit; padding: 0; }
  .link:hover { text-decoration: underline; }
</style>
