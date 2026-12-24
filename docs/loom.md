# Workstream Loom

> Status: built 2026-09-27 as a drawer; moved into the Overlord deck as its home view, with a
> composer and in-place prompts, 2026-09-28. The phone half (maiLink protocol 0.13: task
> `blocker`, `Chat.asks`, `POST /tasks/{id}/answer`) built 2026-09-28.
> Sketch: https://claude.ai/code/artifact/c1508940-a0f8-4e88-bf1c-442143f6733f

## Why

Agents add follow-up tasks, mark work blocked pending a decision, and ask questions while
the human isn't looking. Then a review comes back and the agent carries on, and the
question scrolls away. The task board has held all of this since `docs/tasks.md`, but
nothing drew it as a picture, and a blocker was a lane plus free text, so nothing could
tell "waiting on your decision" from "waiting on eight other tasks".

The Loom is where the human works with the agents without going into their terminals. It is
the **Overlord deck's home view** (Loom · Triage · Board · Ledger), in the Overlord workspace,
and it spans every workspace in the window, with a filter to one. **Cmd+Shift+J** opens the
Overlord workspace on it, board tab in front, and pressed again goes back to the workspace
switched from most recently (G is the editor's find-previous).

It has three modes:

| Mode | What it answers |
|---|---|
| Focus | The maiLink-style chat list; the chosen chat condensed, with what it is stopped at and a composer; that agent's work |
| Weave | Who is working on what, what is waiting and on what, and what has gone quiet |
| Decisions | Every question waiting on the human, oldest first, answerable in place |

**Why the Overlord and not a drawer.** It was first built as a drawer over the terminal area.
That put a second heavy view on top of a live terminal on the webview's one thread, and it
had to fight the hidden terminal for the keyboard (xterm eats Escape, which interrupts the
agent). In the Overlord workspace no other workspace's terminal is on screen, so none paints,
and the deck is an ordinary tab. It is also the place the rest of the supervision already
lives: the Loom absorbed the Fleet view, whose per-agent readouts (state, context, a running
ritual, an unanswered directive with Release) are now Focus's chat header, and its Trigger
menu is the bolt in Focus's composer.
The Loom works with the engine off: it is the human's view, not supervision.

## The data it stands on

- **Blockers** (`docs/tasks.md` §3.1): `Task.blocker {kind, question, context, options,
  command, asked_at}`. `decision` and `action` blockers are the Decisions queue; waiting on
  other tasks is derived from `blocked_by`, never stored.
- **Answering** is `overlordStore.answerBlocker`, human-only like "Do it". Every surface
  answers through `components/tasks/BlockerCard.svelte`, which carries the two guards:
  - a typed draft belongs to the question it was typed under, and a re-ask drops it;
  - nothing sent without visible typed text (an option, "I've done it", Enter in an empty
    field) is accepted while the question is under 1.5 s old, measured from its own
    `asked_at`. A card can mount with a new question right under the pointer.
- **Watch scripts waiting to be allowed** (`docs/follow-ups.md` §5.1) are the queue's second
  kind, merged oldest-first with the blockers, and counted in the Decisions badge and "need
  you". They are not tasks: `followUpsStore.pendingApprovals` reads them off the follow-ups, and
  `components/followUps/ScriptApprovalCard.svelte` answers them — maiTerm acts on Allow / Don't
  allow itself, nothing is typed to the agent. Pending scripts on suspended or archived
  tabs stay in the follow-up store until their tab returns to the deck.
  The card's 1.5 s guard also runs when it appears or shifts inside an already-open queue
  (`listChangedAt`, per card via `utils/cardShiftGuard.ts`): scripts can be inserted above the
  card being read, which blockers never are, while opening the view on an existing card leaves it
  answerable on the first click.
- **Chat** (Focus): `get_tab_transcript` serves `mailink::tab_transcript`, the same turns
  the phone's thread gets. `loom/model.ts` `chatRows` folds tool runs with the phone's
  vocabulary (`toolVerb`), and `focusSections` applies the phone's Focus rules. A chat with a
  watch script waiting to be allowed is pinned in Needs you like one with a task question (the
  phone's `scriptsWaiting`), previews "Allow a watch script?", and shows its cards in the dock
  under the task question, answered in place. An image the agent shows by its PATH
  (`![shot](/Users/…/a.png)`) is drawn in place: the Markdown renderer leaves an inert
  placeholder, and `loom/chatImages.ts` asks `get_chat_image`, which reads it through the phone's
  0.18 reader (`mailink/inline_image.rs` `read_image`) — only a path the agent itself wrote, an
  image, on the computer the agent ran on. A URL is never fetched and stays its alt text.

## The weave

- **Left: agents.** Every agent tab in scope, plus any tab still holding open tasks.
  Ordered permission → working → idle → no session, then by name, so the column doesn't
  reshuffle as agents finish turns. Clicking one fades everything it isn't part of.
- **Middle: workstreams.** Open tasks only (backlog is the parking lot, retired is
  history). Streams with a question waiting on the human come first. A chip untouched for
  14 days while claiming to be active or to-do is drawn quiet (`isQuiet`): the board had
  month-old "active" rows that looked exactly like live work.
- **Strings** are drawn in one SVG over the grid from the DOM rects, recomputed on a
  ResizeObserver, on scroll of the stream column, and on any data change. Moving dots on a
  string mean the task is active; a slow amber dash running backwards means it is waiting;
  a faint dotted string joins a task to what it depends on. Strings to chips scrolled out
  of view are skipped.
- **Right: the selected task.** Lane, workstream, agent, age; the blocker card with its
  answer controls, or the unmet dependencies, or "no reason recorded"; detail; the log.

## Scope

Loom uses the shared Overlord visibility filter (see `overlord.md` §11).
It also applies the sidebar's `workspaceIsLive` check to the workspace chips,
chats and tasks. A suspended workspace hides even live children. Suspending
one tab hides its work while its neighbours stay visible. The workspace picker
narrows the view further. App-wide approvals still respect tab visibility.

## Focus

The maiLink inbox rules (`focusSections`): needs you (a permission, or a question on one of
its tasks — ordered newest-first by when the latest card, watch script, or permission prompt
was raised, displaying that age on the row rather than tab activity) → working now → unread or
active since the start of yesterday. How far back that
last section reaches is a picker on its own heading (Today, Since yesterday, 3, 7 or 30 days;
`FOCUS_WINDOWS`), kept per viewer in `localStorage` like the column widths. It is a view filter
changed where it is used, so it isn't a preference, and the section is drawn even when empty
so the picker is always there to widen it. Needs-you and working chats show whatever it is. The chosen chat is
`get_tab_transcript` polled every 3 s, folded by `chatRows`, with **task events** from the
tasks' own records (`taskEventsFor`: added, asked, answered, notes) placed by time and keyed
by their position in the log. The phone's transcript doesn't carry those, and they are the
part that otherwise scrolls away. Agent turns render through `loom/markdown.ts`, a marked
instance that never emits HTML it didn't build: a transcript quotes the web into a webview
that can reach every command. Links open in the browser (WKWebView drops `target=_blank`).

**How the chat reads.** One column at a reading measure (76ch), centered: the agent's prose at
the left edge, the human's messages as bubbles at the right, and everything that isn't
conversation set off by a thin left rule so the eye can skip it:
- tool steps are one quiet line each (verb, then the command cut to one line), the calls on
  click;
- task events say what happened and to which task, and tasks added back to back are one block
  (`chatRows` groups them as an `added` row);
- a message maiTerm typed rather than the human (an Overlord rule's directive, a task answer,
  "Do it") folds to one line, "Overlord · <rule>" or "Sent for you", with the text on click. The
  transcript holds it as an ordinary user turn, so it used to sit in the human's bubble; the
  desktop now marks it (`typedBy`, protocol 0.14, `mailink::tag_typed_turns`, matched against
  the Overlord ledger) for the phone and the Loom alike;
- peer traffic reads "From <peer>" / "To <peer>" with the message as written, folded to four
  lines when long;
- a subagent's report handed back arrives as a "user" turn the harness wrote ("Another Claude
  session sent a message…"); `injectedTurn` folds it to one line, "Subagent report received",
  with the report on click. The phone has a copy (maiLink `src/lib/injected-turn.ts`): change
  the prefix or the labels in both. Turns starting with a tag (`<task-notification>`) never
  arrive: the transcript reader drops them as system noise.

**The chat header** reads what the phone's thread header does: the model, its 1M window, the
reasoning effort and the context gauge, from `get_tab_meta` (the same `build_meta` as the
phone's chat `meta`), polled with the transcript. It never uses the Overlord engine's facts
alone, which are polled only while Overlord is on. On a Claude chat the model and the effort
are pickers, set the phone's way: `/model <value>` (rows from `list_tab_models`, the phone's
`GET /models?tab=`) or `/effort <level>` typed through `send_tab_message`, so an open prompt
refuses them like any message. A sent `/model` is not written onto the header, because the
TUI can refuse it or put a dialog in front; the header changes when the agent replies on the new
model. A picked effort is shown until the transcript reports one, since a resumed session
stops recording it.

The list and the agent's-work rail are resizable (drag their borders); the widths are kept
per viewer in `localStorage`. The composer carries the terminal composer's Overlord action: a
bolt that runs a rule on this agent by hand, when Overlord is on and a rule applies.

Under the chat, in this order:
- **The prompt the agent is stopped at** (`PromptCard.svelte`): a tool permission with the
  dialog's own rows (read off the screen, `mailink/permission.rs`), an AskUserQuestion with
  its options and an Other field, or Claude's workspace-trust dialog. Answered through
  `answer_tab_prompt_as_human`: the phone's responder and `prompt_id` stale guard, without
  the trust refusal that keeps the Overlord AGENT from trusting folders. It is a separate
  command so nothing an agent's tool call reaches can carry the exemption. BlockerCard's two
  click guards apply: nothing in a prompt's first 1.5 s on screen, never the second click of
  a double-click (a refused click now says so, and every click and its outcome is logged).
  **The card must not be rebuilt while it is up:** a poll returning the same prompt changes
  nothing, one empty read is ignored, and out-of-order reads are dropped. Rebuilding it on every
  poll took focus out of the "answer in your own words" field every few seconds. The prompt's
  identity has to be stable for the same reason: the open question comes from the tab's CURRENT
  session only (`current_session_id`), and a permission's digest leaves out Claude's ticking
  auto-deny countdown (`permission::without_countdown`), which otherwise changed the id every
  second so every answer was refused and the dialog timed out. A question is typed into only
  while its own text and row 1 are on screen (`question_on_screen`; multiSelect rows carry a
  `[ ]` checkbox).
- **A task question** on one of its tasks, through BlockerCard, which can also be **dismissed**
  without an answer when the human already handled it in the tab (docs/tasks.md §3.1).
- **Attachments**, captured exactly as the terminal's composer dock captures them (one module,
  `lib/composer/attachments.ts`, and one `AttachmentChips` component, shared by both): Cmd+V of
  a screenshot (a temp PNG with a preview) or of Finder files, a menu paste, or files dropped on
  the composer; kept per chat. Only the capture is shared: the dock types into its own PTY,
  while Focus sends through `send_tab_message` with the paths, so the prompt refusal and the
  wake still apply. That types each path and lets it settle into its chip before the text (the
  phone's image route, `inject_paths_then_text`). On an SSH tab each file is first copied to the
  host over the bridge (`stage_files_for_tab`, the phone's `push_bytes_remote`; 50 MB a file),
  and a tab without the bridge refuses rather than typing paths the remote agent can't open.
- **The composer.** Enter sends, Shift+Enter is a newline; drafts are kept per chat. A sent
  message stays in the chat as a bubble marked Sending…, then Queued (Claude holds it until the
  turn ends: `get_tab_meta`'s `queued`, the phone's thread `queued`) or Delivered, until the
  transcript echoes it. A queued message is not in the transcript until Claude takes it, so
  without the bubble it looked lost. The echo must be new since the send (one more matching
  turn, or a new last user turn holding it, which is how Claude records a queued message merged
  into the next), so an older "ok" can't retire a new one. It also retires once the agent has
  moved past it (a queue read asked after the send doesn't hold it, and the last user turn
  changed or the send-time chat scrolled out of the 40-turn window): an echo can scroll out
  while another chat is open. Slash and `!` commands get no bubble, since the chat never shows
  them as a user turn, and nothing is sent before the chat's first read, which is the baseline.
  A refused send puts the text back. It sends
  through `send_tab_message`, the phone's `POST /message` rules (an unregistered tab is woken
  first, the trust dialog is never typed at) plus one: **nothing is sent while a prompt is
  open**, because typed text goes into the dialog, a digit picks a row and the rest lands in
  "tell Claude what to do differently". **Nor over a human's draft** in a Claude tab's input box
  (`status: "draft"`, 2026-10-10): its CR would send the draft too. Where the phone holds the
  message until the box empties (`draft_hold.rs`), the Loom refuses with the reason and the
  composer keeps the text — the human is at the desktop. A text the tab's mod takes now (between
  turns) goes around the draft; attachments and slash commands are typed, so a draft stops them.
  Before this the attachment path had no draft check, and a tab without the mod was typed over.

**"A Claude permission is open" is read off the screen** (`open_prompt` in mailink/mod.rs,
used by the composer, the prompt card, `getTabPrompt` and the responder). The hook's state is
late and long: it arrives 6 s after the dialog opens, and it holds until the approved tool
finishes. Taken from the hooks alone, a message sent in the first seconds went into the
dialog and its CR confirmed the highlighted row; after an approval, a dead card and a refused
composer stayed up for the whole tool run.

**Closing the Board tab doesn't strand the Loom.** `create_overlord_workspace` puts a closed
board back, and `ensureOverlordWorkspace` asks for it whenever the board is missing.

## On the terminal: the corner card (2026-10-14)

The Decisions queue answers everything, but only once the human goes to the Overlord deck.
Outside it, a question was easy to miss: the task panel was closed, or so narrow the card
crowded it. So each item is also shown where the human already is, on the terminal of the
tab whose agent asked.

- **`waitingStore`** (`stores/waiting.svelte.ts`) indexes everything waiting on the human
  by its asking tab: decision/action blockers (`decisionsQueue`), watch scripts to allow
  (not on archived tabs), agent requests, and the Overlord agent's proposed rule changes
  (on the Overlord tab that proposed them). Tasks with no tab stay Loom-only.
- **A notice opens the card, not the Loom** (`waitingStore.openOnTab`): an agent request, a
  watch script or a rule-change batch goes to its tab and opens the corner card on it. Only
  where no corner can show it does the notice open Decisions instead. A suspended or
  archived source has to be resumed or restored before its card appears there.
- **`WaitingCorner`** (`components/tasks/WaitingCorner.svelte`) sits in each pane's terminal
  area for the active tab. It is a pill in the lower right (orange; red when something is an
  `action`), and a click opens a card stack. The cards are the same `BlockerCard`,
  `ScriptApprovalCard`, `AgentRequestCard` and `RuleChangeCard`, with all their guards.
  - It sits under the service console drawer (z 40), so an open drawer covers it.
- **The tab strip** badges a tab that isn't showing (`.waiting-badge`, a count). A click
  switches to the tab first, then opens the card.
- **The task panel** shows each question as a coloured button that opens the card on its
  tab's terminal. An `external` wait or a row another tab carries rides along as
  `extraTaskId`.

The Loom left the terminal area because a heavy drawer fought a live terminal for paint and
for the keyboard. A one-card corner is light, so only the keyboard rules carry over, and they
are the point of the component:
- **It never opens by itself.** The terminal under it is usually focused and being typed in.
  That includes coming back to a tab: leaving it closes its card, because a card still open
  would be focused again on remount, and the next keystrokes meant for the shell would answer
  the agent (found in review). One exception, which takes no keyboard: a Run that opened a new
  tab took the human away mid-question, so the card is shown again when they come back to the
  agent's tab, PASSIVELY (`waitingStore.reopenOnReturn` → `openPassive`: scrolled into view,
  focus left on the terminal). One-shot, and only while that same question (its `asked_at`)
  is still waiting.
- **A click moves focus into the card** (its answer field, on a frame).
- **Hide and Escape give focus back** to where it was, or to the tab's terminal when that was
  nothing (`terminalsStore.focusTerminal`). Answering the last card removes the focused field,
  which leaves focus on the body, and that counts as the card's.
- **Escape is stopped in the card.** In the terminal it would reach the agent and interrupt it.
- **Hide is not Dismiss.** Hide puts the card back in the corner and changes nothing; Dismiss
  closes the question.

## Blocked with no reason recorded

A Blocked task with no blocker record and no unmet dependency has its question only in the
agent's scrollback (`unexplainedBlocked`; imported rows are left out, since their
dependencies live in the runtime's own store). Decisions lists them under the queue with
**Ask for the reason** (`overlordStore.askForBlockerReason`), which types one question at
the carrying agent, human-only like "Do it".

It is a button and not an Overlord rule on purpose. A rule was built and reverted
(9a44aaf, 1b701f6):
- **Downgrade.** Its condition was a new variant of the persisted `OverlordCondition` enum,
  and every seeded default is written into every user's state file on first launch. An older
  build that met the unknown variant failed to parse the WHOLE file, fell back to an empty
  state, and later overwrote the backup.
- **False alarms.** It fired hourly on Claude's own task dependencies, which import as
  Blocked with an empty `blocked_by`.

Do not add a variant to a persisted serde enum without first shipping a lenient reader in an
earlier release.

## Next

- A push when an agent asks a new question: a doorbell kind on the desktop, plus its relay
  `KIND_BODY` line.
- Exercise Focus live on a build with registered agent sessions (dev HMR empties the stores).
- Focus lists a tab only once it has an agent session (or a task question), so a tab sitting
  at the trust dialog before any session, or a dormant one, can't be picked there yet.
