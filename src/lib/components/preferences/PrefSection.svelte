<script lang="ts">
  /** One section of a Preferences page: its heading, and the settings under it.
   *
   *  The headings are the thing you scan a page by, so they get a column of their own: running
   *  down one short list of bold names, with a line between sections, instead of picking them out
   *  from among the settings. In a narrow window they move above their settings. Every page's
   *  headings come from here, so their style is this file's alone. */
  import type { Snippet } from 'svelte';
  import RichText from './RichText.svelte';

  interface Props {
    heading: string;
    /** A line about the whole section, for what belongs to no single setting. */
    intro?: string;
    children: Snippet;
  }

  let { heading, intro, children }: Props = $props();
</script>

<section>
  <h3>{heading}</h3>
  <div class="settings">
    {#if intro}<p class="intro"><RichText text={intro} /></p>{/if}
    {@render children()}
  </div>
</section>

<style>
  section {
    border-top: 1px solid var(--bg-light);
    display: grid;
    gap: 6px 24px;
    grid-template-columns: 138px minmax(0, 1fr);
    padding: 16px 0 18px;
  }

  h3 {
    color: var(--fg);
    font-size: 1.077rem;
    font-weight: 650;
    line-height: 1.35;
    margin: 0;
    overflow-wrap: break-word;
  }

  .settings {
    display: flex;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
  }

  .intro {
    color: var(--fg-dim);
    font-size: 0.923rem;
    line-height: 1.5;
    margin: 0;
    max-width: 64ch;
  }

  /* By the window, not a container query: that would make the page the frame its dialogs and
     tooltips are positioned in. */
  @media (max-width: 800px) {
    section {
      grid-template-columns: minmax(0, 1fr);
      row-gap: 12px;
    }
  }
</style>
