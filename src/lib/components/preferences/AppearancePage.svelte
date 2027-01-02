<script lang="ts">
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { builtinThemes, getTheme, isBuiltinTheme } from '$lib/themes';
  import { FONT_OPTIONS } from '$lib/preferences/fonts';
  import type { CursorStyle } from '$lib/tauri/types';
  import ThemeEditor from '$lib/components/ThemeEditor.svelte';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import PrefNumber from './PrefNumber.svelte';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';
  import PrefToggle from './PrefToggle.svelte';

  const CURSORS: { value: CursorStyle; label: string }[] = [
    { value: 'block', label: 'Block' },
    { value: 'underline', label: 'Underline' },
    { value: 'bar', label: 'Bar' },
  ];

  const themes = $derived([...builtinThemes, ...preferencesStore.customThemes]);
  const current = $derived(getTheme(preferencesStore.theme, preferencesStore.customThemes));

  function createTheme() {
    const theme = { ...structuredClone($state.snapshot(current)), id: `custom-${crypto.randomUUID()}`, name: `Custom ${current.name}` };
    void preferencesStore.addCustomTheme(theme);
    void preferencesStore.setTheme(theme.id);
  }
</script>

<PrefSection heading="Theme">
  <div class="themes" data-setting="theme" role="group" aria-label="Theme">
    {#each themes as t (t.id)}
      <div class="theme" class:active={preferencesStore.theme === t.id}>
        <button class="pick" aria-pressed={preferencesStore.theme === t.id} onclick={() => preferencesStore.setTheme(t.id)}>
          <span class="bars">
            {#each ['background', 'red', 'green', 'yellow', 'blue', 'magenta', 'cyan'] as const as color}
              <span style:background={t.terminal[color]}></span>
            {/each}
          </span>
          <span class="name">{t.name}</span>
        </button>
        {#if !isBuiltinTheme(t.id)}
          <span class="delete">
            <Tooltip text="Delete this theme">
              <button aria-label="Delete {t.name}" onclick={() => preferencesStore.deleteCustomTheme(t.id)}>&times;</button>
            </Tooltip>
          </span>
        {/if}
      </div>
    {/each}
    <button class="new" onclick={createTheme}>
      <span class="plus">+</span>
      <span class="name">New from this one</span>
    </button>
  </div>
  <div data-setting="theme-colors">
    <ThemeEditor theme={current} />
  </div>
</PrefSection>

<PrefSection heading="Interface">
  <PrefNumber id="ui-font-size" value={preferencesStore.uiFontSize} min={10} max={20} fallback={13} onchange={(v) => preferencesStore.setUiFontSize(v)} />
</PrefSection>

<PrefSection heading="Terminal text">
  <PrefSelect id="font-family" value={preferencesStore.fontFamily} options={FONT_OPTIONS} onchange={(v) => preferencesStore.setFontFamily(v)} />
  <PrefNumber id="font-size" value={preferencesStore.fontSize} min={10} max={24} fallback={13} onchange={(v) => preferencesStore.setFontSize(v)} />
</PrefSection>

<PrefSection heading="Cursor">
  <PrefRow id="cursor-style" unlabelled>
    <div class="radios" role="radiogroup" aria-labelledby="cursor-style-label">
      {#each CURSORS as c (c.value)}
        <label>
          <input
            type="radio"
            name="cursor-style"
            value={c.value}
            checked={preferencesStore.cursorStyle === c.value}
            onchange={() => preferencesStore.setCursorStyle(c.value)}
          />
          {c.label}
        </label>
      {/each}
    </div>
  </PrefRow>
  <PrefToggle id="cursor-blink" on={preferencesStore.cursorBlink} onchange={(v) => preferencesStore.setCursorBlink(v)} />
</PrefSection>

<style>
  .themes {
    display: grid;
    gap: 8px;
    grid-template-columns: repeat(auto-fill, minmax(132px, 1fr));
  }

  .theme {
    position: relative;
  }

  .pick,
  .new {
    background: var(--bg-dark);
    border: 2px solid transparent;
    border-radius: 6px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    height: 100%;
    padding: 8px;
    transition: border-color 0.15s;
    width: 100%;
  }

  .pick:hover {
    border-color: var(--bg-light);
  }

  .active .pick {
    border-color: var(--accent);
  }

  .bars {
    border-radius: 3px;
    display: flex;
    gap: 2px;
    height: 20px;
    overflow: hidden;
  }

  .bars span {
    flex: 1;
  }

  .name {
    color: var(--fg-dim);
    font-size: 0.846rem;
    overflow-wrap: anywhere;
    text-align: center;
  }

  .active .name {
    color: var(--fg);
  }

  .delete {
    opacity: 0;
    position: absolute;
    right: 5px;
    top: 5px;
    transition: opacity 0.15s;
  }

  .theme:hover .delete,
  .delete:focus-within {
    opacity: 1;
  }

  .delete button {
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 50%;
    color: var(--fg-dim);
    height: 18px;
    line-height: 1;
    padding: 0;
    width: 18px;
  }

  .delete button:hover {
    border-color: var(--red, #f7768e);
    color: var(--red, #f7768e);
  }

  .new {
    align-items: center;
    background: transparent;
    border: 2px dashed var(--bg-light);
    justify-content: center;
  }

  .new:hover {
    border-color: var(--accent);
  }

  .plus {
    color: var(--fg-dim);
    font-size: 1.6rem;
    height: 20px;
    line-height: 20px;
  }

  .radios {
    display: flex;
    flex-wrap: wrap;
    gap: 6px 16px;
  }

  .radios label {
    align-items: center;
    cursor: pointer;
    display: flex;
    gap: 5px;
  }

  .radios input {
    accent-color: var(--accent);
    cursor: pointer;
  }
</style>
