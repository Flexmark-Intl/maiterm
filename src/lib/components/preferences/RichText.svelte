<script lang="ts">
  /** A catalogue hint, drawn: `code`, **strong** and the platform's key names (rich.ts). */
  import { parseRich } from '$lib/preferences/rich';

  let { text }: { text: string } = $props();
</script>

{#each parseRich(text) as piece}{#if piece.kind === 'code'}<code>{piece.text}</code>{:else if piece.kind === 'strong'}<strong>{piece.text}</strong>{:else}{piece.text}{/if}{/each}

<style>
  code {
    background: var(--bg-dark);
    border-radius: 3px;
    font-size: 0.92em;
    overflow-wrap: anywhere;
    padding: 1px 4px;
  }

  strong {
    color: var(--fg);
    font-weight: 600;
  }
</style>
