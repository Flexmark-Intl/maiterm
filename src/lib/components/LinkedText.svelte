<!--
  Plain text with its web addresses as links. The app-wide handler (`utils/externalLinks.ts`)
  opens them in the browser; `stopPropagation` keeps a row or card under the link from also
  acting on the click. Selectable, so the address can be copied too.
-->
<script lang="ts">
  import { linkParts } from '$lib/utils/linkify';
  import { openExternal } from '$lib/utils/externalLinks';

  let { text }: { text: string } = $props();
  const parts = $derived(linkParts(text));
</script>

<span class="selectable">{#each parts as p, i (i)}{#if 'url' in p}<a class="link" href={p.url} onclick={(e) => { e.preventDefault(); e.stopPropagation(); openExternal(p.url); }} rel="noreferrer">{p.url}</a>{:else}{p.text}{/if}{/each}</span>

<style>
  .link {
    color: var(--accent);
    cursor: pointer;
    overflow-wrap: anywhere;
    text-decoration: underline;
    text-decoration-color: color-mix(in srgb, var(--accent) 45%, transparent);
    text-underline-offset: 2px;
  }
  .link:hover { text-decoration-color: var(--accent); }
</style>
