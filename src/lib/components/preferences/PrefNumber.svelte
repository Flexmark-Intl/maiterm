<script lang="ts">
  /** A number with − and + beside it. The store clamps what it is given to its own limits. */
  import { setting, type SettingId } from '$lib/preferences/catalog';
  import PrefRow from './PrefRow.svelte';

  interface Props {
    id: SettingId;
    value: number;
    min: number;
    max: number;
    step?: number;
    /** What an emptied field means. */
    fallback: number;
    onchange: (value: number) => unknown;
    hint?: string;
  }

  let { id, value, min, max, step = 1, fallback, onchange, hint }: Props = $props();

  async function typed(input: HTMLInputElement) {
    const n = parseInt(input.value, 10);
    await onchange(Number.isNaN(n) ? fallback : n);
    // A number past the limit is clamped to the value already shown: nothing changes, so the
    // field has to be put right by hand.
    input.value = String(value);
  }
</script>

<PrefRow {id} {hint}>
  <div class="number">
    <button type="button" aria-label="Less: {setting(id).label}" onclick={() => onchange(value - step)}>−</button>
    <input {id} type="number" {min} {max} {value} onchange={(e) => void typed(e.currentTarget)} />
    <button type="button" aria-label="More: {setting(id).label}" onclick={() => onchange(value + step)}>+</button>
  </div>
</PrefRow>

<style>
  .number {
    border: 1px solid var(--bg-light);
    border-radius: 4px;
    display: flex;
    overflow: hidden;
  }

  .number:focus-within {
    border-color: var(--accent);
  }

  input {
    appearance: textfield;
    background: var(--bg-dark);
    border-left: 1px solid var(--bg-light);
    border-radius: 0;
    border-right: 1px solid var(--bg-light);
    box-shadow: none;
    padding: 5px 4px;
    text-align: center;
    width: 48px;
  }

  input::-webkit-inner-spin-button,
  input::-webkit-outer-spin-button {
    -webkit-appearance: none;
    margin: 0;
  }

  button {
    background: var(--bg-dark);
    color: var(--fg-dim);
    font-size: 1.077rem;
    padding: 0;
    width: 28px;
  }

  button:hover {
    background: var(--bg-light);
    color: var(--fg);
  }
</style>
