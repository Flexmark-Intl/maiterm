<!--
  Agent-written text about a task (a blocker's question, a note), with any task the agent
  named by its id shown by its title instead. The human never sees task ids anywhere else.
  `of` is the task the text belongs to: the ids are looked up in its project.

  Selectable, and web addresses in it are links (opened in the browser by the app-wide handler,
  `utils/externalLinks.ts`). Pass `links={false}` where the text sits inside a button: a link
  can't go there, and the button's own click is what the human means.
-->
<script lang="ts">
  import { tasksStore } from '$lib/stores/tasks.svelte';
  import { taskTextParts } from '$lib/tasks/model';
  import Tooltip from '$lib/components/Tooltip.svelte';
  import LinkedText from '$lib/components/LinkedText.svelte';

  interface Props {
    text: string;
    of: string;
    links?: boolean;
  }

  let { text, of, links = true }: Props = $props();

  const parts = $derived.by(() => {
    const ws = tasksStore.findAnywhere(of)?.workspaceId;
    return taskTextParts(text, ws ? tasksStore.forWorkspace(ws) : []);
  });
</script>

<span class="task-text" class:selectable={links}>{#each parts as p, i (i)}{#if 'task' in p}<Tooltip text="Task · {p.task.status}"><span class="ref">“{p.task.title}”</span></Tooltip>{:else if links}<LinkedText text={p.text} />{:else}{p.text}{/if}{/each}</span>

<style>
  .ref {
    color: var(--accent);
  }
</style>
