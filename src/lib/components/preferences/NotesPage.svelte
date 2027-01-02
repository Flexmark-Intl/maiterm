<script lang="ts">
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import { FONT_OPTIONS } from '$lib/preferences/fonts';
  import PrefNumber from './PrefNumber.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefSelect from './PrefSelect.svelte';
  import PrefToggle from './PrefToggle.svelte';
</script>

<PrefSection heading="Text">
  <PrefSelect id="notes-font-family" value={preferencesStore.notesFontFamily} options={FONT_OPTIONS} onchange={(v) => preferencesStore.setNotesFontFamily(v)} />
  <PrefNumber id="notes-font-size" value={preferencesStore.notesFontSize} min={10} max={24} fallback={13} onchange={(v) => preferencesStore.setNotesFontSize(v)} />
  <PrefToggle id="notes-word-wrap" on={preferencesStore.notesWordWrap} onchange={(v) => preferencesStore.setNotesWordWrap(v)} />
</PrefSection>

<PrefSection heading="Closing a tab">
  <PrefToggle id="migrate-tab-notes" on={preferencesStore.migrateTabNotes} onchange={(v) => preferencesStore.setMigrateTabNotes(v)} />
</PrefSection>
