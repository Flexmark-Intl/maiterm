<script lang="ts">
  import { preferencesStore } from '$lib/stores/preferences.svelte';
  import PrefSection from './PrefSection.svelte';
  import PrefToggle from './PrefToggle.svelte';
</script>

<p class="pref-note lead">
  Connects each agent’s CLI to maiTerm: it can open files, show diffs and use maiTerm’s tools.
  Changes here take effect after a restart.
</p>

<PrefSection heading="Claude Code">
  <PrefToggle id="claude-code-ide" on={preferencesStore.claudeCodeIde} onchange={(v) => preferencesStore.setClaudeCodeIde(v)} />
  {#if preferencesStore.claudeCodeIde}
    <PrefToggle id="claude-code-hooks" on={preferencesStore.claudeCodeHooks} onchange={(v) => preferencesStore.setClaudeCodeHooks(v)} />
    {#if preferencesStore.claudeCodeHooks}
      <PrefToggle id="claude-code-auto-resume" on={preferencesStore.claudeCodeAutoResume} onchange={(v) => preferencesStore.setClaudeCodeAutoResume(v)} />
    {/if}
    <PrefToggle id="claude-code-ide-ssh" on={preferencesStore.claudeCodeIdeSsh} onchange={(v) => preferencesStore.setClaudeCodeIdeSsh(v)} />
  {/if}
</PrefSection>

<PrefSection heading="Codex">
  <PrefToggle id="codex-ide" on={preferencesStore.codexIde} onchange={(v) => preferencesStore.setCodexIde(v)} />
  {#if preferencesStore.codexIde}
    <PrefToggle id="codex-hooks" on={preferencesStore.codexHooks} onchange={(v) => preferencesStore.setCodexHooks(v)} />
    {#if preferencesStore.codexHooks}
      <PrefToggle id="codex-auto-resume" on={preferencesStore.codexAutoResume} onchange={(v) => preferencesStore.setCodexAutoResume(v)} />
      <PrefToggle id="codex-hooks-bypass-trust" on={preferencesStore.codexHooksBypassTrust} onchange={(v) => preferencesStore.setCodexHooksBypassTrust(v)} />
    {/if}
    <PrefToggle id="codex-ide-ssh" on={preferencesStore.codexIdeSsh} onchange={(v) => preferencesStore.setCodexIdeSsh(v)} />
  {/if}
</PrefSection>

<PrefSection heading="Antigravity">
  <PrefToggle id="gemini-ide" on={preferencesStore.geminiIde} onchange={(v) => preferencesStore.setGeminiIde(v)} />
  {#if preferencesStore.geminiIde}
    <PrefToggle id="gemini-hooks" on={preferencesStore.geminiHooks} onchange={(v) => preferencesStore.setGeminiHooks(v)} />
    {#if preferencesStore.geminiHooks}
      <PrefToggle id="gemini-auto-resume" on={preferencesStore.geminiAutoResume} onchange={(v) => preferencesStore.setGeminiAutoResume(v)} />
    {/if}
    <PrefToggle id="gemini-ide-ssh" on={preferencesStore.geminiIdeSsh} onchange={(v) => preferencesStore.setGeminiIdeSsh(v)} />
  {/if}
</PrefSection>

<style>
  .lead {
    margin: 0 0 16px;
  }
</style>
