<script lang="ts">
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import PrefNumber from './PrefNumber.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefToggle from './PrefToggle.svelte';
</script>

<PrefSection heading="Tasks">
  <PrefToggle id="tasks-enabled" on={preferencesStore.tasksEnabled} onchange={(v) => preferencesStore.setTasksEnabled(v)} />
</PrefSection>

<PrefSection heading="Workspace stack">
  <PrefToggle id="stack-enabled" on={preferencesStore.stackEnabled} onchange={(v) => preferencesStore.setStackEnabled(v)} />
</PrefSection>

<PrefSection
  heading="Mesh limits"
  intro={'In a Mesh Workspace every agent can talk to every other, in topic threads, with no limits unless you set one here. Set one if you want maiTerm to pause agents that keep answering each other. Resume or finish a paused topic from the cockpit ({mod}+Shift+M).'}
>
  <PrefNumber
    id="mesh-soft-cap"
    value={preferencesStore.meshSoftCap}
    min={0}
    max={1000}
    fallback={0}
    hint={preferencesStore.meshSoftCap === 0
      ? 'Turns. 0 is off: topics never pause on their turn count.'
      : `Turns. Resuming a topic gives it another ${preferencesStore.meshSoftCap}.`}
    onchange={(v) => preferencesStore.setMeshSoftCap(v)}
  />
  <PrefNumber
    id="mesh-hard-cap"
    value={preferencesStore.meshHardCap}
    min={0}
    max={10000}
    step={5}
    fallback={0}
    hint={preferencesStore.meshHardCap === 0
      ? 'Turns. 0 is off: there is no last turn.'
      : 'Turns. A topic stopped here can’t be resumed, only completed.'}
    onchange={(v) => preferencesStore.setMeshHardCap(v)}
  />
  <PrefNumber
    id="mesh-ttl"
    value={preferencesStore.meshTopicTtlMinutes}
    min={0}
    max={1440}
    step={5}
    fallback={0}
    hint={preferencesStore.meshTopicTtlMinutes === 0
      ? 'Minutes. 0 is off: topics never pause on age.'
      : 'Minutes since it started, or was last resumed.'}
    onchange={(v) => preferencesStore.setMeshTopicTtlMinutes(v)}
  />
</PrefSection>
