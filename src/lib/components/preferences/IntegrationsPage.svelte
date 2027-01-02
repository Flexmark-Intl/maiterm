<script lang="ts">
  import { commsTestConnection } from '$lib/tauri/commands';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';

  let testing = $state(false);
  let result = $state<{ ok: boolean; text: string } | null>(null);

  async function test() {
    testing = true;
    result = null;
    try {
      const { bot_username } = await commsTestConnection(preferencesStore.commsServerUrl, preferencesStore.commsBotToken);
      result = { ok: true, text: `Connected as @${bot_username}` };
    } catch (e) {
      result = { ok: false, text: String(e) };
    } finally {
      testing = false;
    }
  }

  // ─── Free-text fields: saved while typing, not only on blur ────────────
  // Committing on `change` fires only on blur, and the usual way to leave one is closing the
  // window, which tears down the webview before the change handler's save lands: edits silently
  // reverted. So a local draft holds what's typed (normalizing the value back into the field
  // can't eat a half-typed line), a debounce saves it, and blur flushes.
  const SAVE_AFTER = 400;
  const FIELDS = {
    authorized: (v: string) => void preferencesStore.setCommsAuthorizedUsers(userList(v)),
    pickup: (v: string) => void preferencesStore.setCommsPickupUsers(userList(v)),
    instructions: (v: string) => void preferencesStore.setCommsInstructions(v),
  };
  type Field = keyof typeof FIELDS;
  let drafts = $state<Partial<Record<Field, string>>>({});
  const timers: Partial<Record<Field, ReturnType<typeof setTimeout>>> = {};

  /** One username per line ("@name" tolerated). */
  function userList(text: string): string[] {
    return text
      .split('\n')
      .map((u) => u.trim().replace(/^@/, ''))
      .filter((u) => u.length > 0);
  }

  function edit(field: Field, text: string) {
    drafts[field] = text;
    clearTimeout(timers[field]);
    timers[field] = setTimeout(() => FIELDS[field](text), SAVE_AFTER);
  }

  /** Save now, and drop the draft so the stored (normalized) value shows. */
  function flush(field: Field) {
    clearTimeout(timers[field]);
    const draft = drafts[field];
    if (draft === undefined) return;
    delete drafts[field];
    FIELDS[field](draft);
  }

  // The window can still be closed, or another page opened, inside the debounce.
  $effect(() => {
    const flushAll = () => (Object.keys(FIELDS) as Field[]).forEach(flush);
    window.addEventListener('pagehide', flushAll);
    window.addEventListener('blur', flushAll);
    return () => {
      window.removeEventListener('pagehide', flushAll);
      window.removeEventListener('blur', flushAll);
      flushAll();
    };
  });
</script>

<p class="pref-note lead">
  Connects maiTerm to your team’s chat server, so agents can work a thread with
  <code>/maiterm resolve &lt;permalink&gt;</code>: the thread becomes a work item, replies reach the
  agent while it works, and the resolution is posted back.
</p>

<PrefSection heading="Chat server">
  <PrefSelect
    id="comms-provider"
    value={preferencesStore.commsProvider}
    options={[{ value: 'mattermost', label: 'Mattermost' }]}
    onchange={(v) => preferencesStore.setCommsProvider(v)}
  />
  <PrefRow id="comms-server-url" stacked>
    <input
      id="comms-server-url"
      type="text"
      class="pref-input pref-mono"
      spellcheck="false"
      value={preferencesStore.commsServerUrl}
      placeholder="https://chat.example.com"
      onchange={(e) => preferencesStore.setCommsServerUrl(e.currentTarget.value)}
    />
  </PrefRow>
  <PrefRow id="comms-bot-token" stacked>
    <input
      id="comms-bot-token"
      type="password"
      class="pref-input pref-mono"
      value={preferencesStore.commsBotToken}
      placeholder="bot access token"
      autocomplete="off"
      onchange={(e) => preferencesStore.setCommsBotToken(e.currentTarget.value)}
    />
    <div class="test">
      <button
        class="pref-button"
        onclick={test}
        disabled={testing || !preferencesStore.commsServerUrl.trim() || !preferencesStore.commsBotToken.trim()}
      >{testing ? 'Testing…' : 'Test connection'}</button>
      {#if result}<p class="pref-note selectable" class:bad={!result.ok} role="status">{result.text}</p>{/if}
    </div>
  </PrefRow>
</PrefSection>

<PrefSection heading="Who it listens to">
  <PrefRow id="comms-authorized" stacked>
    <textarea
      id="comms-authorized"
      class="pref-input pref-mono"
      rows="4"
      spellcheck="false"
      placeholder={'darryl\nlead-dev'}
      value={drafts.authorized ?? preferencesStore.commsAuthorizedUsers.join('\n')}
      oninput={(e) => edit('authorized', e.currentTarget.value)}
      onblur={() => flush('authorized')}
    ></textarea>
  </PrefRow>
  <PrefRow id="comms-pickup" stacked>
    <textarea
      id="comms-pickup"
      class="pref-input pref-mono"
      rows="4"
      spellcheck="false"
      placeholder={'support-jane\nsupport-bob'}
      value={drafts.pickup ?? preferencesStore.commsPickupUsers.join('\n')}
      oninput={(e) => edit('pickup', e.currentTarget.value)}
      onblur={() => flush('pickup')}
    ></textarea>
  </PrefRow>
</PrefSection>

<PrefSection heading="How it replies">
  <PrefRow id="comms-instructions" stacked>
    <textarea
      id="comms-instructions"
      class="pref-input"
      rows="6"
      placeholder={'e.g. Address the customer by name if the report includes it. Keep the support-facing summary under 4 sentences and free of jargon. Sign off as "— maiTerm bot".'}
      value={drafts.instructions ?? preferencesStore.commsInstructions}
      oninput={(e) => edit('instructions', e.currentTarget.value)}
      onblur={() => flush('instructions')}
    ></textarea>
  </PrefRow>
</PrefSection>

<style>
  .lead {
    margin: 0 0 16px;
  }

  .test {
    align-items: center;
    display: flex;
    flex-wrap: wrap;
    gap: 6px 12px;
  }
</style>
