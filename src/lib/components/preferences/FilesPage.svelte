<script lang="ts">
  /** Files (docs/file-tree.md §16): the human's view settings. None is in preference_meta: agents
   *  get purpose-built tools instead. */
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import PrefNumber from './PrefNumber.svelte';
  import PrefRow from './PrefRow.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';
  import PrefToggle from './PrefToggle.svelte';
</script>

<PrefSection heading="Files column">
  <PrefToggle id="ft-enabled" on={preferencesStore.fileTreeEnabled} onchange={(v) => preferencesStore.setFileTreeEnabled(v)} />
  <PrefToggle id="ft-follow" on={preferencesStore.fileTreeFollow} onchange={(v) => preferencesStore.setFileTreeFollow(v)} />
  <PrefToggle id="ft-reveal" on={preferencesStore.fileTreeAutoReveal} onchange={(v) => preferencesStore.setFileTreeAutoReveal(v)} />
  <PrefToggle id="ft-preview" on={preferencesStore.fileTreePreviewTabs} onchange={(v) => preferencesStore.setFileTreePreviewTabs(v)} />
</PrefSection>

<PrefSection heading="What’s shown">
  <PrefToggle id="ft-hidden" on={preferencesStore.fileTreeShowHidden} onchange={(v) => preferencesStore.setFileTreeShowHidden(v)} />
  <PrefToggle id="ft-ignored" on={preferencesStore.fileTreeShowIgnored} onchange={(v) => preferencesStore.setFileTreeShowIgnored(v)} />
  <PrefToggle id="ft-git" on={preferencesStore.fileTreeGit} onchange={(v) => preferencesStore.setFileTreeGit(v)} />
  <PrefToggle id="ft-baselines" on={preferencesStore.fileTreeTurnBaselines} onchange={(v) => preferencesStore.setFileTreeTurnBaselines(v)} />
  <PrefRow id="ft-exclude" stacked>
    <textarea
      id="ft-exclude"
      class="pref-input pref-mono"
      rows="4"
      placeholder={'*.log\nbuild/'}
      spellcheck="false"
      value={preferencesStore.fileTreeExclude.join('\n')}
      onchange={(e) => preferencesStore.setFileTreeExclude(e.currentTarget.value.split('\n').map((l) => l.trim()).filter(Boolean))}
    ></textarea>
  </PrefRow>
</PrefSection>

<PrefSection heading="Look and keys">
  <PrefSelect
    id="ft-density"
    value={preferencesStore.fileTreeDensity}
    options={[
      { value: 'compact', label: 'Compact' },
      { value: 'normal', label: 'Normal' },
      { value: 'comfortable', label: 'Comfortable' },
    ]}
    onchange={(v) => preferencesStore.setFileTreeDensity(v)}
  />
  <PrefSelect
    id="ft-icons"
    value={preferencesStore.fileTreeIcons}
    options={[
      { value: 'color', label: 'Color' },
      { value: 'mono', label: 'Monochrome' },
    ]}
    onchange={(v) => preferencesStore.setFileTreeIcons(v)}
  />
  <PrefNumber id="ft-sticky" value={preferencesStore.fileTreeStickyMax} min={0} max={10} fallback={0} onchange={(v) => preferencesStore.setFileTreeStickyMax(v)} />
  <PrefToggle id="ft-vim" on={preferencesStore.fileTreeVimKeys} onchange={(v) => preferencesStore.setFileTreeVimKeys(v)} />
</PrefSection>
