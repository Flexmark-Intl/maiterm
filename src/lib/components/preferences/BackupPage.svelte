<script lang="ts">
  import { open as dialogOpen, save as dialogSave } from '@tauri-apps/plugin-dialog';
  import { error as logError } from '@tauri-apps/plugin-log';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { backupFilename, exportState, pickBackupDirectory, previewImport } from '$lib/tauri/commands';
  import type { ImportPreview } from '$lib/tauri/commands';
  import ImportPreviewModal from '$lib/components/ImportPreviewModal.svelte';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';
  import PrefSwitch from './PrefSwitch.svelte';
  import PrefToggle from './PrefToggle.svelte';

  let result = $state<{ ok: boolean; text: string } | null>(null);
  let preview = $state<ImportPreview | null>(null);
  let previewPath = $state('');

  async function exportNow() {
    result = null;
    try {
      const path = await dialogSave({
        defaultPath: backupFilename(),
        filters: [{ name: 'Compressed JSON', extensions: ['gz'] }],
      });
      if (!path) return;
      await exportState(path, preferencesStore.backupExcludeScrollback);
      result = { ok: true, text: `Exported to ${path}` };
    } catch (e) {
      result = { ok: false, text: `Export failed: ${e}` };
      logError(`Export state failed: ${e}`);
    }
  }

  async function importNow() {
    result = null;
    try {
      const path = await dialogOpen({
        multiple: false,
        filters: [{ name: 'maiTerm Backup', extensions: ['json', 'gz'] }],
      });
      if (typeof path !== 'string') return;
      preview = await previewImport(path);
      previewPath = path;
    } catch (e) {
      result = { ok: false, text: `Import failed: ${e}` };
      logError(`Import state failed: ${e}`);
    }
  }

  async function chooseFolder() {
    try {
      const folder = await pickBackupDirectory();
      if (folder) await preferencesStore.setBackupDirectory(folder);
    } catch (e) {
      logError(`Pick backup directory failed: ${e}`);
    }
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape' && preview) preview = null;
  }

  const folder = $derived(preferencesStore.backupDirectory);
</script>

<svelte:window onkeydown={onKeydown} />

<PrefSection heading="Back up now">
  <PrefRow id="backup-export" unlabelled>
    {#snippet extra()}
      {#if result}<p class="pref-note selectable" class:bad={!result.ok} role="status">{result.text}</p>{/if}
    {/snippet}
    <button class="pref-button" onclick={exportNow}>Export…</button>
    <button class="pref-button" onclick={importNow}>Import…</button>
  </PrefRow>
</PrefSection>

<PrefSection heading="Scheduled backups">
  <PrefRow id="backup-dir" unlabelled>
    {#snippet extra()}<p class="pref-note selectable">{folder ?? 'No folder chosen, so nothing is backed up on its own.'}</p>{/snippet}
    {#if folder}
      <button class="pref-button" onclick={() => preferencesStore.setBackupDirectory(null)}>Clear</button>
    {/if}
    <button class="pref-button" onclick={chooseFolder}>Choose…</button>
  </PrefRow>
  <PrefSelect
    id="backup-interval"
    value={preferencesStore.backupInterval}
    disabled={!folder}
    hint={folder ? '' : undefined}
    options={[
      { value: 'off', label: 'Off' },
      { value: 'hourly', label: 'Hourly' },
      { value: 'daily', label: 'Daily' },
      { value: 'weekly', label: 'Weekly' },
      { value: 'monthly', label: 'Monthly' },
    ]}
    onchange={(v) => preferencesStore.setBackupInterval(v)}
  />
  <PrefRow id="backup-trim">
    {#if preferencesStore.backupTrimEnabled}
      <select
        class="pref-input"
        aria-label="Delete backups older than"
        disabled={!folder}
        value={preferencesStore.backupTrimAge}
        onchange={(e) => preferencesStore.setBackupTrimAge(e.currentTarget.value)}
      >
        <option value="1h">1 hour</option>
        <option value="1d">1 day</option>
        <option value="1w">1 week</option>
        <option value="1m">1 month</option>
        <option value="1y">1 year</option>
      </select>
    {/if}
    <PrefSwitch
      id="backup-trim"
      on={preferencesStore.backupTrimEnabled}
      disabled={!folder}
      label="Delete old backups"
      onchange={(v) => preferencesStore.setBackupTrimEnabled(v)}
    />
  </PrefRow>
</PrefSection>

<PrefSection heading="What’s included">
  <PrefToggle id="backup-exclude-scrollback" on={preferencesStore.backupExcludeScrollback} onchange={(v) => preferencesStore.setBackupExcludeScrollback(v)} />
</PrefSection>

<ImportPreviewModal
  open={preview !== null}
  {preview}
  filePath={previewPath}
  onclose={() => (preview = null)}
  onimported={() => {
    preview = null;
    window.location.reload();
  }}
/>
