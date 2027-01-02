<script lang="ts">
  import { onMount, tick } from 'svelte';
  import { slide } from 'svelte/transition';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { resolveMatchMode } from '$lib/stores/triggers.svelte';
  import { getAllTabs, getAllWorkspaces } from '$lib/tauri/commands';
  import type { MatchMode, TabStateName, Trigger, TriggerActionType, VariableMapping } from '$lib/tauri/types';
  import { DEFAULT_TRIGGERS, seedDefaultTriggers as seedDefaults } from '$lib/triggers/defaults';
  import { parseCondition } from '$lib/triggers/variableCondition';
  import Icon from '$lib/components/Icon.svelte';
  import ResizableTextarea from '$lib/components/ResizableTextarea.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSwitch from './PrefSwitch.svelte';

  /** Restore a default trigger to its template values (keeps enabled, workspaces, id). */
  function restoreDefault(trigger: Trigger) {
    if (!trigger.default_id) return;
    const tmpl = DEFAULT_TRIGGERS[trigger.default_id];
    if (!tmpl) return;
    updateTrigger(trigger.id, {
      name: tmpl.name,
      description: tmpl.description ?? null,
      pattern: tmpl.pattern,
      cooldown: tmpl.cooldown,
      plain_text: tmpl.plain_text,
      match_mode: tmpl.match_mode ?? null,
      actions: structuredClone(tmpl.actions),
      variables: structuredClone(tmpl.variables),
      user_modified: false,
    });
  }

  // Workspace list for trigger scope multiselect
  let allWorkspaces = $state<{ id: string; name: string }[]>([]);
  // Tab list for trigger scope multiselect
  let allTabs = $state<{ id: string; name: string; workspaceId: string; workspaceName: string; isActive: boolean }[]>([]);

  onMount(() => {
    void Promise.all([getAllWorkspaces(), getAllTabs()]).then(([pairs, rows]) => {
      allWorkspaces = pairs.map(([id, name]) => ({ id, name }));
      allTabs = rows.map(([id, name, workspaceId, workspaceName, isActive]) => ({ id, name, workspaceId, workspaceName, isActive }));
    }).catch(() => {});
  });

  function seedDefaultTriggers() {
    const result = seedDefaults(
      preferencesStore.triggers,
      preferencesStore.hiddenDefaultTriggers,
    );
    if (result) preferencesStore.setTriggers(result);
  }

  let expandedTriggerId = $state<string | null>(null);
  let wsSearchQueries = $state(new Map<string, string>());
  let wsShowSelected = $state(new Map<string, boolean>());
  let tabSearchQueries = $state(new Map<string, string>());
  let tabShowSelected = $state(new Map<string, boolean>());

  function addTrigger() {
    const trigger: Trigger = {
      id: crypto.randomUUID(),
      name: '',
      description: null,
      pattern: '',
      actions: [],
      enabled: false,
      workspaces: [],
      tabs: [],
      cooldown: 5,
      variables: [],
      plain_text: false,
      match_mode: 'regex',
    };
    preferencesStore.setTriggers([...preferencesStore.triggers, trigger]);
    expandedTriggerId = trigger.id;
    tick().then(() => {
      const el = document.querySelector<HTMLInputElement>(`.trigger-card [data-trigger-name="${trigger.id}"]`);
      el?.focus();
    });
  }

  function updateTrigger(id: string, patch: Partial<Trigger>) {
    if (patch.variables) {
      patch.variables = [...patch.variables].sort((a, b) => a.group - b.group);
    }
    const updated = preferencesStore.triggers.map(t => {
      if (t.id !== id) return t;
      const merged = { ...t, ...patch };
      // Mark default triggers as user-modified when content changes (not just enabled toggle)
      if (merged.default_id && !('user_modified' in patch)) {
        const isContentChange = Object.keys(patch).some(k => k !== 'enabled');
        if (isContentChange) {
          merged.user_modified = true;
        }
      }
      return merged;
    });
    preferencesStore.setTriggers(updated);
  }

  let confirmDeleteId = $state<string | null>(null);

  function deleteTrigger(id: string) {
    const trigger = preferencesStore.triggers.find(t => t.id === id);
    if (trigger && (trigger.name || trigger.pattern)) {
      confirmDeleteId = id;
      return;
    }
    doDeleteTrigger(id);
  }

  function restoreAllDefaults() {
    preferencesStore.setHiddenDefaultTriggers([]);
    seedDefaultTriggers();
  }

  function doDeleteTrigger(id: string) {
    confirmDeleteId = null;
    const trigger = preferencesStore.triggers.find(t => t.id === id);
    // Track deleted defaults so they don't get re-seeded
    if (trigger?.default_id) {
      preferencesStore.setHiddenDefaultTriggers([...preferencesStore.hiddenDefaultTriggers, trigger.default_id]);
    }
    preferencesStore.setTriggers(preferencesStore.triggers.filter(t => t.id !== id));
    if (expandedTriggerId === id) expandedTriggerId = null;
  }

  function isValidRegex(pattern: string): boolean {
    if (!pattern) return true;
    try { new RegExp(pattern); return true; } catch { return false; }
  }

  function isValidCondition(pattern: string): boolean {
    if (!pattern) return true;
    try { parseCondition(pattern); return true; } catch { return false; }
  }

  /** Count capture groups in a regex pattern (0 if invalid). */
  function countCaptureGroups(pattern: string): number {
    if (!pattern) return 0;
    try {
      // Match the pattern against empty string — result.length - 1 = number of groups
      const re = new RegExp(pattern + '|');
      const m = ''.match(re);
      return m ? m.length - 1 : 0;
    } catch { return 0; }
  }

  /** Validate variable name. Returns error message or empty string if valid. */
  function varNameError(name: string): string {
    if (!name) return 'Name is required';
    if (/^\d/.test(name)) return 'Cannot start with a digit';
    if (/[^\w]/.test(name)) return 'Only letters, digits, and _';
    return '';
  }
</script>

<PrefSection heading="Your triggers">
  <PrefRow id="triggers-list" unlabelled>
    {#if preferencesStore.hiddenDefaultTriggers.length > 0}
      <button class="pref-button" onclick={restoreAllDefaults}>Restore defaults</button>
    {/if}
    <button class="pref-button" onclick={addTrigger}>Add trigger</button>
  </PrefRow>
  {#if !preferencesStore.triggers.length}
    <p class="pref-note">No triggers yet.</p>
  {/if}
</PrefSection>

{#each preferencesStore.triggers as trigger (trigger.id)}
  <div class="trigger-card">
    <div class="trigger-header" class:trigger-header-expanded={expandedTriggerId === trigger.id}>
      <PrefSwitch on={trigger.enabled} label="Trigger {trigger.name || 'unnamed'}" onchange={(v) => updateTrigger(trigger.id, { enabled: v })} />
      <button
        class="trigger-name-btn"
        onclick={() => expandedTriggerId = expandedTriggerId === trigger.id ? null : trigger.id}
      >
        <svg class="trigger-chevron" class:expanded={expandedTriggerId === trigger.id} width="12" height="12" viewBox="0 0 16 16" fill="currentColor"><path d="M6 3l5 5-5 5z"/></svg>
        {trigger.name || 'Unnamed'}
      </button>
      {#if trigger.default_id}
        <Tooltip text="Restore to default">
          <button
            class="restore-default-btn"
            disabled={!trigger.user_modified}
            onclick={() => restoreDefault(trigger)}
          >Reset</button>
        </Tooltip>
      {/if}
      {#if confirmDeleteId === trigger.id}
        <span class="confirm-delete">
          <span class="confirm-delete-label">Delete?</span>
          <button class="confirm-delete-btn confirm-yes" onclick={() => doDeleteTrigger(trigger.id)}>Yes</button>
          <button class="confirm-delete-btn confirm-no" onclick={() => { confirmDeleteId = null; }}>No</button>
        </span>
      {:else}
        <Tooltip text="Delete trigger">
          <button
            class="pattern-delete trigger-delete"
            onclick={() => deleteTrigger(trigger.id)}
            aria-label="Delete trigger"
          ><Icon name="trash" /></button>
        </Tooltip>
      {/if}
    </div>

    {#if expandedTriggerId === trigger.id}
      {@const mode = resolveMatchMode(trigger)}
      <div class="trigger-body" transition:slide={{ duration: 150 }}>
        <div class="trigger-field">
          <!-- svelte-ignore a11y_label_has_associated_control -- label is visual context; input is dynamically rendered per-trigger -->
          <label>Name</label>
          <input
            type="text"
            class="pattern-input"
            data-trigger-name={trigger.id}
            value={trigger.name}
            placeholder="e.g. Capture session ID"
            onchange={(e) => updateTrigger(trigger.id, { name: e.currentTarget.value })}
          />
        </div>

        <div class="trigger-field">
          <!-- svelte-ignore a11y_label_has_associated_control -- label is visual context for custom ResizableTextarea component -->
          <label>Description</label>
          <ResizableTextarea
            value={trigger.description ?? ''}
            placeholder="What does this trigger do?"
            rows={1}
            maxHeight={120}
            onchange={(v) => updateTrigger(trigger.id, { description: v || null })}
          />
        </div>

        <div class="trigger-section">
          <h4 class="trigger-section-heading">When</h4>

          <div class="trigger-field">
            <div class="pattern-label-row">
              <!-- svelte-ignore a11y_label_has_associated_control -- label is visual context for custom ResizableTextarea below -->
              <label>
                Pattern
                {#if mode === 'plain_text'}
                  <span class="field-hint">(spaces match TUI gaps)</span>
                {:else if mode === 'variable'}
                  <span class="field-hint">(fires on false&rarr;true transition)</span>
                {:else}
                  <span class="field-hint">(regex, supports multiline)</span>
                {/if}
              </label>
              <select
                class="match-mode-select"
                value={mode}
                onchange={(e) => {
                  const newMode = e.currentTarget.value as MatchMode;
                  updateTrigger(trigger.id, {
                    match_mode: newMode,
                    plain_text: newMode === 'plain_text',
                  });
                }}
              >
                <option value="regex">Regex</option>
                <option value="plain_text">Plain Text</option>
                <option value="variable">Variable Match</option>
              </select>
            </div>
            <ResizableTextarea
              value={trigger.pattern}
              placeholder={mode === 'plain_text'
                ? "e.g. Would you like to proceed?"
                : mode === 'variable'
                  ? "e.g. claudeSessionId || claudeResumeCommand"
                  : "e.g. error|fail\nor multiline: Resume.*?--resume ([a-z0-9\\-]*)"}
              rows={2}
              maxHeight={200}
              mono
              invalid={mode === 'regex' ? !isValidRegex(trigger.pattern) : mode === 'variable' ? !isValidCondition(trigger.pattern) : false}
              onchange={(v) => updateTrigger(trigger.id, { pattern: v })}
            />
          </div>

          <div class="trigger-inline-fields">
            <div class="trigger-field" style="flex: none;">
              <!-- svelte-ignore a11y_label_has_associated_control -- label is visual context; input is dynamically rendered per-trigger -->
              <label>Cooldown <span class="field-hint">(seconds)</span></label>
              <input
                type="text"
                inputmode="decimal"
                class="pattern-input no-spinner"
                style="width: 80px;"
                value={trigger.cooldown}
                onchange={(e) => updateTrigger(trigger.id, { cooldown: Math.max(0, parseFloat(e.currentTarget.value) || 0) })}
              />
            </div>
            <div class="trigger-field" style="flex: 1; min-width: 0;">
              <!-- svelte-ignore a11y_label_has_associated_control -- label is visual context for checkbox list below -->
              <label>Workspaces <span class="field-hint">({trigger.workspaces.length || 'all'})</span></label>
              {#if true}
              {@const wsQuery = (wsSearchQueries.get(trigger.id) ?? '').toLowerCase()}
              {@const wsShowSel = wsShowSelected.get(trigger.id) ?? false}
              {@const visibleWs = allWorkspaces.filter(ws => {
                if (wsShowSel && !trigger.workspaces.includes(ws.id)) return false;
                if (!wsQuery) return true;
                return ws.name.toLowerCase().includes(wsQuery);
              })}
              <div class="tab-selector">
                <div class="tab-selector-bar">
                  <input
                    type="text"
                    class="tab-search-input"
                    placeholder="Search workspaces…"
                    value={wsSearchQueries.get(trigger.id) ?? ''}
                    oninput={(e) => {
                      wsSearchQueries.set(trigger.id, e.currentTarget.value);
                      wsSearchQueries = new Map(wsSearchQueries);
                    }}
                  />
                  <Tooltip text="Show selected only">
                    <!-- svelte-ignore a11y_consider_explicit_label -->
                    <input
                      type="checkbox"
                      class="tab-show-selected-cb"
                      checked={wsShowSelected.get(trigger.id) ?? false}
                      onchange={() => {
                        wsShowSelected.set(trigger.id, !(wsShowSelected.get(trigger.id) ?? false));
                        wsShowSelected = new Map(wsShowSelected);
                      }}
                    />
                  </Tooltip>
                </div>
                <div class="tab-selector-list">
                  {#each visibleWs as ws (ws.id)}
                    <label class="tab-selector-item" class:selected={trigger.workspaces.includes(ws.id)}>
                      <input
                        type="checkbox"
                        checked={trigger.workspaces.includes(ws.id)}
                        onchange={() => {
                          const cur = trigger.workspaces;
                          const next = cur.includes(ws.id)
                            ? cur.filter(id => id !== ws.id)
                            : [...cur, ws.id];
                          updateTrigger(trigger.id, { workspaces: next });
                        }}
                      />
                      <span class="tab-selector-label">{ws.name}</span>
                    </label>
                  {:else}
                    <span class="field-hint" style="padding: 4px 8px;">
                      {wsShowSel ? 'No workspaces selected' : wsQuery ? 'No matching workspaces' : 'No workspaces found'}
                    </span>
                  {/each}
                </div>
                {#if trigger.workspaces.length > 0}
                  <button class="deselect-all-btn" onclick={() => updateTrigger(trigger.id, { workspaces: [] })}>Deselect all</button>
                {/if}
              </div>
              {/if}
            </div>
            <div class="trigger-field" style="flex: 1; min-width: 0;">
              <!-- svelte-ignore a11y_label_has_associated_control -- label is visual context for checkbox list below -->
              <label>Tabs <span class="field-hint">({(trigger.tabs ?? []).length || 'all'})</span></label>
              {#if true}
              {@const scopedTabs = trigger.workspaces.length > 0
                ? allTabs.filter(t => trigger.workspaces.includes(t.workspaceId))
                : allTabs}
              {@const tQuery = (tabSearchQueries.get(trigger.id) ?? '').toLowerCase()}
              {@const tShowSelected = tabShowSelected.get(trigger.id) ?? false}
              {@const visibleTabs = scopedTabs.filter(t => {
                if (tShowSelected && !(trigger.tabs ?? []).includes(t.id)) return false;
                if (!tQuery) return true;
                const label = allWorkspaces.length > 1 ? `${t.workspaceName} / ${t.name}` : t.name;
                return label.toLowerCase().includes(tQuery);
              })}
              <div class="tab-selector">
                <div class="tab-selector-bar">
                  {#if scopedTabs.some(t => t.isActive) && !(trigger.tabs ?? []).includes(scopedTabs.find(t => t.isActive)!.id)}
                    <Tooltip text="Add the currently active tab">
                      <button
                        class="tab-active-btn"
                        
                        onclick={() => {
                          const active = scopedTabs.find(t => t.isActive);
                          if (active) {
                            const cur = trigger.tabs ?? [];
                            if (!cur.includes(active.id)) {
                              updateTrigger(trigger.id, { tabs: [...cur, active.id] });
                            }
                          }
                        }}
                      >+ Active</button>
                    </Tooltip>
                  {/if}
                  <input
                    type="text"
                    class="tab-search-input"
                    placeholder="Search tabs…"
                    value={tabSearchQueries.get(trigger.id) ?? ''}
                    oninput={(e) => {
                      tabSearchQueries.set(trigger.id, e.currentTarget.value);
                      tabSearchQueries = new Map(tabSearchQueries);
                    }}
                  />
                  <Tooltip text="Show selected only">
                    <!-- svelte-ignore a11y_consider_explicit_label -->
                    <input
                      type="checkbox"
                      class="tab-show-selected-cb"
                      checked={tabShowSelected.get(trigger.id) ?? false}
                      onchange={() => {
                        tabShowSelected.set(trigger.id, !(tabShowSelected.get(trigger.id) ?? false));
                        tabShowSelected = new Map(tabShowSelected);
                      }}
                    />
                  </Tooltip>
                </div>
                <div class="tab-selector-list">
                  {#each visibleTabs as tab (tab.id)}
                    <label class="tab-selector-item" class:selected={(trigger.tabs ?? []).includes(tab.id)}>
                      <input
                        type="checkbox"
                        checked={(trigger.tabs ?? []).includes(tab.id)}
                        onchange={() => {
                          const cur = trigger.tabs ?? [];
                          const next = cur.includes(tab.id)
                            ? cur.filter(id => id !== tab.id)
                            : [...cur, tab.id];
                          updateTrigger(trigger.id, { tabs: next });
                        }}
                      />
                      <span class="tab-selector-label">{allWorkspaces.length > 1 ? `${tab.workspaceName} / ${tab.name}` : tab.name}</span>
                      {#if tab.isActive}<span class="tab-active-badge">active</span>{/if}
                    </label>
                  {:else}
                    <span class="field-hint" style="padding: 4px 8px;">
                      {tShowSelected ? 'No tabs selected' : tQuery ? 'No matching tabs' : 'No tabs found'}
                    </span>
                  {/each}
                </div>
                {#if (trigger.tabs ?? []).length > 0}
                  <button class="deselect-all-btn" onclick={() => updateTrigger(trigger.id, { tabs: [] })}>Deselect all</button>
                {/if}
              </div>
              {/if}
            </div>
          </div>
        </div>

        {#if resolveMatchMode(trigger) !== 'variable'}
        <div class="trigger-section">
          <h4 class="trigger-section-heading">Capture <span class="field-hint">use %varName in tab titles and auto-resume commands</span></h4>

          {#each trigger.variables as vm, vi}
            {@const groupCount = countCaptureGroups(trigger.pattern)}
            {@const nameErr = varNameError(vm.name)}
            {@const groupErr = groupCount > 0 && vm.group > groupCount ? `Pattern has ${groupCount} group${groupCount === 1 ? '' : 's'}` : ''}
            <div class="var-row-wrap">
            <div class="var-row">
              <input
                type="text"
                class="pattern-input var-name-input"
                class:var-field-invalid={!!nameErr}
                value={vm.name}
                placeholder="varName"
                onchange={(e) => {
                  const newName = e.currentTarget.value.trim();
                  const vars = trigger.variables.map((v, i) =>
                    i === vi ? { ...v, name: newName } : v
                  );
                  updateTrigger(trigger.id, { variables: vars });
                }}
              />
              <span class="var-arrow">&larr; group</span>
              <input
                type="text"
                inputmode="numeric"
                class="pattern-input var-idx-input"
                class:var-field-invalid={!!groupErr}
                value={vm.group}
                onchange={(e) => {
                  const num = parseInt(e.currentTarget.value) || 1;
                  const clamped = Math.max(1, num);
                  const vars = trigger.variables.map((v, i) =>
                    i === vi ? { ...v, group: clamped } : v
                  );
                  updateTrigger(trigger.id, { variables: vars });
                }}
              />
              <span class="var-arrow">template</span>
              <input
                type="text"
                class="pattern-input var-template-input"
                value={vm.template ?? ''}
                placeholder="% (raw value)"
                onchange={(e) => {
                  const val = e.currentTarget.value;
                  const vars = trigger.variables.map((v, i) =>
                    i === vi ? { ...v, template: val || undefined } : v
                  );
                  updateTrigger(trigger.id, { variables: vars });
                }}
              />
              <Tooltip text="Remove variable">
                <button
                  class="pattern-delete"
                  onclick={() => {
                    const vars = trigger.variables.filter((_, i) => i !== vi);
                    updateTrigger(trigger.id, { variables: vars });
                  }}
                  aria-label="Remove variable"
                >&times;</button>
              </Tooltip>
            </div>
            {#if nameErr || groupErr}
              <div class="var-error">{nameErr || groupErr}</div>
            {/if}
            </div>
          {/each}
          <button
            class="add-pattern-btn"
            onclick={() => {
              const vars: VariableMapping[] = [...trigger.variables, { name: `var${trigger.variables.length + 1}`, group: 1 }];
              updateTrigger(trigger.id, { variables: vars });
            }}
          >+ Add Variable</button>
        </div>
        {/if}

        <div class="trigger-section">
          <h4 class="trigger-section-heading">Then</h4>

          {#each trigger.actions as entry, ai}
            <div class="action-row">
              <select
                class="pattern-input action-type-select"
                value={entry.action_type}
                onchange={(e) => {
                  const newType = e.currentTarget.value as TriggerActionType;
                  const actions = trigger.actions.map((a, i) =>
                    i === ai ? {
                      ...a,
                      action_type: newType,
                      // Default tab_state when switching to set_tab_state
                      tab_state: newType === 'set_tab_state' ? (a.tab_state ?? 'alert') : a.tab_state,
                    } : a
                  );
                  updateTrigger(trigger.id, { actions });
                }}
              >
                <option value="notify">Notify</option>
                <option value="send_command">Send Command</option>
                <option value="set_tab_state">Change Tab State</option>
                <option value="enable_auto_resume">Enable Auto-Resume</option>
                <option value="replay_auto_resume">Replay Auto-Resume</option>
              </select>
              {#if entry.action_type === 'send_command'}
                <input
                  type="text"
                  class="pattern-input mono action-command-input"
                  value={entry.command ?? ''}
                  placeholder="e.g. echo triggered"
                  onchange={(e) => {
                    const actions = trigger.actions.map((a, i) =>
                      i === ai ? { ...a, command: e.currentTarget.value || null } : a
                    );
                    updateTrigger(trigger.id, { actions });
                  }}
                />
              {:else if entry.action_type === 'notify'}
                <div class="notify-fields">
                  <input
                    type="text"
                    class="pattern-input action-command-input"
                    value={entry.title ?? ''}
                    placeholder="title (default: %tabtitle)"
                    onchange={(e) => {
                      const actions = trigger.actions.map((a, i) =>
                        i === ai ? { ...a, title: e.currentTarget.value || null } : a
                      );
                      updateTrigger(trigger.id, { actions });
                    }}
                  />
                  <input
                    type="text"
                    class="pattern-input action-command-input"
                    value={entry.message ?? ''}
                    placeholder="body"
                    onchange={(e) => {
                      const actions = trigger.actions.map((a, i) =>
                        i === ai ? { ...a, message: e.currentTarget.value || null } : a
                      );
                      updateTrigger(trigger.id, { actions });
                    }}
                  />
                </div>
                <Tooltip text={"%title — OSC title (set by program)\n%tab — tab name from workspace\n%tabtitle — full tab display name\n%varName — trigger capture variables"}>
                  <span class="notify-help">?</span>
                </Tooltip>
              {:else if entry.action_type === 'enable_auto_resume'}
                <input
                  type="text"
                  class="pattern-input mono action-command-input"
                  value={entry.command ?? ''}
                  placeholder="auto-resume command (%vars supported)"
                  onchange={(e) => {
                    const actions = trigger.actions.map((a, i) =>
                      i === ai ? { ...a, command: e.currentTarget.value || null } : a
                    );
                    updateTrigger(trigger.id, { actions });
                  }}
                />
              {:else if entry.action_type === 'set_tab_state'}
                <select
                  class="pattern-input action-type-select"
                  value={entry.tab_state ?? 'alert'}
                  onchange={(e) => {
                    const actions = trigger.actions.map((a, i) =>
                      i === ai ? { ...a, tab_state: e.currentTarget.value as TabStateName } : a
                    );
                    updateTrigger(trigger.id, { actions });
                  }}
                >
                  <option value="alert">Alert</option>
                  <option value="question">Question</option>
                </select>
              {/if}
              <Tooltip text="Remove action">
                <button
                  class="pattern-delete"
                  onclick={() => {
                    const actions = trigger.actions.filter((_, i) => i !== ai);
                    updateTrigger(trigger.id, { actions });
                  }}
                  aria-label="Remove action"
                >&times;</button>
              </Tooltip>
            </div>
          {/each}
          <button
            class="add-pattern-btn"
            onclick={() => {
              const actions = [...trigger.actions, { action_type: 'notify' as TriggerActionType, command: null, title: null, message: null, tab_state: null }];
              updateTrigger(trigger.id, { actions });
            }}
          >+ Add Action</button>
        </div>
      </div>
    {/if}
  </div>
{/each}

<style>
  .pattern-input {
    flex: 1;
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    padding: 6px 10px;
    font-size: 1rem;
    font-family: 'Menlo', Monaco, monospace;
    color: var(--fg);
  }

  .pattern-input:focus {
    border-color: var(--accent);
    outline: none;
  }

  .pattern-delete {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 24px;
    padding: 0;
    color: var(--fg-dim);
    border-radius: 4px;
    font-size: 1.077rem;
  }

  .pattern-delete:hover {
    background: var(--bg-light);
    color: var(--fg);
  }
  .trigger-delete:hover {
    color: var(--red, #f7768e);
  }
  .restore-default-btn {
    font-size: 0.846rem;
    color: var(--fg);
    padding: 2px 8px;
    border-radius: 4px;
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    white-space: nowrap;
    flex-shrink: 0;
  }
  .restore-default-btn:hover:not(:disabled) {
    color: var(--fg);
    border-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 15%, var(--bg-dark));
  }
  .restore-default-btn:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .confirm-delete {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 0.923rem;
  }
  .confirm-delete-label {
    color: var(--red, #f7768e);
  }
  .confirm-delete-btn {
    padding: 2px 8px;
    border-radius: 4px;
    font-size: 0.846rem;
    cursor: pointer;
  }
  .confirm-yes {
    background: var(--red, #f7768e);
    color: var(--bg-dark);
  }
  .confirm-yes:hover {
    opacity: 0.85;
  }
  .confirm-no {
    background: var(--bg-light);
    color: var(--fg);
  }
  .confirm-no:hover {
    background: var(--fg-dim);
  }

  .add-pattern-btn {
    font-size: 0.923rem;
    color: var(--fg-dim);
    padding: 4px 8px;
    border-radius: 4px;
  }

  .add-pattern-btn:hover {
    background: var(--bg-light);
    color: var(--fg);
  }

  /* Triggers */
  .trigger-card {
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    margin-bottom: 8px;
  }

  .trigger-header {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 10px;
    border-radius: 6px;
  }
  .trigger-header-expanded {
    background: var(--bg-light);
    border-radius: 6px 6px 0 0;
  }
  .trigger-header-expanded .trigger-chevron,
  .trigger-header-expanded .trigger-delete {
    color: var(--fg);
  }
  .trigger-name-btn {
    flex: 1;
    text-align: left;
    font-size: 1rem;
    color: var(--fg);
    padding: 4px 0;
    cursor: pointer;
    display: flex;
    align-items: center;
    gap: 6px;
  }

  .trigger-name-btn:hover {
    color: var(--accent);
  }

  .trigger-chevron {
    color: var(--fg-dim);
    flex-shrink: 0;
    transition: transform 0.15s;
  }

  .trigger-chevron.expanded {
    transform: rotate(90deg);
  }

  .trigger-body {
    padding: 8px 10px 12px;
    border-top: 1px solid var(--bg-light);
    display: flex;
    flex-direction: column;
    gap: 12px;
  }

  .trigger-section {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-top: 8px;
    border-top: 1px solid color-mix(in srgb, var(--bg-light) 50%, transparent);
  }

  .trigger-section-heading {
    font-size: 0.846rem;
    font-weight: 600;
    color: var(--fg-dim);
    text-transform: uppercase;
    letter-spacing: 0.05em;
    margin: 0;
  }

  .trigger-inline-fields {
    display: flex;
    gap: 10px;
    align-items: flex-start;
  }

  .trigger-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .trigger-field > label {
    font-size: 0.923rem;
    color: var(--fg-dim);
  }

  .field-hint {
    font-size: 0.846rem;
    color: var(--fg-dim);
    opacity: 0.7;
  }

  .pattern-label-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }

  .match-mode-select {
    font-size: 0.846rem;
    padding: 2px 6px;
    min-width: auto;
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    color: var(--fg-dim);
    cursor: pointer;
  }

  .match-mode-select:hover {
    border-color: var(--accent);
    color: var(--fg);
  }

  .pattern-input.mono {
    font-family: 'Menlo', Monaco, monospace;
  }

  .tab-selector {
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    overflow: hidden;
  }

  .tab-selector-bar {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px;
    background: var(--bg-dark);
    border-bottom: 1px solid var(--bg-light);
  }

  .tab-search-input {
    flex: 1;
    min-width: 0;
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 3px;
    color: var(--fg);
    font-size: 0.923rem;
    padding: 3px 6px;
    outline: none;
  }

  .tab-search-input:focus {
    border-color: var(--accent);
  }

  .tab-show-selected-cb {
    flex: none;
    cursor: pointer;
    accent-color: var(--accent);
  }

  .tab-active-btn {
    flex: none;
    padding: 2px 8px;
    border-radius: 3px;
    font-size: 0.846rem;
    color: var(--accent);
    border: 1px solid var(--accent);
    background: transparent;
    cursor: pointer;
    white-space: nowrap;
  }

  .tab-active-btn:hover {
    background: color-mix(in srgb, var(--accent) 15%, var(--bg-dark));
  }

  .tab-selector-list {
    max-height: 140px;
    overflow-y: auto;
    background: var(--bg-dark);
  }

  .tab-selector-item {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 8px;
    font-size: 0.923rem;
    color: var(--fg-dim);
    cursor: pointer;
    user-select: none;
  }

  .tab-selector-item:hover {
    background: var(--bg-medium);
  }

  .tab-selector-item.selected {
    color: var(--fg);
  }

  .tab-selector-item input[type="checkbox"] {
    flex: none;
    accent-color: var(--accent);
  }

  .tab-selector-label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .tab-active-badge {
    flex: none;
    font-size: 0.769rem;
    color: var(--accent);
    padding: 0 4px;
    border: 1px solid var(--accent);
    border-radius: 3px;
    line-height: 1.4;
  }

  .deselect-all-btn {
    display: block;
    width: 100%;
    padding: 3px 8px;
    font-size: 0.846rem;
    color: var(--fg-dim);
    background: none;
    border: none;
    border-top: 1px solid var(--bg-light);
    cursor: pointer;
    text-align: center;
  }

  .deselect-all-btn:hover {
    color: var(--fg);
    background: var(--bg-medium);
  }

  .action-row {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 4px;
  }

  .action-type-select {
    flex: none;
    width: 140px;
  }

  .action-command-input {
    flex: 1;
    min-width: 0;
  }

  .notify-fields {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }

  .notify-help {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 18px;
    height: 18px;
    border-radius: 50%;
    background: var(--bg-light);
    color: var(--fg-dim);
    font-size: 0.846rem;
    font-weight: 600;
    cursor: help;
    flex-shrink: 0;
  }

  .var-row {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 4px;
  }

  .var-name-input {
    flex: 1;
    min-width: 0;
  }

  .var-arrow {
    font-size: 0.846rem;
    color: var(--fg-dim);
    white-space: nowrap;
  }

  .var-idx-input {
    width: 40px;
    flex: none;
    appearance: textfield;
    -moz-appearance: textfield;
  }
  .var-idx-input::-webkit-inner-spin-button,
  .var-idx-input::-webkit-outer-spin-button,
  .no-spinner::-webkit-inner-spin-button,
  .no-spinner::-webkit-outer-spin-button {
    -webkit-appearance: none;
    margin: 0;
  }
  .no-spinner {
    appearance: textfield;
    -moz-appearance: textfield;
  }
  .var-field-invalid {
    border-color: var(--red, #f7768e) !important;
    color: var(--red, #f7768e);
  }
  .var-row-wrap {
    display: contents;
  }
  .var-error {
    font-size: 0.846rem;
    color: var(--red, #f7768e);
    margin: -2px 0 4px 0;
  }
  .var-template-input {
    flex: 1;
    min-width: 0;
  }
</style>
