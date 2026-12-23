<script lang="ts">
  import { restoreQueue } from '$lib/stores/restoreQueue.svelte';
  import { followUpsStore } from '$lib/stores/followUps.svelte';

  /** A couple of tabs come back before this could be read. */
  const MIN_TABS = 3;
  const pct = $derived(restoreQueue.total > 0 ? (restoreQueue.done / restoreQueue.total) * 100 : 0);
  const resuming = $derived(followUpsStore.resumingCount);
</script>

{#if restoreQueue.total >= MIN_TABS}
  <div class="restore">
    <div class="row">
      <span class="text">Restoring tabs {restoreQueue.done} / {restoreQueue.total}</span>
      {#if restoreQueue.stoppable}
        <button class="stop" onclick={() => restoreQueue.stop()}>Stop</button>
      {/if}
    </div>
    <div
      class="track"
      role="progressbar"
      aria-label="Restoring tabs"
      aria-valuemin="0"
      aria-valuemax={restoreQueue.total}
      aria-valuenow={restoreQueue.done}
    >
      <div class="fill" style="width: {pct}%"></div>
    </div>
  </div>
{/if}
{#if resuming > 0}
  <div class="restore">
    <div class="row last">
      <span class="text">Resuming {resuming} working {resuming === 1 ? 'agent' : 'agents'}</span>
      <button class="stop" aria-label="Stop resuming agents" onclick={() => followUpsStore.stopResuming()}>Stop</button>
    </div>
  </div>
{/if}

<style>
  .restore {
    border-top: 1px solid var(--bg-light);
    padding: 6px 10px 8px;
  }

  .row {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 4px;
  }

  .row.last { margin-bottom: 0; }

  .text {
    flex: 1;
    font-size: 0.846rem;
    color: var(--fg-dim);
    font-variant-numeric: tabular-nums;
  }

  .stop {
    background: none;
    border: none;
    padding: 1px 4px;
    border-radius: 3px;
    font-size: 0.846rem;
    color: var(--accent);
    cursor: pointer;
  }

  .stop:hover { background: var(--bg-light); }
  .stop:focus-visible { outline: 2px solid var(--accent); }

  .track {
    height: 3px;
    background: var(--bg-dark);
    border-radius: 2px;
    overflow: hidden;
  }

  .fill {
    height: 100%;
    background: var(--accent);
    transition: width 0.2s ease;
  }
</style>
