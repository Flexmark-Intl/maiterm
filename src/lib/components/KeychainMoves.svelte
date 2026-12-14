<script lang="ts">
  import { onMount } from 'svelte';
  import Button from '$lib/components/ui/Button.svelte';
  import { listKeychainMoves, moveKeychainItem, type KeychainMove } from '$lib/tauri/commands';
  import { isMac } from '$lib/utils/platform';

  let { accounts, onmoved }: { accounts: boolean; onmoved: () => Promise<void> } = $props();
  let items = $state<KeychainMove[]>([]);
  let busy = $state(false);
  let error = $state('');
  let moved = $state('');
  const names = { setup: 'Setup token', http: 'Sign-in token', client: 'OAuth client secret', stdio: 'API key' };

  async function load() {
    busy = true;
    error = '';
    try {
      items = await listKeychainMoves(accounts);
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  async function move(item: KeychainMove) {
    if (busy) return;
    busy = true;
    error = '';
    moved = '';
    try {
      await moveKeychainItem(item);
      items = items.filter((row) => row.kind !== item.kind || row.id !== item.id);
      moved = item.label || item.id;
      await onmoved();
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    if (isMac()) void load();
  });
</script>

{#if items.length || error || moved}
  <section aria-label="Move saved credentials" aria-busy={busy}>
    {#if items.length}
      <h4>Move saved credentials</h4>
      <p>Choose an item to use it with this version of maiTerm. macOS may ask for permission for each item.</p>
      <p>maiTerm verifies the new copy on this Mac before removing the original from your login Keychain.
        Older versions will need a new sign-in or key. You can come back here to finish later.</p>
      {#each items as item (item.kind + ':' + item.id)}
        <div class="row">
          <span><strong>{item.label || item.id}</strong> · {names[item.kind]}</span>
          <Button disabled={busy} onclick={() => move(item)}
            aria-label={`Move ${names[item.kind]} for ${item.label || item.id}`}>Move</Button>
        </div>
      {/each}
    {/if}
    {#if moved}<p role="status">Moved and verified the saved credential for {moved}.</p>{/if}
    {#if error}
      <p role="alert">{error}</p>
      <Button disabled={busy} onclick={load}>Check again</Button>
    {/if}
  </section>
{/if}

<style>
  section {
    padding: 14px;
    margin: 12px 0;
    border-radius: 8px;
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
  }
  h4 { margin: 0 0 8px; }
  p { color: var(--fg-dim); margin: 6px 0; line-height: 1.5; }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 8px 0;
    border-top: 1px solid var(--bg-light);
    overflow-wrap: anywhere;
  }
  [role="alert"] { color: var(--yellow); }
  [role="status"] { color: var(--fg); }
</style>
