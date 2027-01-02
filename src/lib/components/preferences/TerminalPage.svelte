<script module lang="ts">
  import { detectWindowsShells } from '$lib/tauri/commands';
  import { lookup } from '$lib/preferences/lookup';

  const installedShells = lookup(detectWindowsShells);
</script>

<script lang="ts">
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { openClaudeSetup } from '$lib/tauri/commands';
  import type { ShellInfo } from '$lib/tauri/types';
  import { altLabel, isWindows, modLabel } from '$lib/utils/platform';
  import { setting } from '$lib/preferences/catalog';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';
  import PrefToggle from './PrefToggle.svelte';

  let shells = $state<ShellInfo[] | null>(null);
  if (isWindows()) {
    installedShells()
      .then((found) => (shells = found))
      .catch(() => {});
  }
  const shellPath = $derived(shells?.find((s) => s.id === preferencesStore.windowsShell)?.path);

  const DEFAULT_PATTERNS = ['\\u@\\h:\\d\\p', '\\h \\u[\\d]\\p', '[\\u@\\h \\d]\\p', 'PS \\d>', '\\d>'];

  function setPattern(index: number, value: string) {
    void preferencesStore.setPromptPatterns(preferencesStore.promptPatterns.map((p, i) => (i === index ? value : p)));
  }

  const linkHint = $derived(
    setting('file-link-action').hint +
      (preferencesStore.fileLinkAction === 'modifier_click'
        ? ' Hold {mod} and click to open.'
        : preferencesStore.fileLinkAction === 'alt_click'
          ? ' Hold {alt} and click to open.'
          : ''),
  );
</script>

<PrefSection heading="Scrollback">
  <PrefSelect
    id="scrollback"
    value={preferencesStore.scrollbackLimit}
    options={[
      { value: 1000, label: '1,000 lines' },
      { value: 3000, label: '3,000 lines (default)' },
      { value: 5000, label: '5,000 lines' },
      { value: 10000, label: '10,000 lines' },
      { value: 0, label: 'Unlimited' },
    ]}
    onchange={(v) => preferencesStore.setScrollbackLimit(v)}
  />
</PrefSection>

<PrefSection heading="Composer">
  <PrefToggle id="composer-default-open" on={preferencesStore.composerDefaultOpen} onchange={(v) => preferencesStore.setComposerDefaultOpen(v)} />
</PrefSection>

<PrefSection heading="Rendering">
  <PrefSelect
    id="terminal-renderer"
    value={preferencesStore.terminalRenderer}
    options={[
      { value: 'dom', label: 'DOM (default)' },
      { value: 'canvas', label: 'Canvas (GPU)' },
    ]}
    onchange={(v) => preferencesStore.setTerminalRenderer(v)}
  />
</PrefSection>

{#if isWindows()}
  <PrefSection heading="Shell">
    <PrefSelect
      id="windows-shell"
      value={preferencesStore.windowsShell}
      disabled={!shells?.length}
      options={shells?.length
        ? [{ value: 'auto', label: 'Automatic (Git Bash when installed)' }, ...shells.map((s) => ({ value: s.id, label: s.name }))]
        : [{ value: preferencesStore.windowsShell, label: '…' }]}
      onchange={(v) => preferencesStore.setWindowsShell(v)}
    />
    {#if shellPath}<p class="pref-note selectable">{shellPath}</p>{/if}
    <PrefRow id="claude-setup" unlabelled>
      <button class="pref-button" onclick={() => void openClaudeSetup()}>Check Claude setup…</button>
    </PrefRow>
  </PrefSection>
{/if}

<PrefSection heading="Shell integration">
  <PrefToggle id="shell-title" on={preferencesStore.shellTitleIntegration} onchange={(v) => preferencesStore.setShellTitleIntegration(v)} />
  <PrefToggle id="shell-integration" on={preferencesStore.shellIntegration} onchange={(v) => preferencesStore.setShellIntegration(v)} />
</PrefSection>

<PrefSection heading="File links">
  <PrefSelect
    id="file-link-action"
    value={preferencesStore.fileLinkAction}
    hint={linkHint}
    options={[
      { value: 'click', label: 'Click opens file' },
      { value: 'modifier_click', label: `${modLabel}+Click opens file` },
      { value: 'alt_click', label: `${altLabel}+Click opens file` },
      { value: 'disabled', label: 'Disabled' },
    ]}
    onchange={(v) => preferencesStore.setFileLinkAction(v)}
  />
</PrefSection>

<PrefSection heading="Prompt patterns">
  <PrefRow id="prompt-patterns" unlabelled stacked>
    <ul>
      {#each preferencesStore.promptPatterns as pattern, i}
        <li>
          <input
            type="text"
            class="pref-input pref-mono"
            aria-label="Prompt pattern {i + 1}"
            value={pattern}
            placeholder={'e.g. \\h \\u[\\d]\\p'}
            spellcheck="false"
            onchange={(e) => setPattern(i, e.currentTarget.value)}
          />
          <Tooltip text="Remove pattern">
            <button
              class="remove"
              aria-label="Remove pattern {i + 1}"
              onclick={() => preferencesStore.setPromptPatterns(preferencesStore.promptPatterns.filter((_, at) => at !== i))}
            >&times;</button>
          </Tooltip>
        </li>
      {/each}
    </ul>
    <div class="actions">
      <button class="pref-button" onclick={() => preferencesStore.setPromptPatterns([...preferencesStore.promptPatterns, ''])}>Add pattern</button>
      <button class="pref-button" onclick={() => preferencesStore.setPromptPatterns([...DEFAULT_PATTERNS])}>Reset to defaults</button>
    </div>
  </PrefRow>
</PrefSection>

<style>
  ul {
    display: flex;
    flex-direction: column;
    gap: 6px;
    list-style: none;
  }

  li {
    display: flex;
    gap: 6px;
  }

  li input {
    flex: 1;
    min-width: 0;
  }

  .remove {
    border-radius: 4px;
    color: var(--fg-dim);
    font-size: 1.077rem;
    height: 24px;
    width: 24px;
  }

  .remove:hover {
    background: var(--bg-light);
    color: var(--fg);
  }

  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
</style>
