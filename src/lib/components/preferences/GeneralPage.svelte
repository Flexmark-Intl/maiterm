<script lang="ts">
  import { onMount } from 'svelte';
  import { getVersion } from '@tauri-apps/api/app';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { updaterStore } from '$lib/stores/updater.svelte';
  import { checkFullDiskAccess, openFullDiskAccessSettings } from '$lib/tauri/commands';
  import { isMac } from '$lib/utils/platform';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';
  import PrefToggle from './PrefToggle.svelte';

  let version = $state('');
  let granted = $state<boolean | null>(null);

  async function checkAccess() {
    granted = await checkFullDiskAccess();
  }

  onMount(() => {
    void getVersion().then((v) => (version = v));
    if (!isMac()) return;
    void checkAccess();
    // Coming back from System Settings is when the answer may have changed.
    const again = () => void checkAccess();
    window.addEventListener('focus', again);
    return () => window.removeEventListener('focus', again);
  });
</script>

<PrefSection heading="Startup">
  <PrefToggle id="restore-session" on={preferencesStore.restoreSession} onchange={(v) => preferencesStore.setRestoreSession(v)} />
  {#if preferencesStore.restoreSession}
    <PrefSelect
      id="session-restore-mode"
      value={preferencesStore.sessionRestoreMode}
      options={[
        { value: 'all', label: 'All workspaces' },
        { value: 'last_active', label: 'Last active only' },
      ]}
      onchange={(v) => preferencesStore.setSessionRestoreMode(v)}
    />
  {/if}
  <PrefSelect
    id="auto-save"
    value={preferencesStore.autoSaveInterval}
    options={[
      { value: 0, label: 'Disabled' },
      { value: 5, label: '5 seconds' },
      { value: 10, label: '10 seconds' },
      { value: 30, label: '30 seconds' },
      { value: 60, label: '60 seconds' },
    ]}
    onchange={(v) => preferencesStore.setAutoSaveInterval(v)}
  />
</PrefSection>

<PrefSection heading="Updates">
  <PrefRow id="app-version" unlabelled>
    {#snippet extra()}<p class="pref-note selectable">{version}</p>{/snippet}
    <button
      class="pref-button"
      onclick={() => updaterStore.checkForUpdates(false)}
      disabled={updaterStore.checking || updaterStore.downloading}
    >
      {updaterStore.checking ? 'Checking…' : updaterStore.downloading ? 'Installing…' : 'Check now'}
    </button>
  </PrefRow>
  <PrefToggle id="auto-check-updates" on={preferencesStore.autoCheckUpdates} onchange={(v) => preferencesStore.setAutoCheckUpdates(v)} />
</PrefSection>

{#if isMac()}
  <PrefSection heading="Full Disk Access">
    <PrefRow id="full-disk-access" unlabelled>
      {#snippet extra()}
        {#if granted === false}
          <ol>
            <li>Click <strong>Open System Settings</strong>.</li>
            <li>Turn on <strong>maiTerm</strong> in the list. If it isn’t there, click <strong>+</strong> and choose it from Applications.</li>
            <li>Restart maiTerm.</li>
          </ol>
        {/if}
      {/snippet}
      <span class="status" class:granted>{granted === null ? 'Checking…' : granted ? 'Granted' : 'Not granted'}</span>
      <button class="pref-button" onclick={() => void openFullDiskAccessSettings()}>Open System Settings</button>
    </PrefRow>
  </PrefSection>
{/if}

<style>
  .status {
    color: var(--yellow, #e0af68);
    font-size: 0.923rem;
    font-weight: 600;
  }

  .status.granted {
    color: var(--green, #9ece6a);
  }

  ol {
    color: var(--fg);
    font-size: 0.923rem;
    line-height: 1.6;
    margin: 8px 0 0;
    max-width: 64ch;
    padding-left: 20px;
  }
</style>
