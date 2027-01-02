<script lang="ts" generics="T extends string | number">
  /** A setting picked from a list. */
  import type { Snippet } from 'svelte';
  import type { SettingId } from '$lib/preferences/catalog';
  import PrefRow from './PrefRow.svelte';

  interface Props {
    id: SettingId;
    value: T;
    options: readonly { value: T; label: string }[];
    onchange: (value: T) => unknown;
    hint?: string;
    disabled?: boolean;
    /** Beside the list: a preview button. */
    beside?: Snippet;
  }

  let { id, value, options, onchange, hint, disabled = false, beside }: Props = $props();

  /** A saved value the list doesn't offer is shown as it is, never as a blank. */
  const shown = $derived(
    options.some((o) => o.value === value) ? options : [{ value, label: String(value) }, ...options],
  );
</script>

<PrefRow {id} {hint}>
  <select
    {id}
    class="pref-input"
    {value}
    {disabled}
    onchange={(e) => {
      const picked = shown[e.currentTarget.selectedIndex];
      if (picked) void onchange(picked.value);
    }}
  >
    {#each shown as o (o.value)}
      <option value={o.value}>{o.label}</option>
    {/each}
  </select>
  {@render beside?.()}
</PrefRow>

<style>
  select {
    min-width: 140px;
  }
</style>
