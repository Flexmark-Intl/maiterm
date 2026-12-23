<script lang="ts">
  /** "Ask to resume agents on quit" (docs/follow-ups.md §6.4): shown in one window when the human
   *  quits from the menu while agents are working, or some haven't been told to carry on yet. Closing it cancels the quit. */
  import * as commands from '$lib/tauri/commands';
  import Button from '$lib/components/ui/Button.svelte';
  import { error as logError } from '@tauri-apps/plugin-log';

  interface Props {
    /** Agents that would carry on; 0 is closed. */
    count: number;
    onclose: () => void;
  }

  let { count, onclose }: Props = $props();

  let dialogEl = $state<HTMLDivElement | null>(null);

  // On the frame, not `autofocus`: see CLAUDE.md, "Svelte's autofocus is not focus".
  $effect(() => {
    if (count === 0) return;
    const frame = requestAnimationFrame(() => dialogEl?.querySelector<HTMLButtonElement>('[data-default] button')?.focus());
    return () => cancelAnimationFrame(frame);
  });

  function quit(resume: boolean) {
    onclose();
    commands.quitApp(resume).catch((e) => logError(`quit_app failed: ${e}`));
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key !== 'Escape') return;
    e.preventDefault();
    e.stopPropagation();
    onclose();
  }
</script>

{#if count > 0}
  <!-- svelte-ignore a11y_no_static_element_interactions a11y_click_events_have_key_events -->
  <div class="backdrop" onclick={(e) => { if (e.target === e.currentTarget) onclose(); }} {onkeydown}>
    <div class="modal" bind:this={dialogEl} role="dialog" aria-modal="true" aria-labelledby="quit-resume-title" tabindex="-1">
      <h2 id="quit-resume-title">{count === 1 ? '1 agent has unfinished work' : `${count} agents have unfinished work`}</h2>
      <p>Should {count === 1 ? 'it' : 'they'} carry on when maiTerm starts again?</p>
      <div class="buttons">
        <Button variant="secondary" onclick={onclose}>Cancel</Button>
        <span class="spacer"></span>
        <Button variant="secondary" onclick={() => quit(false)}>Quit, don’t resume</Button>
        <span data-default><Button variant="primary" onclick={() => quit(true)}>Quit and resume</Button></span>
      </div>
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    background: rgba(0, 0, 0, 0.6);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 1000;
  }

  .modal {
    background: var(--bg-medium);
    border: 1px solid var(--bg-light);
    border-radius: 10px;
    width: 440px;
    padding: 18px 20px;
    box-shadow: 0 8px 32px rgba(0, 0, 0, 0.4);
    outline: none;
  }

  h2 {
    margin: 0 0 6px;
    font-size: 1.154rem;
    font-weight: 600;
    color: var(--fg);
  }

  p {
    margin: 0 0 18px;
    color: var(--fg-dim);
  }

  .buttons {
    display: flex;
    align-items: center;
    gap: 8px;
  }

  .spacer { flex: 1; }
</style>
