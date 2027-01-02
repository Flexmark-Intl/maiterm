<script lang="ts">
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { modLabel } from '$lib/utils/platform';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';
  import PrefToggle from './PrefToggle.svelte';
</script>

<PrefSection heading="Tab bar">
  <PrefSelect
    id="tab-button-style"
    value={preferencesStore.tabButtonStyle}
    options={[
      { value: 'hover', label: 'On hover' },
      { value: 'always', label: 'Always' },
      { value: 'modifier', label: `While holding ${modLabel}` },
      { value: 'never', label: 'Never' },
    ]}
    onchange={(v) => preferencesStore.setTabButtonStyle(v)}
  />
  <PrefToggle id="group-active-tabs" on={preferencesStore.groupActiveTabs} onchange={(v) => preferencesStore.setGroupActiveTabs(v)} />
  <PrefToggle id="drag-to-split" on={preferencesStore.dragToSplit} onchange={(v) => preferencesStore.setDragToSplit(v)} />
</PrefSection>

<PrefSection heading="Sidebar">
  <PrefSelect
    id="workspace-sort"
    value={preferencesStore.workspaceSortOrder}
    options={[
      { value: 'default', label: 'Your own (drag and drop)' },
      { value: 'alphabetical', label: 'Alphabetical' },
      { value: 'recent_activity', label: 'Most recent activity' },
    ]}
    onchange={(v) => preferencesStore.setWorkspaceSortOrder(v)}
  />
  <PrefToggle id="show-tab-count" on={preferencesStore.showWorkspaceTabCount} onchange={(v) => preferencesStore.setShowWorkspaceTabCount(v)} />
</PrefSection>

<PrefSection heading="Suspending">
  <PrefSelect
    id="auto-suspend"
    value={preferencesStore.autoSuspendMinutes}
    options={[
      { value: 0, label: 'Disabled' },
      { value: 15, label: '15 minutes' },
      { value: 30, label: '30 minutes' },
      { value: 60, label: '1 hour' },
    ]}
    onchange={(v) => preferencesStore.setAutoSuspendMinutes(v)}
  />
</PrefSection>

<PrefSection heading="Duplicating" intro={`What a copy takes with it when you duplicate a tab or split a pane ({mod}+D).`}>
  <PrefToggle id="clone-cwd" on={preferencesStore.cloneCwd} onchange={(v) => preferencesStore.setCloneCwd(v)} />
  <PrefToggle id="clone-scrollback" on={preferencesStore.cloneScrollback} onchange={(v) => preferencesStore.setCloneScrollback(v)} />
  <PrefToggle id="clone-ssh" on={preferencesStore.cloneSsh} onchange={(v) => preferencesStore.setCloneSsh(v)} />
  <PrefToggle id="clone-history" on={preferencesStore.cloneHistory} onchange={(v) => preferencesStore.setCloneHistory(v)} />
  <PrefToggle id="clone-notes" on={preferencesStore.cloneNotes} onchange={(v) => preferencesStore.setCloneNotes(v)} />
  <PrefToggle id="clone-auto-resume" on={preferencesStore.cloneAutoResume} onchange={(v) => preferencesStore.setCloneAutoResume(v)} />
  <PrefToggle id="clone-variables" on={preferencesStore.cloneVariables} onchange={(v) => preferencesStore.setCloneVariables(v)} />
  <PrefToggle id="number-duplicated-tabs" on={preferencesStore.numberDuplicatedTabs} onchange={(v) => preferencesStore.setNumberDuplicatedTabs(v)} />
</PrefSection>
