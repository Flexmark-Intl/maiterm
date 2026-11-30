<script lang="ts">
  /** Export this workspace's local stack services to a repo-checked-in `maiterm.yml`
   *  (docs/stack.md §15). Workspace state remains authoritative; this is an explicit,
   *  manual save with repo-relative `cwd` paths and env var values withheld by default
   *  so secrets never leak into git. */
  import {
    defaultStackExportDir,
    previewSaveStackFile,
    saveStackFile,
    type ExportServiceChoice,
    type SaveStackPreview,
  } from '$lib/tauri/commands';
  import { toastStore } from '$lib/stores/toasts.svelte';
  import { error as logError } from '@tauri-apps/plugin-log';
  import { untrack } from 'svelte';

  interface Props {
    workspaceId: string;
    workspaceName: string;
    onclose: () => void;
  }

  let { workspaceId, workspaceName, onclose }: Props = $props();

  let dir = $state('');
  let checkedDir = $state('');
  let dirInputEl = $state<HTMLInputElement | null>(null);
  let preview = $state<SaveStackPreview | null>(null);
  let selectedIds = $state<Set<string>>(new Set());
  /** serviceId -> set of env var names whose values the human explicitly opted to include. */
  let includedEnv = $state<Record<string, Set<string>>>({});
  let loading = $state(false);
  let saving = $state(false);
  let errorMsg = $state<string | null>(null);
  let initializedSelection = false;
  let userEditedDir = false;
  let previewSeq = 0;

  const dirDirty = $derived(dir.trim() !== checkedDir);

  function buildChoices(ids: Set<string>, envMap: Record<string, Set<string>>): ExportServiceChoice[] {
    return [...ids].map((id) => ({
      id,
      include_env_values: [...(envMap[id] ?? [])],
    }));
  }

  async function refreshPreview(targetDir: string, ids = selectedIds, envMap = includedEnv, autoSelectEligible = false) {
    const trimmed = targetDir.trim();
    if (!trimmed) {
      ++previewSeq;
      loading = false;
      preview = null;
      checkedDir = '';
      errorMsg = 'Enter a repository directory to save maiterm.yml into.';
      return;
    }
    const seq = ++previewSeq;
    loading = true;
    errorMsg = null;
    try {
      const initial = await previewSaveStackFile(workspaceId, trimmed, buildChoices(ids, envMap));
      if (seq !== previewSeq) return;
      if (autoSelectEligible) {
        const eligible = new Set(initial.services.filter((s) => !s.ineligible_reason).map((s) => s.id));
        selectedIds = eligible;
        if (eligible.size > 0) initializedSelection = true;
        if (eligible.size === 0 && ids.size === 0) {
          preview = initial;
          checkedDir = trimmed;
        } else {
          const second = await previewSaveStackFile(workspaceId, trimmed, buildChoices(eligible, envMap));
          if (seq !== previewSeq) return;
          preview = second;
          checkedDir = trimmed;
        }
      } else {
        // Drop any previously selected service that became ineligible after changing directory.
        const eligibleSet = new Set(initial.services.filter((s) => !s.ineligible_reason).map((s) => s.id));
        const filtered = new Set([...ids].filter((id) => eligibleSet.has(id)));
        if (filtered.size !== ids.size) {
          selectedIds = filtered;
          const second = await previewSaveStackFile(workspaceId, trimmed, buildChoices(filtered, envMap));
          if (seq !== previewSeq) return;
          preview = second;
          checkedDir = trimmed;
        } else {
          preview = initial;
          checkedDir = trimmed;
        }
      }
    } catch (e) {
      if (seq !== previewSeq) return;
      preview = null;
      checkedDir = '';
      errorMsg = String(e).replace(/^Error: /, '');
    } finally {
      if (seq === previewSeq) loading = false;
    }
  }

  $effect(() => {
    let cancelled = false;
    untrack(() => {
      requestAnimationFrame(() => dirInputEl?.focus());
      void (async () => {
        loading = true;
        try {
          const resolved = await defaultStackExportDir(workspaceId);
          if (cancelled) return;
          if (userEditedDir || previewSeq > 0) {
            if (previewSeq === 0) loading = false;
            return;
          }
          dir = resolved;
          if (resolved) {
            await refreshPreview(resolved, selectedIds, includedEnv, true);
          } else {
            loading = false;
          }
        } catch (e) {
          if (cancelled) return;
          if (userEditedDir || previewSeq > 0) {
            if (previewSeq === 0) loading = false;
            return;
          }
          loading = false;
          errorMsg = String(e).replace(/^Error: /, '');
        }
      })();
    });
    return () => { cancelled = true; };
  });

  function toggleService(id: string) {
    if (!checkedDir || dirDirty) return;
    const next = new Set(selectedIds);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    selectedIds = next;
    void refreshPreview(checkedDir, next, includedEnv, false);
  }

  function toggleEnvValue(serviceId: string, envName: string) {
    if (!checkedDir || dirDirty) return;
    const cur = new Set(includedEnv[serviceId] ?? []);
    if (cur.has(envName)) cur.delete(envName);
    else cur.add(envName);
    const next = { ...includedEnv, [serviceId]: cur };
    includedEnv = next;
    void refreshPreview(checkedDir, selectedIds, next, false);
  }

  async function handleSave() {
    if (!preview || preview.included_count === 0 || saving || loading || dirDirty) return;
    saving = true;
    errorMsg = null;
    try {
      const savedPath = await saveStackFile(workspaceId, preview.dir, buildChoices(selectedIds, includedEnv));
      toastStore.addToast('Saved maiterm.yml', savedPath, 'success');
      onclose();
    } catch (e) {
      logError(`stack: save maiterm.yml: ${e}`);
      errorMsg = String(e).replace(/^Error: /, '');
    } finally {
      saving = false;
    }
  }

  function handleKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape') { e.stopPropagation(); onclose(); }
    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) { e.preventDefault(); void handleSave(); }
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="backdrop" onclick={(e) => { if (e.target === e.currentTarget) onclose(); }} onkeydown={handleKeydown} role="dialog" aria-modal="true" aria-label="Save stack to repo" tabindex="-1">
  <div class="panel">
    <div class="header">
      <div class="title">Save stack to repo</div>
      <div class="subtitle">
        Write <span class="mono">maiterm.yml</span> from “{workspaceName}” with repo-relative folders. Env values stay blank unless you opt in.
      </div>
    </div>

    <div class="body">
      <label class="field">
        <span class="label">Repository directory</span>
        <div class="row">
          <input
            bind:this={dirInputEl}
            class="text-input mono"
            bind:value={dir}
            oninput={() => { userEditedDir = true; }}
            spellcheck="false"
            placeholder="/path/to/repo"
            onkeydown={(e) => { if (e.key === 'Enter' && !e.metaKey && !e.ctrlKey) { e.preventDefault(); e.stopPropagation(); if (!loading && !saving) void refreshPreview(dir, selectedIds, includedEnv, !initializedSelection); } }}
          />
          <button
            type="button"
            class="btn"
            onclick={() => void refreshPreview(dir, selectedIds, includedEnv, !initializedSelection)}
            disabled={loading || saving}
          >Check</button>
        </div>
      </label>

      {#if errorMsg}
        <div class="err">{errorMsg}</div>
      {/if}

      {#if preview}
        {#if preview.exists}
          <div class="warn">
            <span class="mono">{preview.target_path}</span> already exists — saving will replace it.
          </div>
        {/if}

        <div class="section-label">Services</div>
        {#if preview.services.length === 0}
          <div class="empty">This workspace has no local services to save (shared services stay in their owning workspace).</div>
        {:else}
          <div class="list">
            {#each preview.services as svc (svc.id)}
              {@const ineligible = !!svc.ineligible_reason}
              {@const disabled = ineligible || dirDirty}
              {@const checked = !ineligible && selectedIds.has(svc.id)}
              <div class="svc-group" class:disabled>
                <label class="item">
                  <input type="checkbox" {checked} {disabled} onchange={() => toggleService(svc.id)} />
                  <span class="name">{svc.name}</span>
                  <span class="meta mono">
                    {#if svc.ineligible_reason}
                      {svc.ineligible_reason}
                    {:else if svc.rel_cwd}
                      ./{svc.rel_cwd}
                    {:else}
                      repo root
                    {/if}
                  </span>
                </label>
                {#if checked && svc.env_names.length > 0}
                  <div class="env-opts">
                    <span class="env-hint">Env values (blank unless ticked):</span>
                    <div class="env-list">
                      {#each svc.env_names as envName (envName)}
                        <label class="env-chip">
                          <input
                            type="checkbox"
                            disabled={dirDirty}
                            checked={includedEnv[svc.id]?.has(envName) ?? false}
                            onchange={() => toggleEnvValue(svc.id, envName)}
                          />
                          <span class="mono">{envName}</span>
                        </label>
                      {/each}
                    </div>
                  </div>
                {/if}
              </div>
            {/each}
          </div>
        {/if}

        {#if preview.included_count > 0}
          <div class="section-label">Preview · <span class="mono">maiterm.yml</span></div>
          <pre class="preview">{preview.yaml}</pre>
        {/if}
      {:else if loading}
        <div class="empty">Checking directory…</div>
      {/if}
    </div>

    <div class="footer">
      <span class="hint">
        {#if dirDirty && dir.trim()}
          Directory changed — click Check to refresh preview
        {:else if preview}
          {preview.included_count} {preview.included_count === 1 ? 'service' : 'services'} selected
        {/if}
      </span>
      <div class="actions">
        <button type="button" class="btn" onclick={onclose}>Cancel</button>
        <button
          type="button"
          class="btn primary"
          disabled={!preview || preview.included_count === 0 || saving || loading || dirDirty}
          onclick={() => void handleSave()}
        >
          {saving ? 'Saving…' : preview?.exists ? 'Overwrite maiterm.yml' : 'Save maiterm.yml'}
        </button>
      </div>
    </div>
  </div>
</div>

<style>
  .backdrop { position: fixed; inset: 0; background: rgba(0, 0, 0, 0.4); display: flex; justify-content: center; padding-top: 10vh; z-index: 1000; }
  .panel { align-self: flex-start; background: var(--bg-medium); border: 1px solid var(--bg-light); border-radius: 8px; box-shadow: 0 8px 32px rgba(0, 0, 0, 0.5); display: flex; flex-direction: column; max-height: 80vh; width: 600px; max-width: calc(100vw - 32px); }
  .header { border-bottom: 1px solid var(--bg-light); padding: 12px 14px 10px; }
  .title { color: var(--fg); font-size: 1rem; font-weight: 600; }
  .subtitle { color: var(--fg-dim); font-size: 0.8rem; line-height: 1.4; margin-top: 3px; }
  .body { display: flex; flex-direction: column; gap: 10px; overflow-y: auto; padding: 14px; }
  .field { display: flex; flex-direction: column; gap: 5px; }
  .row { display: flex; gap: 6px; }
  .label, .section-label { color: var(--fg-dim); font-size: 0.72rem; font-weight: 600; letter-spacing: 0.06em; text-transform: uppercase; }
  .text-input { background: var(--bg-dark); border: 1px solid var(--bg-light); border-radius: 5px; color: var(--fg); font-family: inherit; font-size: 0.85rem; padding: 7px 9px; width: 100%; }
  .text-input:focus { border-color: var(--accent); outline: none; }
  .mono { font-family: var(--font-mono, ui-monospace, monospace); font-size: 0.78rem; }
  .empty { color: var(--fg-dim); font-size: 0.85rem; line-height: 1.5; }
  .err { background: color-mix(in srgb, var(--red) 12%, transparent); border: 1px solid var(--red); border-radius: 5px; color: var(--red); font-size: 0.8rem; padding: 7px 9px; overflow-wrap: anywhere; }
  .warn { background: color-mix(in srgb, var(--yellow) 12%, transparent); border: 1px solid var(--yellow); border-radius: 5px; color: var(--fg); font-size: 0.78rem; padding: 7px 9px; overflow-wrap: anywhere; }
  .list { display: flex; flex-direction: column; gap: 4px; }
  .svc-group { border-radius: 5px; padding: 2px 4px; }
  .svc-group.disabled { opacity: 0.55; }
  .item { align-items: center; border-radius: 4px; cursor: pointer; display: flex; gap: 8px; padding: 4px 4px; }
  .svc-group:not(.disabled) .item:hover { background: var(--bg-light); }
  .svc-group.disabled .item { cursor: default; }
  .item input { accent-color: var(--accent); }
  .name { color: var(--fg); font-size: 0.85rem; font-weight: 500; }
  .meta { color: var(--fg-dim); font-size: 0.74rem; margin-left: auto; overflow-wrap: anywhere; text-align: right; }
  .env-opts { display: flex; flex-direction: column; gap: 4px; padding: 3px 0 5px 24px; }
  .env-hint { color: var(--fg-dim); font-size: 0.72rem; }
  .env-list { display: flex; flex-wrap: wrap; gap: 6px; }
  .env-chip { align-items: center; background: var(--bg-dark); border: 1px solid var(--bg-light); border-radius: 4px; color: var(--fg); cursor: pointer; display: inline-flex; gap: 5px; padding: 2px 7px; }
  .env-chip input { accent-color: var(--accent); margin: 0; }
  .preview { background: var(--bg-dark); border: 1px solid var(--bg-light); border-radius: 5px; color: var(--fg); font-family: var(--font-mono, ui-monospace, monospace); font-size: 0.76rem; line-height: 1.45; margin: 0; max-height: 200px; overflow: auto; padding: 9px 10px; white-space: pre; }
  .footer { align-items: center; border-top: 1px solid var(--bg-light); display: flex; gap: 10px; justify-content: space-between; padding: 10px 14px; }
  .hint { color: var(--fg-dim); font-size: 0.72rem; }
  .actions { display: flex; gap: 7px; }
  .btn { background: var(--bg-dark); border: 1px solid var(--bg-light); border-radius: 5px; color: var(--fg); cursor: pointer; font-family: inherit; font-size: 0.8rem; padding: 6px 12px; }
  .btn:hover:not(:disabled) { border-color: var(--fg-dim); }
  .btn.primary { background: var(--accent); border-color: var(--accent); color: var(--bg-dark); font-weight: 600; }
  .btn:disabled { cursor: default; opacity: 0.45; }
</style>
