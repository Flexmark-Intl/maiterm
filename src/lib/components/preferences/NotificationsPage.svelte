<script module lang="ts">
  import { listSystemSounds } from '$lib/tauri/commands';
  import { lookup } from '$lib/preferences/lookup';

  const installedSounds = lookup(listSystemSounds);
</script>

<script lang="ts">
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import PrefNumber from './PrefNumber.svelte';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';

  let sounds = $state<string[]>([]);
  installedSounds()
    .then((found) => (sounds = found))
    .catch(() => {});

  /** What the chosen mode does; Auto is the catalogue's own hint. */
  const MODE_HINTS: Record<string, string> = {
    in_app: 'Always a toast inside the window.',
    native: 'Always a system notification.',
    disabled: 'No notifications from agents, commands or triggers on this computer; a terminal’s own bell still sounds. A paired phone still gets its own.',
  };

  const mode = $derived(preferencesStore.notificationMode);

  function play() {
    void import('$lib/stores/notificationDispatch').then((m) => m.playNotificationSoundPreview());
  }
</script>

<PrefSection heading="Delivery">
  <PrefSelect
    id="notification-mode"
    value={mode}
    hint={MODE_HINTS[mode]}
    options={[
      { value: 'auto', label: 'Auto' },
      { value: 'in_app', label: 'In maiTerm only' },
      { value: 'native', label: 'System only' },
      { value: 'disabled', label: 'Disabled' },
    ]}
    onchange={(v) => preferencesStore.setNotificationMode(v)}
  />
  {#if mode !== 'disabled'}
    <PrefSelect
      id="notify-duration"
      value={preferencesStore.notifyMinDuration}
      options={[
        { value: 0, label: 'Always' },
        { value: 3, label: '3 seconds' },
        { value: 5, label: '5 seconds' },
        { value: 10, label: '10 seconds' },
        { value: 15, label: '15 seconds' },
        { value: 30, label: '30 seconds' },
        { value: 60, label: '60 seconds' },
      ]}
      onchange={(v) => preferencesStore.setNotifyMinDuration(v)}
    />
  {/if}
</PrefSection>

{#if mode !== 'disabled'}
  <PrefSection heading="Sound">
    <PrefSelect
      id="notification-sound"
      value={preferencesStore.notificationSound}
      options={[
        { value: 'none', label: 'None' },
        { value: 'default', label: 'Default (built-in)' },
        ...sounds.map((s) => ({ value: s, label: s })),
      ]}
      onchange={(v) => {
        void preferencesStore.setNotificationSound(v);
        if (v !== 'none') play();
      }}
    >
      {#snippet beside()}
        {#if preferencesStore.notificationSound !== 'none'}
          <Tooltip text="Play it">
            <button class="pref-button play" aria-label="Play the sound" onclick={play}>&#9654;</button>
          </Tooltip>
        {/if}
      {/snippet}
    </PrefSelect>
    {#if preferencesStore.notificationSound !== 'none'}
      <PrefRow id="notification-volume">
        <input
          type="range"
          id="notification-volume"
          min="0"
          max="100"
          value={preferencesStore.notificationVolume}
          oninput={(e) => preferencesStore.setNotificationVolume(parseInt(e.currentTarget.value, 10))}
        />
        <span class="percent">{preferencesStore.notificationVolume}%</span>
      </PrefRow>
    {/if}
  </PrefSection>

  {#if mode !== 'native'}
    <PrefSection heading="Toasts">
      <PrefSelect
        id="toast-duration"
        value={preferencesStore.toastDuration}
        options={[3, 5, 8, 10, 15, 30].map((s) => ({ value: s, label: `${s} seconds` }))}
        onchange={(v) => preferencesStore.setToastDuration(v)}
      />
      <PrefNumber id="toast-font-size" value={preferencesStore.toastFontSize} min={10} max={24} fallback={14} onchange={(v) => preferencesStore.setToastFontSize(v)} />
      <PrefNumber id="toast-width" value={preferencesStore.toastWidth} min={280} max={600} step={20} fallback={400} onchange={(v) => preferencesStore.setToastWidth(v)} />
    </PrefSection>
  {/if}
{/if}

<style>
  .play {
    padding: 6px 9px;
  }

  input[type='range'] {
    accent-color: var(--accent);
    background: none;
    cursor: pointer;
    padding: 0;
    width: 120px;
  }

  .percent {
    color: var(--fg-dim);
    font-size: 0.923rem;
    font-variant-numeric: tabular-nums;
    min-width: 36px;
    text-align: right;
  }
</style>
