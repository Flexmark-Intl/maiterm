<script lang="ts">
  import Button from '$lib/components/ui/Button.svelte';
  import { moveKeychainItem, type KeychainMove } from '$lib/tauri/commands';
  import { acknowledgeDeferredMove } from '$lib/utils/remoteAccountToken';

  let { item, oncontinue }: { item: KeychainMove; oncontinue: () => void } = $props();
  let busy = $state(false);
  let error = $state('');

  async function move() {
    if (busy) return;
    busy = true;
    error = '';
    try {
      await moveKeychainItem(item);
    } catch (e) {
      error = String(e);
      busy = false;
      return;
    }
    oncontinue();
  }

  function defer() {
    if (busy) return;
    acknowledgeDeferredMove(item.id);
    oncontinue();
  }
</script>

<section aria-labelledby="move-heading" aria-busy={busy}>
  <h2 id="move-heading">Before restoring SSH tabs</h2>
  <p>Move the setup token for <strong>{item.label || item.id}</strong> to keep using this account.
    macOS may ask for permission. maiTerm verifies the new copy on this Mac before removing
    the login Keychain item. Older versions will need a new token.</p>
  <p>If you continue without moving it, affected tabs may use the remote host’s existing login.
    You can move the token later in Preferences → Accounts and reopen those sessions.</p>
  {#if error}<p role="alert">{error}</p>{/if}
  <div>
    <Button disabled={busy} onclick={defer}>Continue without moving</Button>
    <Button variant="primary" disabled={busy} onclick={move}>{busy ? 'Moving…' : 'Move and continue'}</Button>
  </div>
</section>

<style>
  section {
    width: min(460px, calc(100vw - 56px));
    max-height: calc(100vh - 100px);
    overflow: auto;
    overflow-wrap: anywhere;
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 10px;
    padding: 18px;
  }
  h2 { margin: 0; font-size: 1.2rem; }
  p { color: var(--fg-dim); line-height: 1.5; }
  strong { color: var(--fg); }
  [role="alert"] { color: var(--yellow); }
  div { display: flex; flex-wrap: wrap; gap: 10px; justify-content: flex-end; }
</style>
