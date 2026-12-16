<script lang="ts">
  import { onMount } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import Button from '$lib/components/ui/Button.svelte';
  import { listKeychainMoves, moveKeychainItem, type KeychainMove } from '$lib/tauri/commands';
  import { isMac } from '$lib/utils/platform';

  let { accounts, onmoved, onready }: {
    accounts: boolean;
    onmoved: (id: string) => Promise<unknown>;
    onready?: () => void;
  } = $props();
  // A restore window may finish moving a token while our initial list is
  // still reading another account, or while a simultaneous Move is queued.
  const completed = new Set<string>();
  let failedId: string | null = null;

  async function setupMoved(id: string) {
    if (completed.has(id)) return;
    completed.add(id);
    items = items.filter(row => row.id !== id);
    if (id === failedId) error = '';
    await onmoved(id);
  }
  let items = $state<KeychainMove[]>([]);
  let busy = $state(false);
  let error = $state('');
  let moved = $state('');
  const names = { setup: 'Setup token', http: 'Sign-in token', client: 'OAuth client secret', stdio: 'API key' };

  async function load() {
    busy = true;
    error = '';
    failedId = null;
    try {
      items = (await listKeychainMoves(accounts)).filter(row => !completed.has(row.id));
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
      if (accounts) {
        await setupMoved(item.id);
      } else {
        items = items.filter((row) => row.kind !== item.kind || row.id !== item.id);
        await onmoved(item.id);
      }
      moved = item.label || item.id;
    } catch (e) {
      if (!completed.has(item.id)) {
        failedId = item.id;
        error = String(e);
      }
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    let disposed = false;
    const off = accounts && isMac()
      ? listen<string>('setup-token-moved', event => { if (!disposed) void setupMoved(event.payload); }).catch(() => null)
      : null;
    void (async () => {
      await off;
      if (disposed) return;
      // Subscribe before either the move list or token presence snapshots.
      onready?.();
      if (isMac()) await load();
    })();
    return () => {
      disposed = true;
      void off?.then(unlisten => unlisten?.());
    };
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
