<script lang="ts">
  /** The Preferences window: the list of pages, the search box, and the page being shown.
   *
   *  What the pages are and how they're grouped is `lib/preferences/pages.ts`; what settings there
   *  are is `lib/preferences/catalog.ts`; each page is its own component. Only the page being
   *  shown is mounted, so opening this window costs only what that page asks for. */
  import { onMount, tick, untrack, type Component } from 'svelte';
  import { listen } from '@tauri-apps/api/event';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { CATALOG, reachable, type Platform } from '$lib/preferences/catalog';
  import { prefsNav } from '$lib/preferences/nav.svelte';
  import { PAGE_GROUPS, pageLabel, resolvePage, type Page, type PageId } from '$lib/preferences/pages';
  import { searchSettings, type SearchHit } from '$lib/preferences/search';
  import '$lib/preferences/preferences.css';
  import { isMac, isModKey, isWindows, modSymbol } from '$lib/utils/platform';
  import Icon from '$lib/components/Icon.svelte';
  import RichText from '$lib/components/preferences/RichText.svelte';
  import GeneralPage from '$lib/components/preferences/GeneralPage.svelte';
  import AppearancePage from '$lib/components/preferences/AppearancePage.svelte';
  import TerminalPage from '$lib/components/preferences/TerminalPage.svelte';
  import TabsPage from '$lib/components/preferences/TabsPage.svelte';
  import FilesPage from '$lib/components/preferences/FilesPage.svelte';
  import NotesPage from '$lib/components/preferences/NotesPage.svelte';
  import NotificationsPage from '$lib/components/preferences/NotificationsPage.svelte';
  import BackupPage from '$lib/components/preferences/BackupPage.svelte';
  import AgentsPage from '$lib/components/preferences/AgentsPage.svelte';
  import AccountsPane from '$lib/components/accounts/AccountsPane.svelte';
  import AgentDefaultsPane from '$lib/components/agentDefaults/AgentDefaultsPane.svelte';
  import DeshittifyPage from '$lib/components/preferences/DeshittifyPage.svelte';
  import OverlordRulesSection from '$lib/components/overlord/OverlordRulesSection.svelte';
  import HiveDefaultsSection from '$lib/components/hive/HiveDefaultsSection.svelte';
  import TasksPage from '$lib/components/preferences/TasksPage.svelte';
  import TriggersPage from '$lib/components/preferences/TriggersPage.svelte';
  import MailinkPage from '$lib/components/preferences/MailinkPage.svelte';
  import BrowserLinkPane from '$lib/components/browserLink/BrowserLinkPane.svelte';
  import McpServersPane from '$lib/components/mcp/McpServersPane.svelte';
  import MailPane from '$lib/components/mail/MailPane.svelte';
  import IntegrationsPage from '$lib/components/preferences/IntegrationsPage.svelte';

  const COMPONENTS: Record<PageId, Component> = {
    general: GeneralPage,
    appearance: AppearancePage,
    terminal: TerminalPage,
    tabs: TabsPage,
    files: FilesPage,
    notes: NotesPage,
    notifications: NotificationsPage,
    backup: BackupPage,
    claude_code: AgentsPage,
    accounts: AccountsPane,
    agent_defaults: AgentDefaultsPane,
    deshittify: DeshittifyPage,
    overlord: OverlordRulesSection,
    hive: HiveDefaultsSection,
    tasks: TasksPage,
    triggers: TriggersPage,
    mailink: MailinkPage,
    browser: BrowserLinkPane,
    mcp: McpServersPane,
    mail: MailPane,
    integrations: IntegrationsPage,
  };

  const platform: Platform | null = isMac() ? 'mac' : isWindows() ? 'windows' : null;
  const groups = PAGE_GROUPS.map((g) => ({
    label: g.label,
    pages: (g.pages as readonly (Page & { id: PageId })[]).filter((p) => !p.platform || p.platform === platform),
  }));

  let active = $state<PageId>(resolvePage(localStorage.getItem('prefs-section'), platform) ?? 'general');
  const Shown = $derived(COMPONENTS[active]);
  let content = $state<HTMLElement | null>(null);

  $effect(() => localStorage.setItem('prefs-section', active));

  function open(page: PageId) {
    cancelJump();
    query = '';
    note = null;
    active = page;
    if (content) content.scrollTop = 0;
  }

  // ── Going to a setting ──────────────────────────────────────────────────────
  /** Said above the page when the setting asked for is hidden behind another one. */
  let note = $state<string | null>(null);
  /** Only the latest jump may move anything, and none once the human has gone elsewhere. */
  let jump = 0;

  function cancelJump() {
    jump++;
    prefsNav.wanted = null;
  }

  /** A page may draw the setting only once an answer from Rust is in, so wait for it to appear
   *  rather than for a time. The deadline only stops us watching for one that never does. */
  function appears(id: string): Promise<HTMLElement | null> {
    const find = () => content?.querySelector<HTMLElement>(`[data-setting="${CSS.escape(id)}"]`) ?? null;
    const now = find();
    if (now || !content) return Promise.resolve(now);
    return new Promise((resolve) => {
      const done = (el: HTMLElement | null) => {
        watch.disconnect();
        clearTimeout(deadline);
        resolve(el);
      };
      const watch = new MutationObserver(() => {
        const el = find();
        if (el) done(el);
      });
      watch.observe(content!, { childList: true, subtree: true });
      const deadline = setTimeout(() => done(null), 10_000);
    });
  }

  async function goTo(id: string) {
    const entry = CATALOG.get(id);
    if (!entry || (entry.platform && entry.platform !== platform)) return;
    const target = reachable(id, preferencesStore);
    open(entry.page);
    const mine = jump;
    if (target.hidden) note = hiddenBy(target.id, entry.label);
    prefsNav.wanted = target.id;
    await tick();
    const el = await appears(target.id);
    if (mine !== jump) return;
    prefsNav.wanted = null;
    if (!el) return;
    // Something taller than the page (a list of accounts) starts at its top, not its middle.
    el.scrollIntoView({ block: el.offsetHeight < (content?.clientHeight ?? 0) ? 'center' : 'start' });
    el.classList.remove('pref-found');
    void el.offsetWidth; // restarts the highlight when the same setting is found twice
    el.classList.add('pref-found');
    el.addEventListener('animationend', () => el.classList.remove('pref-found'), { once: true });
    const control = el.querySelector<HTMLElement>('.control :is(input, select, textarea, button):not(:disabled)')
      ?? el.querySelector<HTMLElement>(':is(input, select, textarea, button):not(:disabled)');
    control?.focus({ preventScroll: true });
  }

  function hiddenBy(switchId: string, label: string): string {
    return `To see “${label}” here, change “${CATALOG.get(switchId)!.label}” first.`;
  }

  // ── Search ──────────────────────────────────────────────────────────────────
  let query = $state('');
  let chosen = $state(0);
  let searchBox = $state<HTMLInputElement | null>(null);
  let resultList = $state<HTMLElement | null>(null);

  const searching = $derived(query.trim() !== '');
  const hits = $derived(searchSettings(query, platform));
  const pagesHit = $derived(new Set(hits.map((h) => h.page)));

  $effect(() => {
    void query;
    chosen = 0;
  });
  $effect(() => {
    if (searching) untrack(cancelJump);
  });

  function pick(hit: SearchHit | undefined) {
    if (!hit) return;
    if (hit.kind === 'page') open(hit.page);
    else void goTo(hit.id);
  }

  function choose(index: number) {
    chosen = Math.max(0, Math.min(hits.length - 1, index));
    void tick().then(() => resultList?.querySelector('[aria-selected="true"]')?.scrollIntoView({ block: 'nearest' }));
  }

  function onSearchKeydown(e: KeyboardEvent) {
    if (e.isComposing) return;
    if (e.key === 'ArrowDown') choose(chosen + 1);
    else if (e.key === 'ArrowUp') choose(chosen - 1);
    else if (e.key === 'Enter') pick(hits[chosen]);
    else return;
    e.preventDefault();
  }

  function onKeydown(e: KeyboardEvent) {
    const key = e.key.toLowerCase();
    if (isModKey(e) && !e.shiftKey && !e.altKey && key === 'f') {
      e.preventDefault();
      if (document.querySelector('[aria-modal="true"]')) return;
      searchBox?.focus();
      searchBox?.select();
    } else if (isModKey(e) && key === 'w') {
      e.preventDefault();
      void getCurrentWindow().close();
    } else if (e.key === 'Escape' && !e.isComposing) {
      // An open dialog closes itself; then a search is cleared; then the window goes.
      if (document.querySelector('[aria-modal="true"]')) return;
      if (query) query = '';
      else void getCurrentWindow().close();
    }
  }

  // ── Opened at a page or a setting from elsewhere in the app ─────────────────
  function openAt(target: unknown) {
    if (typeof target !== 'string') return;
    // Another page would take an open dialog with it: a sign-in waiting on the browser would go on
    // with no way to finish or cancel it. The window still comes forward, showing the dialog.
    if (document.querySelector('[aria-modal="true"]')) return;
    const page = resolvePage(target, platform);
    if (page) open(page);
    else if (CATALOG.has(target)) void goTo(target);
  }

  onMount(() => {
    // A new window is told through its address. Reloading it keeps the page you were on.
    const nav = performance.getEntriesByType('navigation')[0] as PerformanceNavigationTiming | undefined;
    const at = new URLSearchParams(location.search).get('at');
    if (at && nav?.type !== 'reload') {
      // Once the preferences are read: what is on a page, and what is hidden, depends on them.
      // Unless the human has already gone somewhere themselves.
      const before = jump;
      void preferencesStore.ready.then(() => {
        if (jump === before) openAt(at);
      });
    }
    const off = listen<string>('preferences-open-at', (e) => void preferencesStore.ready.then(() => openAt(e.payload)));
    return () => void off.then((f) => f());
  });
</script>

<svelte:window onkeydown={onKeydown} />

<div class="window">
  <div class="titlebar" data-tauri-drag-region>
    <span class="title" data-tauri-drag-region>Preferences</span>
  </div>

  <div class="body">
    <nav aria-label="Preferences pages">
      <div class="search">
        <Icon name="search" size={13} />
        <input
          bind:this={searchBox}
          bind:value={query}
          onkeydown={onSearchKeydown}
          type="text"
          role="combobox"
          aria-label="Find a setting"
          aria-expanded={searching}
          aria-controls="pref-results"
          aria-activedescendant={searching && hits.length ? `pref-result-${chosen}` : undefined}
          placeholder="Find a setting"
          spellcheck="false"
          autocomplete="off"
        />
        {#if query}
          <button class="clear" aria-label="Clear the search" onclick={() => { query = ''; searchBox?.focus(); }}>&times;</button>
        {:else}
          <kbd>{modSymbol}F</kbd>
        {/if}
      </div>

      <div class="pages">
        {#each groups as group (group.label)}
          <section>
            <h2>{group.label}</h2>
            {#each group.pages as page (page.id)}
              <button
                class="page"
                class:active={!searching && active === page.id}
                class:quiet={searching && !pagesHit.has(page.id)}
                aria-current={!searching && active === page.id ? 'page' : undefined}
                onclick={() => open(page.id)}
              >
                <span>{page.label}</span>
                {#if page.on?.(preferencesStore)}<span class="on">On</span>{/if}
              </button>
            {/each}
          </section>
        {/each}
      </div>
    </nav>

    <main bind:this={content}>
      {#if searching}
        <h1>{hits.length ? 'Results' : 'No settings found'}</h1>
        {#if !hits.length}
          <p class="pref-note">Nothing matches “{query.trim()}”. Try one word, like “font” or “notification”.</p>
        {/if}
        <ul bind:this={resultList} id="pref-results" role="listbox" aria-label="Settings found">
          {#each hits as hit, i (hit.kind === 'page' ? `page:${hit.page}` : hit.id)}
            <!-- svelte-ignore a11y_click_events_have_key_events -- the keys are the search box's, which keeps the focus -->
            <li
              id="pref-result-{i}"
              role="option"
              aria-selected={i === chosen}
              class:chosen={i === chosen}
              onmousemove={() => (chosen = i)}
              onclick={() => pick(hit)}
            >
              {#if hit.kind === 'page'}
                <span class="hit">{hit.label}</span>
                <span class="where">The whole page</span>
              {:else}
                {@const target = reachable(hit.id, preferencesStore)}
                <span class="hit">{hit.entry.label}</span>
                <span class="where">{pageLabel(hit.page)} › {hit.entry.heading}</span>
                {#if hit.entry.hint}<span class="said"><RichText text={hit.entry.hint} /></span>{/if}
                {#if target.hidden}<span class="needs">Hidden for now: change “{CATALOG.get(target.id)!.label}” first</span>{/if}
              {/if}
            </li>
          {/each}
        </ul>
      {:else}
        <h1>{pageLabel(active)}</h1>
        {#if note}<p class="note" role="status">{note}</p>{/if}
        <Shown />
      {/if}
    </main>
  </div>
</div>

<style>
  .window {
    background: var(--bg-medium);
    display: flex;
    flex-direction: column;
    height: 100vh;
  }

  .titlebar {
    align-items: center;
    border-bottom: 1px solid var(--bg-light);
    display: flex;
    flex-shrink: 0;
    height: 38px;
    justify-content: center;
    padding: 0 78px; /* space for macOS traffic lights */
  }

  .title {
    color: var(--fg);
    font-weight: 600;
  }

  .body {
    display: flex;
    flex: 1;
    min-height: 0;
  }

  /* Descriptions are most of what there is to read here, and many themes' dim text is too faint
     for paragraphs. Everything inside this window takes the stronger one. */
  nav,
  main {
    --fg-dim: color-mix(in srgb, var(--fg) 68%, var(--bg-medium));
  }

  nav {
    border-right: 1px solid var(--bg-light);
    display: flex;
    flex-direction: column;
    flex-shrink: 0;
    width: 200px;
  }

  .search {
    align-items: center;
    background: var(--bg-dark);
    border: 1px solid var(--bg-light);
    border-radius: 6px;
    color: var(--fg-dim);
    display: flex;
    flex-shrink: 0;
    gap: 6px;
    margin: 10px 10px 4px;
    padding: 0 8px;
  }

  .search:focus-within {
    border-color: var(--accent);
  }

  .search input {
    background: none;
    box-shadow: none;
    flex: 1;
    min-width: 0;
    padding: 6px 0;
  }

  .search input::placeholder {
    color: var(--fg-dim);
  }

  kbd {
    font-family: inherit;
    font-size: 0.846rem;
  }

  .clear {
    color: var(--fg-dim);
    font-size: 1.077rem;
    line-height: 1;
    padding: 2px 4px;
  }

  .clear:hover {
    color: var(--fg);
  }

  .pages {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
  }

  /* The groups are set apart the way a page's sections are: a line above, a bold name, and
     what belongs to it underneath. */
  section {
    padding: 7px 10px 8px;
  }

  section + section {
    border-top: 1px solid var(--bg-light);
  }

  h2 {
    color: var(--fg);
    font-size: 1rem;
    font-weight: 700;
    line-height: 1.3;
    padding: 2px 8px 4px;
  }

  .page {
    align-items: baseline;
    border-radius: 4px;
    color: color-mix(in srgb, var(--fg) 82%, var(--bg-medium));
    display: flex;
    gap: 8px;
    justify-content: space-between;
    line-height: 1.3;
    padding: 3px 8px 3px 18px;
    text-align: left;
    width: 100%;
  }

  .page:hover {
    background: color-mix(in srgb, var(--bg-light) 55%, transparent);
  }

  .page.active {
    background: var(--bg-dark);
    color: var(--fg);
    font-weight: 600;
  }

  .page.quiet {
    opacity: 0.4;
  }

  .page:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -2px;
  }

  .on {
    color: var(--green, #9ece6a);
    font-size: 0.846rem;
    font-weight: 400;
  }

  main {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
    padding: 22px 28px 32px;
  }

  h1 {
    color: var(--fg);
    font-size: 1.538rem;
    font-weight: 650;
    line-height: 1.25;
    margin-bottom: 16px;
  }

  .note {
    background: color-mix(in srgb, var(--accent) 14%, transparent);
    border-radius: 6px;
    color: var(--fg);
    line-height: 1.5;
    margin-bottom: 16px;
    padding: 8px 12px;
  }

  ul {
    list-style: none;
    margin: 0 -12px;
  }

  li {
    border-radius: 6px;
    column-gap: 16px;
    cursor: pointer;
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    padding: 9px 12px;
  }

  li.chosen {
    background: var(--bg-dark);
  }

  .hit {
    color: var(--fg);
    font-weight: 600;
  }

  .where {
    color: var(--fg-dim);
    font-size: 0.923rem;
    text-align: right;
  }

  .said,
  .needs {
    font-size: 0.923rem;
    grid-column: 1 / -1;
    line-height: 1.45;
    margin-top: 2px;
  }

  .said {
    -webkit-box-orient: vertical;
    color: var(--fg-dim);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    overflow: hidden;
  }

  .needs {
    color: var(--yellow, #e0af68);
  }

  @media (max-width: 720px) {
    nav {
      width: 176px;
    }

    main {
      padding: 18px 18px 28px;
    }
  }
</style>
