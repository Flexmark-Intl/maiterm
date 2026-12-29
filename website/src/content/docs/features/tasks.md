---
title: Tasks
description: One kanban board per project, owned by maiTerm and shared between you and your agents — seven lanes, named workstreams, real dependencies, a per-tab panel that is the order the agent works in, Auto-continue, and MCP tools every runtime can use.
---

Agents keep private to-do lists. You watch one scroll past in a terminal, and that's the whole relationship — no way to add an item, correct one, or see across a window what's actually in flight. And every runtime does it differently: Claude Code writes to an undocumented store, Codex buries a plan inside its session log, Gemini has nothing at all.

maiTerm owns that state instead. **Tasks** is one list per project that both sides read and write: your agent records what it's working on through MCP tools, you edit the same rows in a side panel, and each sees the other's changes.

## Tasks belong to the project, not to a session

A task hangs off the **workspace**, because a workspace is a project. That means the work outlives the tab that created it — a tab reload mints a new tab id, a fork mints another, and the tasks stay put and stay attributed. Move a workspace to another window and its tasks travel with it. Move a single tab to another workspace, in this window or another, and the tasks assigned to it go too, with their workstreams: a workstream of the same name in the new workspace is joined rather than duplicated. Within a window, a task waiting on one that stayed behind keeps waiting on it; moved to another window, a dependency on a task left in the old window is dropped.

A tab is the **assignee**, never the owner. Close a tab and its unfinished tasks are released to the project rather than deleted, where any tab can claim them back.

## Seven lanes

```
BACKLOG   TO-DO   ACTIVE   BLOCKED   REVIEW   DONE      DROPPED
   ^         ^                                 ^           ^
 parked    new work starts here            the flow   retracted, off the flow
```

**Backlog is a parking lot, not an inbox.** It's for next month, for future ideas, for the thing you don't want to lose but don't want to think about — and it's exempt from every "is this still in flight?" check, so a deliberately shelved item never ages into a nag. Work you actually intend to start goes in **To-do**, which is where everything new lands. The side panel labels the backlog lane **Parked** for exactly that reason.

**Dropped is retraction, not completion.** An agent that filed work it had misread used to have exactly two exits, and both lie: *Done* claims it finished — and satisfies every dependent, so a task legitimately waiting on the retracted one silently became ready work — while *Backlog* claims it was deliberately deferred, and parked rows are exempt from every staleness check, which makes it a quiet place to hide a mistake. Deletion is no answer either: it is unrecoverable, and a row someone may still want to see is exactly the one an agent shouldn't tidy away. The missing verb was never *delete*, it was **retract**.

So a dropped row **does not satisfy a dependent** — an agent cannot unblock its own task by dropping the one it was waiting on. The dependent stays blocked, and when an agent reads the board it is told which row it is waiting on and the lane that row is in, so a retraction surfaces as a real question rather than work quietly starting. It is counted separately from *Done*, because "12 done" must never include four tasks nobody did. And it is reversible: a lane, not a delete, so the card stays reachable and you can drag it back out. It sits off the flow for that reason — the steppers walk the six, and reaching *Dropped* is always a deliberate act rather than one click past *Done*.

## Dependencies

A task can declare that it's waiting on another one. A row with an unfinished prerequisite renders as **Blocked** whatever its stored lane says — unless it has already been retired to *Done* or *Dropped*, which keep their own lane. While it's held, every control that would move it is held with it: the steppers on the board, and **Start now**, **Set status** and **Park for later** in the panel's row menu. A control whose label can't move must not move the value either.

Both surfaces say **why**, in the same words: which task this one is waiting on, and the lane that task is in. That last part is the difference between "waiting on Retry queue" meaning *it's coming* and meaning *it never will* — a **dropped** prerequisite is retracted work that nobody intends to do, so the row is told plainly that it will not clear itself rather than being promised a clearance that can't arrive.

A prerequisite that was [archived along with its tab](#archiving-carries-the-work-with-the-tab) is named too, with the tab it's parked on, so it's something you can actually act on rather than a dependency on a task nobody can find.

For agents, the same edges are readable and writable one at a time: `listTasks` returns each blocker as a title, a lane and whether it's met, waiting, parked or gone, and `blocking` names what's waiting on *this* task — the thing an agent needs to know before it goes idle. Edits are incremental (`block_on` / `unblock_from`) rather than a whole-array replace, so two agents editing dependencies on the same board don't clobber each other. maiTerm refuses an unknown prerequisite and a task blocked on itself: both record an edge that reads as real and either does nothing or parks the row forever.

## When an agent stops on a question

Waiting on another task is one kind of Blocked. The other is waiting on **you** — a decision, a password only you can type, a sign-off — and that used to be a lane plus a line in the agent's chat output, which scrolled away the moment it carried on with something else.

Now an agent that stops on something only you can settle puts the question **on the task**. The task moves to Blocked carrying it, in one of three kinds:

| Shown as | Means | Comes with |
|----------|-------|------------|
| **Waiting on your decision** | You have to choose | Up to six options, the agent's recommendation marked — or none, for an answer in your own words. Some questions let you [tick several](#picking-several) |
| **Needs you** | Only you can do it: a `sudo`, a login, a payment | The exact command, when there is one, with [**Run**](#run) |
| **Waiting outside** | Something outside maiTerm: a review, CI, another person | The question says what |

The question appears on the row in the task panel, as a coloured button that opens it on [the tab's terminal](/features/loom/#on-the-terminal), as a pill in the corner of that terminal, in the [Loom](/features/loom/)'s **Decisions** queue and Weave, and on your phone in [maiLink](/features/mailink/) (with a maiLink build that shows them), where a new question rings the phone. Answer it from any of them — pick an option or write your own, **I've done it** for an action, **It arrived** for something external — and maiTerm types your answer to the agent as a message, records it in the task's log, and moves the task back to Active. The answer goes in at once, even while the agent is mid-turn, which takes it the way it takes your own typing. It waits only while a dialog is open in the agent's tab, or while you have a draft in its input box or are typing there, and goes in as soon as that clears. If the agent changed its question between you reading it and answering, the answer is refused rather than delivered against a question you never saw.

On something only you can do, the card has a comment field beside **I've done it**. Once you type there, the button reads **Send**: your words reach the agent as your answer, not as a report that it's done — "no, I can't get to the server today" used to be read as done — and the log records *Answered by the human*. Only **I've done it**, with the field left empty, tells the agent the thing has been done.

This is the one way an agent asks you. Each agent is told so when its session starts: put the question on the task, and don't also ask the same thing with `AskUserQuestion` or an Overlord escalation, each of which used to notify you again for the same question. Where you've [let the Overlord answer escalations](/features/overlord/#letting-the-agent-answer-escalations), agents escalate to it instead and it asks you only when it must.

Already dealt with it in the agent's own tab? **Dismiss** on the card — **Already handled** on the phone — closes the question without sending the agent anything: the task goes back to Active, and the log says it was handled in the tab.

Agents are told you'll read their questions, options and notes without having seen their session. When one still names a task by its id, maiTerm shows that task's title in its place, on the desktop and on the phone.

Moving the task out of Blocked by any other route — a drag on the board, **Set status** in the panel, the agent itself — also clears the question, so nothing is left asking about work that has moved on.

### Picking several

When an agent asks which of several changes to make, the options come as checkboxes, with the ones it recommends already ticked, and one **Send** answers them all. The agent is told which options you chose and which you didn't, so leaving one unticked is an answer too. A question has to be a question: one that lists its own choices in its text — *(a) … (b) …* — or runs past 200 characters is refused, and the agent is told to put the choices in the options and the background in the context, where you can read them.

### Choosing between files

When the choice is between files — logo variants, mixes of a song, takes of a video — each option can carry the file itself (and, for audio or video, a moment to start from). maiTerm copies the files when the question is asked, from an SSH host too, so the agent rewriting them afterwards can't change what you're comparing; a file it can't copy, or one over 1 GB, refuses the question and the agent is told which file and why. In [maiLink](/features/mailink/), images sit side by side and audio or video plays on one timeline you can switch between, each take starting at the same moment.

The card on the desktop does the same when every option's file is an image, or every one is audio, or every one is video. Pictures show as thumbnails on the card, and a button (**Compare 3 side by side**, **Listen and compare 3 takes** or **Watch and compare 3 takes**) opens a full-window compare view: images in a grid or one at a time, keeping your zoom as you flip between them, or the takes on one timeline you switch between, with the agent's pick marked **★ Agent’s pick** and its note on each option. Picking in the view answers the card just as a click on its list does; on a question that lets you pick several, it ticks the option instead. If the agent changes the question, the view closes. Any other mix of files keeps the plain list, with each option naming its file. Your answer tells the agent which file you picked, by its path.

### Run

When a card for something only you can do carries a command, **Run** runs it for you. A one-line `! …` command for a Claude Code agent is typed into the agent's own tab, where Claude Code runs it as a shell command and the agent sees the output, so the question closes. A busy agent doesn't stop it: Claude Code queues the line and runs it when its turn ends. It's refused rather than held while a dialog is open in its tab, or while you have a draft there or are typing in it. Anything else opens a new tab beside the agent, in its folder and on its SSH host if it has one, where a `sudo` can ask for your password; press **I've done it** once it has finished. A second **Run** of the same question within 30 seconds, while its tab is still open, is refused, so a retried tap doesn't run the command twice.

A command can be meant for **another agent's tab** — a [mesh](/features/mesh-workspace/) peer or the agent's [bridge](/features/agent-bridge/) partner, say when a coordinator asks you to run something its peer needs. The card then says **For** that tab, and the host if it's over SSH, and shows in that tab's corner too; **Run** runs the command there (typed into that agent's tab, or in a new tab beside it), and the agent that asked is told. The tab has to be in the same window as the agent that asks, so a bridge partner in another window can't be named. If that tab is no longer one the card can run in, it says so and offers no **Run**.

With a maiLink build that shows it, **Run** works from your phone too.

## An append-only log per task

A row sitting in **Blocked** with nothing on it saying why is the most useless card on the board. The task's **description** is a spec — edited, rewritten, replaced — so an agent that wanted to record *why* it stalled had to destroy whatever was already there.

Notes are a separate, append-only log: one line at a time, shown on the board card and under the spec on an expanded row in the panel, and never edited afterwards. Who wrote it is stamped by maiTerm rather than claimed by the writer, because "the agent says it's blocked on the migration" and "I wrote that down" are different claims about the same row. The log is capped at the twenty most recent entries, so an agent in a retry loop can't grow a task without bound.

## Workstreams

One tab is routinely asked to do two unrelated things, and without any grouping all of it flattens into a single list. A **workstream** is a named job inside a project — "Auth refactor", "DB migration" — while the workspace is still the project.

Agents name their workstream as they go, by name rather than by id, so a job is created on first mention and reused after that; names are deduplicated the same way task titles are, so one job can't become three spellings. Tasks with no workstream are grouped under **No workstream** — shown, never hidden.

## The task panel

Press `Cmd+Shift+E` — or click the lanes icon in the tab bar — to open the task panel beside the terminal. It's the same dock as [notes](/features/workspaces/#per-tab-notes) (`Cmd+E`), per tab, and you can drag its left edge to resize it; the width is remembered.

The panel answers one question — *what am I doing here* — so it shows **this tab's work**, in the order the agent will do it. It's grouped by workstream, in [run order](#the-list-is-the-run-order), with a count on each heading, and the task in flight stays where it sits in its workstream, marked with a spinner, so you can see where in the flow the agent is. Finished tasks waiting for [your check](#checking-the-agents-work) leave the flow for a **For you to check** section under it, each labelled with its workstream. Everything else is a pointer: the foot of the panel carries toggles for `N unclaimed`, `N parked`, `N done` and `N dropped`, which show those rows when you want them, and a closing line says how many tasks are in flight on other tabs.

![An agent working through its task panel with Auto-continue on: maiTerm has just typed it the next task, and the panel shows numbered tasks in run order, tasks in review, a blocked task and the stop line](/screenshots/tasks-panel.webp)

A row is kept quiet: a drag handle, its place in the run, the title, and a chip only when the lane is something other than To-do — **Blocked**, **Agent reviewing**, or Parked, Done and Dropped when those are shown. A finished task the agent wants you to look at has no chip; it carries a strip instead (see [Checking the agent's work](#checking-the-agents-work)). Click the title to open the row: its description, which you can edit in place, when the task was added and by whom, and its log. Double-click the title to rename it. What the agent wrote — titles, descriptions, notes in the log — can be selected and copied, and web addresses in it are links that open in your browser (an open description, being a text box, lists its links underneath).

### One menu per row

Everything you can do to a task is in one menu: right-click the row, click the `⋯` at its end, or press `Shift+F10` (or the menu key) on a focused row. It holds, in this order:

| Item | What it does |
|------|--------------|
| **Looks good** / **Needs changes…** | Only on a task waiting for [your check](#checking-the-agents-work), at the top of its menu |
| **Start now** | Move the task to Active *and* tell this tab's agent to start on it now |
| **Move to top** | Put the task first in its workstream, and that workstream first in this tab's run, so it's what the agent takes next. Tasks with no workstream always run last, so for them it's the top of that group |
| **Stop after this** | Put the [stop line](#the-stop-line) under this task (**Remove the stop line** when it's already there) |
| **Send to tab** | Hand the task to another tab in this workspace — [below](#send-to-tab) |
| **Move to workstream** | Into another job, into **No workstream**, or into a **New workstream…** you name on the spot |
| **Set status** | **To-do**, **Agent review**, **Done** or **Dropped (decided against)** |
| **Park for later** | Shelve it. A parked row offers **Unpark** instead, and a dropped one **Restore to To-do** |
| **Unassign from this tab** | Hand the row back to the project so any tab can claim it. That's ownership, not status: the task stays in whatever lane it's in |
| **Delete…** | Asks once more on the row itself: **Delete** or **Keep** |

**Start now** reports what actually reached the agent, because "Active on the board" and "the agent has been told" are different facts: a tab whose agent has exited, or whose terminal isn't running, can't be told, and the status moves either way. A busy agent is told at once; a dialog open in the tab, or your draft in its input box, holds the message until it clears.

A row held by an unfinished prerequisite can't be started, parked or have its status set: those items are greyed out, because its chip reads **Blocked** whatever is stored, and a control whose label can't move must not move the value either. An unclaimed row's menu offers **Claim for this tab** instead of the run items.

Each workstream heading has a menu of its own (right-click or `⋯`): **Add a task…**, **Rename** (or **Name these tasks as a workstream…** on the loose ones), **Move to top**, **Move up**, **Move down**, **Move to bottom**, **Review now**, **Send workstream to tab**, and **Park all** or **Unpark all**: a workstream with parked tasks offers **Unpark all**, one with to-do tasks **Park all**, and a mixed one both. Neither touches a task still waiting on a prerequisite. Double-click a heading to rename it.

The `+` in the panel header offers **Add a task…** and **New workstream…**; each workstream heading has its own `+` that files straight into that job, so the destination is never a guess. Adding opens a small dialog that takes a title, an optional description, and the lane the work starts in — **To-do**, **Active**, or **Parked**. Those are the only three offered: *Blocked* needs something to be blocked on, *Review* needs something to review, and *Done* isn't a state a new task can truthfully be in.

Every one of those edits is visible to the agent through the same tools it writes with. That's what makes the system two-way — until now, task state was something you could only watch.

## The list is the run order

The panel used to sort workstreams alphabetically, which said nothing about what would happen next. Now the list **is** the order the work runs in: workstreams in the order they're arranged, tasks with no workstream last, and inside each workstream the tasks in their own order. Your agent is told the same thing when its session starts — the order of its task list is the order to work in — and `listTasks` hands the list back to it in that order.

Every task the agent would start, in turn, carries its number. A task it would pass over shows `↷` instead, with the reason underneath: **Waiting for the agent’s review pass**, **Blocked**, or **Waiting on a prerequisite**.

### Arranging it

- **Drag a task** by its handle to reorder it, drop it into another workstream, or drop it on **Drop here to start a new workstream** at the foot of the list. The panel scrolls while you hold a dragged task near its top or bottom edge. The order is written once, when you let go; `Escape` cancels a drag.
- **Drag a workstream** by the handle on its heading to change when it runs, or use **Move to top**, **Move up**, **Move down**, and **Move to bottom** from its menu. Workstream order belongs to the workspace, so moving one here moves it for every tab.
- **Select several**: Shift-click selects a range, `Cmd`-click adds or removes one. A bar then offers **Group into new workstream** and **Send to tab**, dragging one selected row carries them all, and the row menu acts on the whole selection (**Start now**, **Stop after this** and **Delete…** take one task at a time).
- **From the keyboard**, `Opt+↑` / `Opt+↓` moves the focused task one place within its workstream.

A new workstream is named before it exists: type the name in place, `Enter` to save, `Escape` to cancel. An empty heading made this way stays in the panel until you drag a task into it.

### Send to tab

**Send to tab** in a row's menu — or dragging the task onto another tab in the tab strip — hands it to another terminal tab in the same workspace. Each task keeps its workstream and goes last in that workstream on the other tab. That's you handing over work, with your authority, the way **Start now** is, so the agent there is told in a short message that it has a new task, last in its workstream, to take after what it's on; it isn't started. The panel says whether an agent there was told, or the task is simply on that tab's list.

A task that's Active can't be sent (the menu says **Send to tab (not while Active)**): it would arrive in progress on a tab whose agent never started it. Hive and service tabs aren't offered.

## Auto-continue

The **Auto-continue** switch in the panel's header hands the agent its next task each time it finishes one.

With it on, every time the agent ends a turn with nothing Active, maiTerm takes the first numbered task, types it to the agent as a message — the title, its description, and how many tasks are left — and moves it to Active once the message is in. It happens at most once per turn, on the turn actually ending: a failed turn (an API error, a usage limit) doesn't advance, and nor does one a background subagent's permission prompt is still holding. A dialog open in the tab, or your draft in its input box, holds the message until it clears, as with **Start now**.

Turn it on while the agent is idle and the first task starts straight away; turn it on mid-turn and it waits for that turn to end. If a turn ends with a task still Active, nothing new starts, and the panel says so — *Paused: the agent stopped with … still Active* — without switching off.

When there's nothing left to start, the switch turns itself off and says why in the panel — *Queue finished*, or *Stopped at your line* — with how many tasks are *for you to check* and how many are *still in the agent's review*, and you get a notification (none from a [muted](/features/workspaces/#muting-a-tab-or-workspace) tab). It also switches itself off, saying so, if the next task can't reach the agent. The switch is per tab, and survives a tab reload.

### The stop line

**Stop after this** draws a line under a task: Auto-continue runs that task and nothing below it. Drag the line to move it, move a focused line with `Opt+↑` / `Opt+↓`, or click its × to remove it. The line stays where you put it with the switch off too — it's a plan, not a setting of the switch.

### Who reviews a task

The Review lane is the agent's: a task there is waiting for the agent to check its own work, with reviewers that haven't seen it. Its chip reads **Agent reviewing**, and **Set status → Agent review** puts a task there. When an agent moves a task to review, it's this.

With Auto-continue on, when a workstream has nothing left to start, its tasks in the agent's review get one review pass before the queue moves on: the agent is asked to review them with reviewers that haven't seen the work (in Claude Code, subagents, in parallel where it can), note what each found on the task, and then mark it done, send it back to To-do with the fix to make, or mark it done for [you to check](#checking-the-agents-work) if only you can judge it. If there's more work in the run, it's asked to commit first, start the reviewers in the background, and end its turn, so it takes the next task while they work. A task sent back to To-do runs again in its place.

An agent can't loop on its own reviews. Once an agent review has sent a task back, the next time the agent puts it in review it becomes a question for you on that task instead: **Ship it**, **Flag it for me to check** or **Drop it**, answered like any other [decision](#when-an-agent-stops-on-a-question). It holds only that task; the queue goes on past it. **Review now** on a workstream's menu asks for the review pass at any time, with Auto-continue on or off.

### Checking the agent's work

Some work only you can judge: a UI to look at, a decision, something on a real host. The agent doesn't park that in Review. It marks the task **Done** and flags it for you to check, so it counts as done everywhere — the tasks waiting on it go ahead, and the queue doesn't stop for it.

The row carries a green strip, *Done · the agent asked you to check it*, with two buttons (also at the top of the row's menu):

- **Looks good** — the flag comes off, and that's all.
- **Needs changes…** — type what needs changing and press **Send back**. The task goes back to To-do with your words in its log, first in this tab's run order (or first among the tasks with no workstream, which always run last), and the agent is told. With Auto-continue on, the queue hands it over instead, at once if the agent is idle.

**Mark all good**, on the **For you to check** heading in the task panel, does what **Looks good** does for every task listed there at once.

A flagged task shows in **For you to check** even while Done tasks are hidden. Your own move of a task to Done is never flagged for your own check. Tasks that were in **Review: you** in an earlier version become flagged Done tasks when you update, and so do ones that arrive that way in a [shared workspace](/features/workspace-share/) from an older build.

## On your phone

The same list is editable from your phone: [maiLink](/features/mailink/#what-you-can-do-from-the-phone) shows a tab's rows and lets you add, retitle, re-lane or reassign one, and the write lands in maiTerm even while the Mac's screen is asleep. With a maiLink build that supports it, the phone also shows the rows in run order, turns Auto-continue on and off, and moves the stop line, and the queue finishing or stopping rings the phone. A task waiting for your check has **Looks good** and **Needs changes** there too.

## What your agent gets

Every agent tab — Claude Code, Codex, Antigravity, local or over SSH — gets four tools:

| Tool | Description |
|------|-------------|
| `listTasks` | List this project's tasks, grouped by workstream and in [run order](#the-list-is-the-run-order). `scope: 'tab'` for just this tab's work, `'workspace'` (default) for the whole project |
| `createTasks` | Create a batch of tasks, optionally into a named workstream |
| `updateTasks` | Update a batch — status, title, detail, workstream, assignee, dependencies, [who reviews it](#who-reviews-a-task), an appended note, and a [question for you](#when-an-agent-stops-on-a-question) — and [arrange the list](#the-agent-can-arrange-its-list) |
| `deleteTasks` | Remove rows for good — by id, or a whole workstream by name — within [the limits below](#deleting-is-guarded) |

They're batched to keep both round trips and token cost down, and every call is scoped to the **calling tab's workspace**, so an agent can never read or write another project's list.

### "What can I actually start?"

Scope used to be the only lever, so every call came back with the whole project — and a project only grows, since finished rows are never swept. `listTasks` now answers the question it was always being asked:

- **`ready`** — not retired, not parked, nothing unmet blocking it, and either this tab's or unclaimed. The dependency part is exactly why this belongs in the tool rather than in the agent's head: an agent can't tell whether a prerequisite on another tab has landed.
- **`status`** — matches the lane the board actually shows, not the stored one, so a call can't omit a task the same call reports as blocked.
- **`limit`** — 100 by default, and rows are **ranked before they're cut** (active, then blocked, review, to-do, backlog, done, dropped). Cutting in stored order drops whatever happens to be last, routinely the task in flight, while a year of finished rows survives above it. A shortened list says so and says how to reach the rest, because a silently short list is indistinguishable from a small project.

A narrowed call still carries the full list of workstream names, so an agent that filtered can't invent a second spelling of a job it couldn't see.

### Handing work to another tab

An agent can assign a task to another tab, claim an unclaimed row, or release one of its own. The hand-off lands on the board — silently, always — and the *notice* goes to whoever may act on it: when [Overlord](/features/overlord/) is running, it raises a card naming the task and the tab, and if the target tab is exempt from supervision no card is raised at all.

What doesn't happen is one agent typing into another agent's terminal. A tab can't tell an injected line from something you typed, so cross-tab injection carries your authority and stays with the tools that have it — Overlord's `driveTab`, and the panel's own **Start now** and **Send to tab**, which are you acting. An agent able to notify a peer by writing one field of a task update would hold that authority for the price of an ordinary edit.

The reply says which of those happened, in words. "Nobody was told" isn't a failure — the row is assigned, it's on the board, it's on the target's panel — but the caller is told so, because the alternative is an agent that believes it delegated the work and stops tracking it.

### The agent can arrange its list

Ask an agent to reorder its work and it can, with `updateTasks`, the way you would in the panel:

- **A task's place** in its tab's run order: the top of its workstream (under the Active task, as **Move to top**), the bottom, or directly above another task on the same tab.
- **Workstreams**: rename one, or move it first, last or above another. As in the panel, workstream order is the project's, so it applies to every tab; tasks with no workstream always run last.
- **Auto-continue**: switch it on for its own tab, and draw a stop line where there is none.

Some of it stays yours. Only you switch Auto-continue off, and only you move or remove a stop line — but the line sits under its task, so it moves with that task when the agent reorders the list, and work the agent places above it runs. The panel always shows exactly what will run. An agent that needs to stop ends its turn with its task still Active, which pauses the queue, or stops on a question. **Looks good** and **Needs changes** are yours too; no agent tool reaches them.

### Deleting is guarded

An agent that filed work it had misread has an honest exit: *retract* it to **Dropped**, which you can reverse — and the tool description tells it to do that rather than close the row as done. Some rows, though, should simply never have existed: a job created by mistake, duplicates, a list it is replacing. For those an agent can call `deleteTasks`, on single rows or on a whole workstream at once (every row in it, then the workstream itself). It isn't undoable, so a retraction someone may still want to see stays a retraction.

Two things are refused, and when either is, **nothing in the call is deleted**:

- **Another tab's unfinished work.** Its agent would restate the row on its next update, and wouldn't be told it had gone. An agent can delete its own rows, unassigned ones, and finished or dropped rows on any tab.
- **A task something unfinished still waits on.** Deleting it would release the dependent as though the prerequisite had been done. The agent has to remove the dependency first, or delete the dependent in the same call. A prerequisite that is already done doesn't hold anything up, so it can go.

When *you* delete a row, the owning agent is told — otherwise it would restate the task on its next list re-send and the deletion would quietly undo itself.

### Agents pick it up on their own

Every agent tab is told about the list when its session starts, resumes, forks or compacts — including *if you already have a task or todo list for this project, move it here*. That clause matters because resume, fork and compaction are exactly when an agent is mid-project holding a live list: without it, adoption would wait for the agent's next multi-step job and everything already in flight would stay invisible. Finished items are left behind rather than migrated, so a fresh board doesn't fill with history.

For Claude Code, Codex and Antigravity there's a second, free route while [Overlord](/features/overlord/) is on: maiTerm reads the runtime's own checklist (Claude Code's task list, Codex's plan, Antigravity's plan steps) one-way and mirrors it in, marked as imported. A tab that never learns the tools still shows up. Nothing is ever written back, and an imported row is never allowed to overwrite work you or an agent edited directly.

## Archiving carries the work with the tab

[Archiving a tab](/features/terminal/#archive-and-restore) parks its tasks with it — they leave the project's list and travel on the archived tab record — and restoring the tab brings them back, still attributed to it. A prerequisite parked this way still blocks whatever was waiting on it, rather than quietly reporting that work as ready.

Archiving is the reversible disposition, so it never releases a tab's rows. Deleting an archived tab is the irreversible one, and it destroys them along with it.

## Turning it off

Tasks is **on by default**. The switch is **Preferences → AI Agents → Task tracking**: turn it off and agents get neither the tools nor the instruction, and nothing is said to them about any of this.

:::note
The task panel is per tab; the whole-window view — every workstream across every workspace, with cards you drag between lanes — is the **Board** in [Overlord](/features/overlord/). Overlord is a consumer of this list, not its owner, and Tasks works with Overlord switched off.
:::
