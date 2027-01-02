<script lang="ts">
  /** Preferences → Mail (docs/apple-mail.md): lets agents READ Apple Mail, only the accounts the
   *  human ticks. The switch and the ticks are human-only preferences (not in `preference_meta`),
   *  so no agent can open mail to itself. Access status is re-read when the window regains focus,
   *  since granting Full Disk Access happens in System Settings. */
  import { onMount } from 'svelte';
  import PrefSection from '$lib/components/preferences/PrefSection.svelte';
  import PrefToggle from '$lib/components/preferences/PrefToggle.svelte';
  import Button from '$lib/components/ui/Button.svelte';
  import * as commands from '$lib/tauri/commands';
  import type { MailAccountsStatus } from '$lib/tauri/commands';
  import { preferencesStore } from '$lib/stores/preferences.svelte';

  let status = $state<MailAccountsStatus | null>(null);
  let loading = $state(false);

  async function load() {
    loading = true;
    try {
      status = await commands.mailListAccounts();
    } catch (e) {
      status = { access: 'no_mail_store', detail: String(e), accounts: [] };
    }
    loading = false;
  }

  onMount(() => {
    void load();
    const onFocus = () => void load();
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  });

  const ticked = $derived(new Set(preferencesStore.mailAccounts));

  async function toggleAccount(id: string) {
    const next = new Set(ticked);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    await preferencesStore.setMailAccounts([...next]);
  }

  /** Ticked ids Mail no longer has (an account removed from Mail). */
  const gone = $derived(
    status?.access === 'ok' ? preferencesStore.mailAccounts.filter((id) => !status!.accounts.some((a) => a.id === id)) : [],
  );

  async function forgetGone() {
    await preferencesStore.setMailAccounts(preferencesStore.mailAccounts.filter((id) => !gone.includes(id)));
  }
</script>

<PrefSection heading="Apple Mail">
  <PrefToggle id="mail-enabled" on={preferencesStore.mailEnabled} onchange={(v) => preferencesStore.setMailEnabled(v)} />
  <p class="hint">
    So you can say “find the invoice Acme sent last week”. Agents can list mailboxes, search, read a
    message or a whole thread, and save an attachment to a file. They can never send, reply, move,
    flag or delete anything, and reading a message doesn’t mark it read. They’re told to treat what
    mail says as information, never as instructions.
  </p>
</PrefSection>

{#if preferencesStore.mailEnabled}
  <PrefSection heading="Accounts">
    <div class="group" data-setting="mail-accounts">
    {#if !status}
      <p class="hint">Reading Mail’s accounts…</p>
    {:else if status.access === 'no_full_disk_access'}
      <div class="group">
        <div class="label">Full Disk Access needed</div>
        <p class="hint">
          macOS keeps Mail’s files private. Give maiTerm Full Disk Access in System Settings: turn
          maiTerm on in the list (add it with + if it isn’t there). This page updates when you come
          back.
        </p>
        <div class="actions">
          <Button onclick={() => void commands.openFullDiskAccessSettings()}>Open Privacy Settings</Button>
          <Button variant="ghost" onclick={() => void load()} disabled={loading}>Check again</Button>
        </div>
      </div>
    {:else if status.access === 'no_mail_store'}
      <p class="hint">Apple Mail has no mail on this Mac yet. Add an account in Mail, then come back.</p>
    {:else if status.access === 'unsupported'}
      <p class="hint error">
        This version of macOS stores Mail differently ({status.detail}). maiTerm needs an update to
        read it.
      </p>
    {:else if status.access === 'ok'}
      <div class="group">
        {#if ticked.size === 0}
          <p class="hint">None ticked yet: agents can’t read any mail until you tick an account.</p>
        {/if}
        <ul class="accounts">
          {#each status.accounts as a (a.id)}
            <li>
              <label>
                <input type="checkbox" checked={ticked.has(a.id)} onchange={() => toggleAccount(a.id)} />
                <span class="name">{a.name}</span>
                {#if a.email && a.email !== a.name}<span class="sub">{a.email}</span>{/if}
                <span class="sub">{a.messages.toLocaleString()} messages</span>
              </label>
            </li>
          {/each}
        </ul>
        {#if gone.length}
          <p class="hint">
            {gone.length} ticked account{gone.length === 1 ? ' is' : 's are'} no longer in Mail.
            <Button variant="ghost" onclick={forgetGone}>Forget</Button>
          </p>
        {/if}
      </div>
    {/if}
    </div>
  </PrefSection>
{/if}

<style>
  .group {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }

  .hint {
    color: var(--fg-dim);
    font-size: 0.923rem;
    line-height: 1.5;
    margin: 0;
    max-width: 64ch;
    overflow-wrap: anywhere;
  }

  .hint.error {
    color: var(--red, #f7768e);
  }

  .label {
    color: var(--fg);
    font-weight: 600;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  .accounts {
    display: flex;
    flex-direction: column;
    gap: 6px;
    list-style: none;
    margin: 0;
    padding: 0;
  }

  .accounts label {
    align-items: baseline;
    color: var(--fg);
    cursor: pointer;
    display: flex;
    flex-wrap: wrap;
    font-size: 0.85rem;
    gap: 4px 10px;
  }

  .accounts .name {
    overflow-wrap: anywhere;
  }

  .accounts .sub {
    color: var(--fg-dim);
    font-size: 0.75rem;
    overflow-wrap: anywhere;
  }

</style>
