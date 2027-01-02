<script lang="ts">
  /** A setting that is on or off. */
  import type { Snippet } from 'svelte';
  import { setting, type SettingId } from '$lib/preferences/catalog';
  import PrefRow from './PrefRow.svelte';
  import PrefSwitch from './PrefSwitch.svelte';

  interface Props {
    id: SettingId;
    on: boolean;
    onchange: (on: boolean) => unknown;
    hint?: string;
    /** Its value is kept but can't take effect yet, so it shows off and can't be changed. */
    inert?: boolean;
    disabled?: boolean;
    extra?: Snippet;
  }

  let { id, on, onchange, hint, inert = false, disabled = false, extra }: Props = $props();
</script>

<PrefRow {id} {hint} {inert} {extra}>
  <PrefSwitch {id} {on} {onchange} disabled={disabled || inert} label={setting(id).label} />
</PrefRow>
