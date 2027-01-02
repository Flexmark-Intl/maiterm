<script lang="ts">
  /** Preferences → Chrome extension (docs/browser-link.md §5).
   *
   *  The toggle writes the native-messaging host manifests (and lists the browser tools to
   *  agents); the extension comes from the Chrome Web Store, or unpacked from a folder maiTerm
   *  keeps current (it can be ahead of the store's while a review is pending). Links are made only
   *  in the extension's popup — this pane shows them and can break them. Everything it draws is
   *  Rust-owned, redrawn on `browser-link-changed`. */
  import { onMount } from 'svelte';
  import PrefSection from '$lib/components/preferences/PrefSection.svelte';
  import PrefToggle from '$lib/components/preferences/PrefToggle.svelte';
  import { listen } from '@tauri-apps/api/event';
  import Button from '$lib/components/ui/Button.svelte';
  import StatusDot from '$lib/components/ui/StatusDot.svelte';
  import * as commands from '$lib/tauri/commands';
  import type { BrowserLinkStatus } from '$lib/tauri/commands';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { writeText as clipboardWriteText } from '@tauri-apps/plugin-clipboard-manager';
  import { isMac } from '$lib/utils/platform';
  import { open as shellOpen } from '@tauri-apps/plugin-shell';

  const STORE_URL = 'https://chromewebstore.google.com/detail/maiterm/mdaccealpnngffgibmnijfgakddfgjpa';

  let status = $state<BrowserLinkStatus | null>(null);
  let feedback = $state<{ text: string; error: boolean } | null>(null);
  let busy = $state(false);

  async function load() {
    try {
      status = await commands.browserLinkStatus();
    } catch (e) {
      feedback = { text: String(e), error: true };
    }
  }

  onMount(() => {
    void load();
    const off = listen('browser-link-changed', () => void load());
    return () => void off.then((f) => f());
  });

  async function toggle() {
    busy = true;
    feedback = null;
    try {
      await preferencesStore.setBrowserLinkEnabled(!preferencesStore.browserLinkEnabled);
      await commands.browserLinkSync();
      await load();
    } catch (e) {
      feedback = { text: String(e), error: true };
    }
    busy = false;
  }

  // Chrome installs an unpacked extension only by hand, so the card is the steps themselves; these
  // run the parts maiTerm can. Each refreshes the folder first, so step 3 always finds it current.
  let openFailed = $state(false);
  let copied = $state(false);

  async function prepare(): Promise<string | null> {
    feedback = null;
    try {
      return await commands.browserLinkPrepareUnpacked();
    } catch (e) {
      feedback = { text: String(e), error: true };
      return null;
    }
  }

  async function openExtensionsPage() {
    busy = true;
    if (await prepare()) openFailed = !(await commands.browserLinkOpenExtensionsPage());
    busy = false;
  }

  async function copyPath() {
    const dir = await prepare();
    if (!dir) return;
    try {
      await clipboardWriteText(dir);
      copied = true;
      setTimeout(() => (copied = false), 2000);
    } catch (e) {
      feedback = { text: String(e), error: true };
    }
  }

  async function showFolder() {
    const dir = await prepare();
    if (!dir) return;
    try {
      await commands.revealInFileManager(dir);
    } catch (e) {
      feedback = { text: String(e), error: true };
    }
  }

  async function unlink(tabId: string, handle: string) {
    await commands.browserLinkUnlink(tabId, handle);
    await load();
  }
</script>

<PrefSection heading="Browser link">
  <PrefToggle id="browser-link-enabled" on={preferencesStore.browserLinkEnabled} onchange={toggle} disabled={busy} />
  <p class="hint">
    Link a Chrome tab to one agent, or share it with a workspace or window and every agent in it, now
    or later. They can read its console and network, and read, click, type and navigate, signed in as
    you, even while you look at another tab. You link a tab from the extension’s icon in the browser,
    or by approving an agent’s request for tabs it found among your open ones.
  </p>
  <p class="hint">
    While a linked tab is in use, Chrome shows its “debugging this browser” bar in every tab of every
    window; it doesn’t mean those tabs are linked. Closing the bar pauses every linked tab until you
    press Resume in the extension. Disconnect all there unlinks them.
  </p>
  {#if feedback}
    <p class="hint selectable" class:error={feedback.error} role="status">{feedback.text}</p>
  {/if}
</PrefSection>

{#if preferencesStore.browserLinkEnabled && status}
  <PrefSection heading="Install">
    <div class="group" data-setting="browser-link-install">
      {#if !status.installed_in.length}
        <p class="hint">
          No Chromium browser found. Open Chrome once, then turn this off and on again.
        </p>
      {:else}
        {#snippet steps(s: BrowserLinkStatus)}
          <p class="hint">Once per browser ({s.installed_in.join(', ')}).</p>
          <ol class="steps">
            <li>
              Open its store page and click <strong>Add to Chrome</strong>.
              <div class="actions">
                <Button onclick={() => void shellOpen(STORE_URL)}>Add from the Chrome Web Store</Button>
              </div>
              <p class="hint">
                It opens in your default browser. If that isn't the one to install it in, open this
                there: <code class="path">{STORE_URL}</code>
              </p>
            </li>
            <li>
              Pin it: click the puzzle-piece icon in Chrome's toolbar and pin <strong>maiTerm</strong>.
              That icon is where you link a tab.
            </li>
          </ol>
          <p class="hint">
            Chrome then shows under Connected browsers within 30 seconds. If it doesn't, quit and
            reopen Chrome. If you loaded it unpacked before, remove that copy on
            <code>chrome://extensions</code> first: it has the same id.
          </p>
          <details>
            <summary class="hint">Load it unpacked instead</summary>
            {@render unpacked(s)}
          </details>
        {/snippet}
        {#snippet unpacked(s: BrowserLinkStatus)}
          <p class="hint">
            A copy that matches this maiTerm exactly, which can be newer than the store's while a
            store review is pending. It updates with maiTerm, not the store, and Chrome lets no app
            add it for you, so it takes these steps.
          </p>
          <ol class="steps">
            <li>
              Open Chrome's extensions page.
              <div class="actions">
                <Button onclick={openExtensionsPage} disabled={busy}>Open in Chrome</Button>
              </div>
              {#if openFailed}
                <p class="hint">Chrome didn't open. In your browser, go to <code>chrome://extensions</code>.</p>
              {/if}
            </li>
            <li>Turn on <strong>Developer mode</strong>, the switch at the top right of that page.</li>
            <li>
              Click <strong>Load unpacked</strong> and choose this folder:
              {#if s.extension_dir}
                <code class="path">{s.extension_dir}</code>
              {/if}
              <div class="actions">
                <Button variant="ghost" onclick={copyPath}>{copied ? 'Copied' : 'Copy path'}</Button>
                <Button variant="ghost" onclick={showFolder}>Show in {isMac() ? 'Finder' : 'folder'}</Button>
              </div>
              {#if isMac() && s.extension_dir?.includes('/Library/')}
                <p class="hint">
                  The folder is inside your hidden Library. In Chrome's file picker, press ⌘⇧G, paste
                  the path, press Return, then click Select.
                </p>
              {/if}
            </li>
            <li>Pin it from the puzzle-piece icon, as above.</li>
          </ol>
        {/snippet}
        {#if status.connections.length}
          <p class="hint">Installed and connected.</p>
          <details>
            <summary class="hint">Install it in another browser</summary>
            {@render steps(status)}
          </details>
        {:else}
          {@render steps(status)}
        {/if}
      {/if}
    </div>
  </PrefSection>

  <PrefSection heading="In use">
    <div class="group" data-setting="browser-link-tabs">
      <div class="label">Connected browsers</div>
      {#if status.connections.length}
        {#each status.connections as c}
          <div class="line"><StatusDot color="green" /> {c.browser} · extension {c.version}</div>
        {/each}
      {:else}
        <div class="line"><StatusDot color="dim" /> None. Once the extension is loaded it connects within 30 seconds.</div>
      {/if}
      <div class="label">Linked tabs</div>
      {#if status.links.length}
        {#each status.links as l (`${l.target_id}/${l.handle}`)}
          <div class="link">
            <div class="link-text">
              <div class="name">{l.scope === 'tab' ? '' : l.scope === 'window' ? 'Window · ' : 'Workspace · '}{l.tab_name ?? 'Closed'} · {l.handle}{l.purpose ? ` · for “${l.purpose}”` : ''}</div>
              <div class="hint">
                {l.browser}: {l.title || l.url}{l.opened_by ? ` (opened by ${l.opened_by})` : ''}
              </div>
            </div>
            <Button variant="ghost" onclick={() => unlink(l.target_id, l.handle)}>{l.scope === 'tab' ? 'Unlink' : 'Unlink for everyone'}</Button>
          </div>
        {/each}
      {:else}
        <p class="hint">
          None. In the browser, open the page, click the maiTerm icon in the toolbar, and choose an
          agent tab, workspace or window.
        </p>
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

  .path {
    display: block;
    background: var(--bg-dark);
    border-radius: 4px;
    font-size: 0.8rem;
    overflow-wrap: anywhere;
    padding: 6px 8px;
    user-select: all;
  }

  .steps {
    color: var(--fg);
    display: flex;
    flex-direction: column;
    font-size: 0.85rem;
    gap: 10px;
    line-height: 1.5;
    margin: 0;
    padding-left: 20px;
  }

  .steps li {
    list-style: decimal;
  }

  .steps li > * + * {
    margin-top: 6px;
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }

  summary {
    cursor: pointer;
    margin-bottom: 8px;
  }

  .line {
    align-items: center;
    color: var(--fg);
    display: flex;
    font-size: 0.85rem;
    gap: 8px;
  }

  .link {
    align-items: center;
    display: flex;
    gap: 12px;
    justify-content: space-between;
  }

  .link-text {
    min-width: 0;
  }

  .name {
    color: var(--fg);
    overflow-wrap: anywhere;
  }

</style>
