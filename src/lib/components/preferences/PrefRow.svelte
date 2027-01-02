<script lang="ts">
  /** One setting: its name and description on the left, its control on the right. Both words come
   *  from the catalogue by id, which search reads too (lib/preferences/catalog.ts). */
  import type { Snippet } from 'svelte';
  import { setting, type SettingId } from '$lib/preferences/catalog';
  import RichText from './RichText.svelte';

  interface Props {
    id: SettingId;
    /** Said instead of the catalogue's hint, when it depends on the value. */
    hint?: string;
    /** The control goes under the words, at full width: a text area, a list. */
    stacked?: boolean;
    /** It can't take effect until another setting is on: dimmed, never hidden. */
    inert?: boolean;
    /** The control is not one element with this id (a radio group, a button). */
    unlabelled?: boolean;
    /** More under the hint. */
    extra?: Snippet;
    children?: Snippet;
  }

  let { id, hint, stacked = false, inert = false, unlabelled = false, extra, children }: Props = $props();

  const entry = $derived(setting(id));
  const said = $derived(hint ?? entry.hint);
</script>

<div class="row" class:stacked class:inert data-setting={id}>
  <div class="words">
    {#if unlabelled}
      <span class="label" id="{id}-label">{entry.label}</span>
    {:else}
      <label class="label" for={id}>{entry.label}</label>
    {/if}
    {#if said}<p class="hint"><RichText text={said} /></p>{/if}
    {@render extra?.()}
  </div>
  {#if children}<div class="control">{@render children()}</div>{/if}
</div>

<style>
  .row {
    align-items: flex-start;
    display: flex;
    flex-wrap: wrap;
    gap: 8px 24px;
    justify-content: space-between;
  }

  .row.stacked {
    flex-direction: column;
  }

  .row.inert {
    opacity: 0.5;
  }

  /* Below this the words would be a thin strip beside the control, so it drops under them. */
  .words {
    flex: 1 1 15rem;
    min-width: 0;
  }

  .stacked .words,
  .stacked .control {
    flex: none;
    width: 100%;
  }

  .label {
    color: var(--fg);
    display: block;
    font-size: 1rem;
    line-height: 1.45;
  }

  .hint {
    color: var(--fg-dim);
    font-size: 0.923rem;
    line-height: 1.5;
    margin: 2px 0 0;
    max-width: 64ch;
    overflow-wrap: break-word;
  }

  .control {
    align-items: center;
    display: flex;
    flex: none;
    gap: 8px;
    max-width: 100%;
  }

  .stacked .control {
    align-items: stretch;
    flex-direction: column;
  }
</style>
