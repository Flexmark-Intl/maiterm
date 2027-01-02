<script lang="ts">
  import { error as logError } from '@tauri-apps/plugin-log';
  import qrcode from 'qrcode-generator';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { mailinkCreatePairing, mailinkListDevices, mailinkRemoveDevice, mailinkRenameDevice } from '$lib/tauri/commands';
  import type { MailinkDevice, MailinkPairingPayload } from '$lib/tauri/types';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefToggle from './PrefToggle.svelte';

  let mailinkDevices = $state<MailinkDevice[]>([]);
  let mailinkDevicesLoaded = $state(false);
  let pairing = $state<MailinkPairingPayload | null>(null);
  let pairingQrSvg = $state('');
  let pairingError = $state('');
  let pairingRemaining = $state(0); // seconds left on the one-time code (0 = expired)
  let pairingBusy = $state(false);
  let revokeConfirmId = $state<string | null>(null);

  async function loadMailinkDevices() {
    try {
      mailinkDevices = await mailinkListDevices();
    } catch (e) {
      logError(`[maiLink] list devices failed: ${e}`);
    } finally {
      mailinkDevicesLoaded = true;
    }
  }

  // Read on opening the page, and again when the bridge is switched on.
  $effect(() => {
    if (preferencesStore.mailinkEnabled) void loadMailinkDevices();
  });

  async function startPairing() {
    pairingBusy = true;
    pairingError = '';
    try {
      const payload = await mailinkCreatePairing();
      const qr = qrcode(0, 'M');
      // ASCII only: qrcode-generator's byte mode keeps each UTF-16 unit's low byte, so the
      // computer's name ("Darryl’s Mac", U+2019) would become a control character and the
      // phone's JSON parse of the scan would fail. As \uXXXX escapes the JSON is the same value
      // whatever charset the phone's decoder assumes.
      qr.addData(
        JSON.stringify(payload).replace(
          /[\u0080-\uffff]/g,
          (c) => '\\u' + c.charCodeAt(0).toString(16).padStart(4, '0'),
        ),
      );
      qr.make();
      pairingQrSvg = qr.createSvgTag({ cellSize: 6, margin: 2, scalable: true });
      pairing = payload;
      pairingRemaining = 120; // matches the backend code TTL
    } catch (e) {
      pairingError = `${e}`;
      logError(`[maiLink] create pairing failed: ${e}`);
    } finally {
      pairingBusy = false;
    }
  }

  function closePairing() {
    pairing = null;
    pairingQrSvg = '';
    // A scan may have completed while the modal was open — refresh so the new device shows.
    void loadMailinkDevices();
  }

  function onPairingBackdropClick(e: MouseEvent) {
    if (e.target === e.currentTarget) closePairing();
  }
  // On the window: the dialog closes wherever the focus is. The Preferences window leaves Escape
  // alone while a dialog is open.
  function onKeydown(e: KeyboardEvent) {
    if (e.key === 'Escape' && pairing) closePairing();
  }

  // Tick the code countdown. Depends only on `pairing`, so it starts on open and the cleanup
  // clears it on close; reads of pairingRemaining happen inside the timer (untracked).
  $effect(() => {
    if (!pairing) return;
    const t = setInterval(() => {
      pairingRemaining = Math.max(0, pairingRemaining - 1);
      if (pairingRemaining <= 0) clearInterval(t);
    }, 1000);
    return () => clearInterval(t);
  });

  async function revokeDevice(id: string) {
    try {
      await mailinkRemoveDevice(id);
      revokeConfirmId = null;
      await loadMailinkDevices();
    } catch (e) {
      logError(`[maiLink] remove device failed: ${e}`);
    }
  }

  // Rename a paired device in place. A name the human CHANGED is theirs from then on (the
  // phone's own name on a later push-register no longer replaces it); an untouched save pins nothing.
  let renamingId = $state<string | null>(null);
  let renameDraft = $state('');
  let renameError = $state('');

  function startRename(d: MailinkDevice) {
    revokeConfirmId = null;
    renamingId = d.id;
    renameDraft = d.name;
    renameOpenedWith = d.name;
    renameError = '';
  }

  // The name the field opened with. "Unchanged" means unchanged from what the human SAW: this
  // list isn't refreshed when a phone renames itself on push-register, so Rust's name may be
  // newer, and sending the old one back would pin it.
  let renameOpenedWith = '';

  async function saveRename() {
    const id = renamingId;
    if (!id) return;
    const name = renameDraft.trim();
    if (!name) {
      renameError = 'A device needs a name.';
      return;
    }
    if (name === renameOpenedWith.trim()) {
      renamingId = null;
      void loadMailinkDevices();
      return;
    }
    try {
      await mailinkRenameDevice(id, name);
      // Another row's Rename may have opened meanwhile: close only the one this saved.
      if (renamingId === id) renamingId = null;
      await loadMailinkDevices();
    } catch (e) {
      if (renamingId === id) renameError = `${e}`;
      logError(`[maiLink] rename device failed: ${e}`);
    }
  }

  function onRenameKeydown(e: KeyboardEvent) {
    // Only Enter and Escape are the field's: Escape must cancel the rename rather than reach
    // the window, and every other key (Cmd+W included) still does.
    if (e.key === 'Enter') {
      e.preventDefault();
      e.stopPropagation();
      void saveRename();
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      renamingId = null;
    }
  }

  /** Focus and select on the next frame: Svelte's `autofocus` doesn't focus a field opened
   *  from a keyboard-focused button (CLAUDE.md, "autofocus is not focus"). */
  function focusSelect(node: HTMLInputElement) {
    requestAnimationFrame(() => {
      node.focus();
      node.select();
    });
  }

  /** What the phone said it is: "iPhone17,1 · iOS 27.2", or '' from a phone older than 0.38. */
  function deviceFacts(d: MailinkDevice): string {
    return [d.device_model, d.os_version].filter(Boolean).join(' · ');
  }

  function devicePlatformLabel(d: MailinkDevice): string {
    if (!d.push_platform) return 'no push registered';
    const base = d.push_platform === 'apns' ? 'iOS' : d.push_platform === 'fcm' ? 'Android' : d.push_platform;
    return d.push_env ? `${base} · ${d.push_env}` : base;
  }

  function fmtDeviceTime(ms: number): string {
    if (!ms) return '—';
    try { return new Date(ms).toLocaleString(); } catch { return '—'; }
  }
</script>

<svelte:window onkeydown={onKeydown} />

<PrefSection heading="Phone and tablet">
  <PrefToggle id="mailink-enabled" on={preferencesStore.mailinkEnabled} onchange={(v) => preferencesStore.setMailinkEnabled(v)} />
</PrefSection>

{#if preferencesStore.mailinkEnabled}
  <PrefSection heading="Paired devices">
    <PrefRow id="mailink-devices" unlabelled>
      <button class="mailink-pair-btn" onclick={startPairing} disabled={pairingBusy}>
        {pairingBusy ? 'Generating…' : 'Pair a device'}
      </button>
    </PrefRow>
    {#if pairingError}<p class="pref-note bad selectable">{pairingError}</p>{/if}
    <div class="mailink-devices">
      {#if mailinkDevicesLoaded && mailinkDevices.length === 0}
        <p class="pref-note">No devices paired yet.</p>
      {/if}
      {#each mailinkDevices as d (d.id)}
        <div class="mailink-device">
          <div class="mailink-device-main">
            {#if renamingId === d.id}
              <div class="mailink-rename">
                <input
                  class="mailink-rename-input"
                  type="text"
                  maxlength="60"
                  aria-label="Device name"
                  bind:value={renameDraft}
                  onkeydown={onRenameKeydown}
                  use:focusSelect
                />
                <button class="confirm-delete-btn confirm-yes" onclick={saveRename}>Save</button>
                <button class="confirm-delete-btn confirm-no" onclick={() => (renamingId = null)}>Cancel</button>
              </div>
              {#if renameError}<span class="mailink-rename-error">{renameError}</span>{/if}
            {:else}
              <span class="mailink-device-name selectable">{d.name}</span>
            {/if}
            <span class="mailink-device-meta">
              {#if deviceFacts(d)}<span class="selectable">{deviceFacts(d)}</span> ·{/if}
              {devicePlatformLabel(d)}
              {#if d.has_push}<span class="mailink-badge">doorbell ready</span>{/if}
            </span>
            <span class="mailink-device-sub">
              paired {fmtDeviceTime(d.created_at)}{#if d.last_seen_at} · last seen {fmtDeviceTime(d.last_seen_at)}{/if}
            </span>
          </div>
          {#if revokeConfirmId === d.id}
            <div class="mailink-confirm">
              <span class="confirm-delete-label">Unpair?</span>
              <button class="confirm-delete-btn confirm-yes" onclick={() => revokeDevice(d.id)}>Unpair</button>
              <button class="confirm-delete-btn confirm-no" onclick={() => (revokeConfirmId = null)}>Cancel</button>
            </div>
          {:else if renamingId !== d.id}
            <div class="mailink-device-actions">
              <button class="mailink-revoke-btn mailink-rename-btn" onclick={() => startRename(d)}>Rename</button>
              <button class="mailink-revoke-btn" onclick={() => { renamingId = null; revokeConfirmId = d.id; }}>Revoke</button>
            </div>
          {/if}
        </div>
      {/each}
    </div>
  </PrefSection>

  <PrefSection heading="Which tabs">
    <PrefToggle id="mailink-expose-all" on={preferencesStore.mailinkExposeAll} onchange={(v) => preferencesStore.setMailinkExposeAll(v)} />
  </PrefSection>

  <PrefSection heading="Doorbell">
    <PrefRow id="mailink-relay-url" stacked>
      <input
        id="mailink-relay-url"
        type="text"
        class="pref-input pref-mono"
        spellcheck="false"
        value={preferencesStore.mailinkRelayUrl}
        placeholder="https://updates.maiterm.dev/push (built in)"
        onchange={(e) => preferencesStore.setMailinkRelayUrl(e.currentTarget.value)}
      />
    </PrefRow>
  </PrefSection>
{/if}

{#if pairing}
  <div
    class="pairing-backdrop"
    role="dialog"
    aria-modal="true"
    aria-label="Pair a device"
    tabindex="-1"
    onclick={onPairingBackdropClick}
    onkeydown={() => {}}
  >
    <div class="pairing-modal">
      <h2 class="pairing-title">Scan with maiLink</h2>
      <p class="pairing-sub">Open maiLink on your phone or tablet and scan this code to pair it with this computer.</p>

      <div class="pairing-qr">
        <!-- eslint-disable-next-line svelte/no-at-html-tags -->
        {@html pairingQrSvg}
        {#if pairingRemaining <= 0}
          <div class="pairing-expired">
            <span>Code expired</span>
          </div>
        {/if}
      </div>

      <div class="pairing-meta">
        <div class="pairing-code selectable">{pairing.code}</div>
        <div class="pairing-host selectable">{pairing.host}:{pairing.port}</div>
        {#if pairingRemaining > 0}
          <div class="pairing-timer">Expires in {pairingRemaining}s</div>
        {:else}
          <div class="pairing-timer expired">Expired — generate a new code</div>
        {/if}
      </div>

      <div class="pairing-actions">
        {#if pairingRemaining <= 0}
          <button class="mailink-pair-btn" onclick={startPairing} disabled={pairingBusy}>
            {pairingBusy ? 'Generating…' : 'New code'}
          </button>
        {/if}
        <button class="pairing-done-btn" onclick={closePairing}>Done</button>
      </div>
    </div>
  </div>
{/if}

<style>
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

  /* maiLink paired-devices list + pairing modal */
  .mailink-devices {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .mailink-device {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 8px 10px;
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    background: var(--bg-dark);
  }
  .mailink-device-main {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .mailink-device-name {
    font-size: 0.923rem;
    font-weight: 600;
    color: var(--fg);
  }
  .mailink-device-meta {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: 0.846rem;
    color: var(--fg-dim);
  }
  .mailink-device-sub {
    font-size: 0.77rem;
    color: var(--fg-dim);
    opacity: 0.8;
  }
  .mailink-device-actions {
    display: flex;
    gap: 6px;
    flex-shrink: 0;
  }
  .mailink-rename {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .mailink-rename-input {
    min-width: 0;
    width: 220px;
    padding: 3px 6px;
    border-radius: 4px;
    border: 1px solid var(--bg-light);
    background: var(--bg-medium);
    color: var(--fg);
    font-size: 0.923rem;
  }
  .mailink-rename-input:focus {
    outline: none;
    border-color: var(--accent);
  }
  .mailink-rename-error {
    font-size: 0.77rem;
    color: var(--red, #f7768e);
  }
  .mailink-badge {
    font-size: 0.72rem;
    font-weight: 600;
    padding: 1px 6px;
    border-radius: 999px;
    background: color-mix(in srgb, var(--green, #9ece6a) 22%, transparent);
    color: var(--green, #9ece6a);
  }
  .mailink-revoke-btn {
    flex-shrink: 0;
    padding: 4px 10px;
    border-radius: 4px;
    font-size: 0.846rem;
    cursor: pointer;
    background: var(--bg-light);
    color: var(--fg);
    border: none;
  }
  .mailink-revoke-btn:hover {
    background: var(--red, #f7768e);
    color: var(--bg-dark);
  }
  .mailink-revoke-btn.mailink-rename-btn:hover {
    background: var(--accent);
  }
  .mailink-confirm {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }
  .mailink-pair-btn {
    padding: 7px 16px;
    border-radius: 6px;
    font-size: 0.923rem;
    font-weight: 600;
    cursor: pointer;
    background: var(--accent);
    color: var(--bg-dark);
    border: none;
  }
  .mailink-pair-btn:hover { opacity: 0.9; }
  .mailink-pair-btn:disabled { opacity: 0.55; cursor: default; }

  .pairing-backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.55);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }
  .pairing-modal {
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 12px;
    padding: 24px;
    width: 340px;
    max-width: calc(100vw - 40px);
    display: flex;
    flex-direction: column;
    align-items: center;
    box-shadow: 0 16px 48px rgba(0, 0, 0, 0.45);
  }
  .pairing-title {
    margin: 0;
    font-size: 1.15rem;
    color: var(--fg);
  }
  .pairing-sub {
    margin: 6px 0 16px;
    font-size: 0.846rem;
    color: var(--fg-dim);
    text-align: center;
  }
  .pairing-qr {
    position: relative;
    width: 220px;
    height: 220px;
    padding: 12px;
    background: #ffffff;
    border-radius: 8px;
    box-sizing: border-box;
  }
  .pairing-qr :global(svg) {
    width: 100%;
    height: 100%;
    display: block;
  }
  .pairing-expired {
    position: absolute;
    inset: 12px;
    display: flex;
    align-items: center;
    justify-content: center;
    background: rgba(255, 255, 255, 0.86);
    color: #1a1b26;
    font-weight: 700;
    border-radius: 4px;
  }
  .pairing-meta {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 2px;
    margin-top: 14px;
  }
  .pairing-code {
    font-family: var(--font-mono, monospace);
    font-size: 1.25rem;
    font-weight: 700;
    letter-spacing: 2px;
    color: var(--fg);
  }
  .pairing-host {
    font-family: var(--font-mono, monospace);
    font-size: 0.8rem;
    color: var(--fg-dim);
  }
  .pairing-timer {
    margin-top: 4px;
    font-size: 0.8rem;
    color: var(--fg-dim);
  }
  .pairing-timer.expired { color: var(--red, #f7768e); }
  .pairing-actions {
    display: flex;
    gap: 8px;
    margin-top: 18px;
  }
  .pairing-done-btn {
    padding: 7px 18px;
    border-radius: 6px;
    font-size: 0.923rem;
    font-weight: 600;
    cursor: pointer;
    background: var(--bg-light);
    color: var(--fg);
    border: none;
  }
  .pairing-done-btn:hover { background: var(--fg-dim); }

</style>
