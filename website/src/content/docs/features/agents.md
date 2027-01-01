---
title: Agent Integration
description: One runtime-neutral pipeline that wires Claude Code, OpenAI Codex and Google's Antigravity CLI into maiTerm — IDE tools, live agent state, auto-resume, and bridging.
---

maiTerm integrates deeply with coding agents — **Claude Code**, **OpenAI Codex** and Google's **Antigravity CLI** (`agy`) — through a single runtime-neutral pipeline. All three connect to the same MCP/IDE server, drive the same live agent-state indicators, auto-resume after a restart, pair through [Agent Bridge](/features/agent-bridge/), and send notifications — all without a manual setup step. maiTerm detects which agent connected from its own identity, so the right integration just lights up the moment you run `claude`, `codex` or `agy`.

## Supported agents

| Agent | On by default | Integration |
|-------|---------------|-------------|
| **Claude Code** | Yes | MCP/IDE tools, hooks + the [maiTerm mod](#the-maiterm-mod-claude-code), auto-resume, Agent Bridge (fork or connect), SSH bridge, `/maiterm` skill + status line |
| **Codex** | Yes | MCP/IDE tools, lifecycle hooks, auto-resume, Agent Bridge (connect, or fork — new), SSH bridge, `maiterm` prompt |
| **Antigravity** (`agy`) — new | Yes | MCP/IDE tools, lifecycle hooks, auto-resume, Agent Bridge (connect), SSH bridge, a maiTerm plugin with the `maiterm` skill + status line |

All three get the same core treatment: live state in the sidebar and footer, tab activity indicators, auto-resume after a crash or relaunch, and notifications — all driven through the same hooks pipeline. Integration is on by default for each; it only takes effect once you actually run that agent.

### Antigravity

maiTerm treats an `agy` tab as a full agent, the way it treats Claude Code and Codex:

- **It's in the Loom, the sidebar and on your phone**, with its chat, its model and how much of its context it has used. The [Loom](/features/loom/)'s model and effort menus work for it too.
- **What it's stopped at reaches you.** Antigravity has no hook for its permission prompts, so maiTerm reads them off the screen — a tool's, and a shell command's **Run this command?**, under the default status bar, a custom status line or both — and shows the tab as waiting for permission, answerable from the Loom, the Overlord or your [phone](/features/mailink/). Its workspace-trust dialog is treated the same way: maiTerm waits for you there rather than pressing a key.
- **It never types over your draft.** Messages maiTerm sends it — from the phone, the Loom, a peer or a follow-up — read its input box first, exactly as they do for Claude Code and Codex.
- **Its subagents show in its chat**, with their progress.
- **It resumes with its conversation** after a restart, through `agy --conversation …`.
- **Its plan reaches the board.** Antigravity is told to keep multi-step work on the [task board](/features/tasks/); a plan it keeps in its own checklist instead is imported there while [Overlord](/features/overlord/) is on, the way Claude Code's is.
- **Its replies reach your phone and the Overlord in full**, read from its own transcript.

Antigravity sessions can't be forked, so a bridge to one connects to an existing tab.

## How It Works

```
Claude Code / Codex / Antigravity CLI ←→ Streamable HTTP ←→ axum server (Rust) ←→ Tauri events ←→ Frontend (Svelte)
```

There's **one** MCP/IDE server, shared by every agent. It starts automatically when maiTerm launches and listens on a single port with a single auth token. What differs per agent is only the on-disk config a CLI reads to discover it:

- **Claude Code** — a lock file in `~/.claude/ide/`, an `mcpServers` entry in `~/.claude.json`, lifecycle hooks in `~/.claude/settings.json`, and a small [Claude Code mod](#the-maiterm-mod-claude-code) each tab's shell points Claude at.
- **Codex** — an MCP block in `~/.codex/config.toml`, lifecycle hooks in `~/.codex/hooks.json`, and a `maiterm` prompt in `~/.codex/prompts/`. If you keep Codex's files elsewhere with `CODEX_HOME`, maiTerm writes them there instead, and reads Codex's sessions from there too.
- **Antigravity** — a `maiterm` entry in `~/.gemini/config/mcp_config.json`, an allow rule for maiTerm's tools (`mcp(maiterm/*)`) in `~/.gemini/antigravity-cli/settings.json`, and a maiTerm plugin in `~/.gemini/config/plugins/maiterm/` holding its lifecycle hooks, a short rules file and the `maiterm` skill. Antigravity talks to maiTerm through a small stdio bridge that is maiTerm's own binary, so no port or secret is written to disk.

When an agent connects, maiTerm identifies the runtime from the client's own handshake — so a Codex connection never binds to a Claude tab. And **no agent needs a manual registration step**: a tab names itself on the wire, and the session links itself the moment the agent process starts. See [Acting as the right tab](#acting-as-the-right-tab).

The same server can also hand your agents **other** remote MCP servers, under one sign-in maiTerm holds for all of them — see [MCP Servers](/features/mcp-servers/).

## Choosing your agents

Agent settings live in one runtime-neutral **AI Agents** section in Preferences, with a subsection per agent. Toggling an agent on or off installs or removes its integration immediately — no restart required.

**Claude Code**

- **Enable IDE Integration** — the MCP/IDE server and tools
- **Enable Hooks Integration** — lifecycle hooks for real-time state, and the [maiTerm mod](#the-maiterm-mod-claude-code) in each tab
- **Enable Auto-Resume via Hooks** — capture session IDs and reconnect on restore
- **Enable IDE Integration over SSH** — expose IDE tools to remote Claude Code via reverse tunnel

**Codex**

- **Enable Codex IDE integration** — the MCP/IDE server and tools for Codex
- **Codex lifecycle hooks** — the 9 Codex hook events that drive state and auto-resume. Turning this off removes the hooks rather than just leaving them unrefreshed, so Codex stops reporting to maiTerm
- **Codex auto-resume** — capture session IDs and reconnect on restore
- **Codex MCP bridge over SSH** — expose IDE tools to remote Codex
- **Skip the one-time Codex hook-trust prompt** *(advanced)* — the only agent toggle off by default; Codex's one-time hook-trust approval is deliberately kept unless you opt out

**Antigravity (agy)**

- **Enable Antigravity IDE integration** — the MCP entry, the allow rule for maiTerm's tools, and the maiTerm plugin
- **Bridge SSH sessions for Antigravity** — install the plugin and its bridge on SSH hosts, so a remote `agy` reaches this maiTerm (the host needs `python3`; a host without `agy` is left alone)
- **Antigravity lifecycle hooks** — the plugin's hooks that report the session's state, tool activity and priming to maiTerm
- **Antigravity auto-resume** — capture conversation IDs and resume with `agy --conversation` on restore

The last three appear once the one above them is on.

A separate **Deshittification** section switches off the vendor-serving parts of an agent — telemetry, feedback nags, Remote Control, other people's artifact comments arriving as prompts, and the `Co-Authored-By` trailer in your commits — and stops Claude Code asking permission for its own memory writes. Those rules edit the agent's own config rather than maiTerm's, so they hold in every terminal. See [Deshittification](/features/deshittification/).

### SSH MCP Bridge

When you're SSH'd into a remote server, maiTerm bridges the MCP connection so an agent running remotely still has access to all IDE tools. A reverse SSH tunnel is set up automatically in the background — no manual port forwarding needed. For each enabled agent maiTerm writes the matching remote config (Claude Code's lock file and `~/.claude.json`, Codex's `~/.codex/config.toml` and `hooks.json`, or Antigravity's plugin and `mcp_config.json`), gracefully no-op'ing on a host that doesn't have that CLI installed. That setup runs once per login on a host, not once per tab: when many SSH tabs open together — after a restart, say — tabs on the same login share one setup run, and at most three setup connections to that login run at a time, so a busy server isn't flooded with connections it may refuse. The bridge status is shown in the tab bar with a bolt icon (green = connected).

If a tunnel goes down — a network blip, or your Mac putting its displays to sleep — maiTerm rebuilds it on its own, backing off between attempts and staggering the tabs that share a host so they rejoin one connection rather than all re-authenticating at once. A tab whose shell has since `ssh`'d somewhere else follows the shell instead of being reconnected to the host it left.

A rebuilt tunnel comes back on **the port it had**. An agent learns maiTerm's port once, when it starts, and keeps it for life — so a tunnel that reconnected on a different number would leave every agent already running on that host talking to a dead port, with each of its tools answering "Unable to connect". While tabs are riding on it, a reconnect keeps asking for its own port for several seconds (the remote end can take that long to let go of the old connection). Sometimes the host never hears that the connection died — a router forgetting it, say — and keeps holding the port for its dead session for minutes or hours. maiTerm remembers which process on the host holds each tunnel, so it checks that the holder is still that same dead session and that the port no longer answers, ends it, and takes the port back. If the tunnel has to move anyway, it keeps asking for its old port as well, and serves it the moment the host lets go, so agents still on the old port reach maiTerm again by themselves, without a restart.

Claude Code stops retrying an MCP server after about 30 seconds, for the rest of the session, so a longer drop used to leave an agent without its tools even once the tunnel was back. In a tab running [maiTerm's mod](#the-maiterm-mod-claude-code), maiTerm now has Claude reconnect the servers that session had lost — maiTerm's own and the [ones it serves](/features/mcp-servers/) — once the connection returns and the agent is between turns. Nothing is typed, so a draft in the input box stays there. It waits about 20 to 40 seconds after the connection returns, and longer each time if the connection keeps dropping, up to about five minutes.

#### Two computers, one remote account

The remote configuration files live in the account's home directory, one copy shared by every session on that host — so if they named a particular maiTerm's connection, whichever machine connected last would own the account and every agent belonging to the other one would silently lose its tools and its hooks. A laptop and a desktop are enough to hit that; so are your own dev and release builds.

Those files now name no maiTerm at all. Each agent works out which one to talk to from **its own terminal session's environment**, which maiTerm sets per tab when it opens the connection — so every machine writes identical bytes and there is nothing left to fight over. maiTerm also asks the remote host for a fixed port of its own rather than taking whatever it's given, and a tab that was told the old number is corrected as soon as its tunnel is up. Codex's hooks on a host take the port from the session as well, rather than a number written into `hooks.json`, so a Codex agent keeps reporting to maiTerm when its tunnel comes back on a different port.

It now keeps that port, too. Tunnels are closed when maiTerm exits, and anything an earlier run left behind is cleared out at startup instead of squatting the port and pushing the next launch onto a different number. If you have more than one copy of maiTerm running — a dev build beside a release one — the cleanup only ever removes connections nobody owns, never the live ones belonging to the other copy.

One consequence worth knowing: a remote shell that **maiTerm didn't start itself** — one you opened inside `tmux`, or after `su`, or by typing `ssh` in another window — has none of that environment and can't reach maiTerm at all. (Before, it would reach *some* maiTerm, often the wrong one.) The remedy depends on how many tabs you have open to that host:

- **One tab on the host** — maiTerm leaves the values in `~/.aiterm`, so `source ~/.aiterm` in the stray shell is enough.
- **Several tabs on the same host** — that file is deliberately *removed* rather than written. Every tab on a host shares one tunnel, so a shell with no environment of its own can't be told apart from its siblings, and a fallback file would quietly hand it another tab's identity. Start the shell from a maiTerm tab instead.

`claude mcp list` names what's missing if you're not sure which case you're in.

## Available Tools

Both agents connect to the same MCP server and can call the same tools.

### Editor Tools

| Tool | Description |
|------|-------------|
| `getOpenEditors` | List open editor tabs (path, language, dirty state) |
| `getWorkspaceFolders` | Workspace root paths |
| `getDiagnostics` | Language diagnostics for a file |
| `checkDocumentDirty` | Check if file has unsaved changes |
| `saveDocument` | Save file to disk |
| `getCurrentSelection` | Active editor selection + cursor |
| `getLatestSelection` | Most recent selection in any tab |
| `openFile` | Open file in editor tab (with optional line/text selection) |
| `openDiff` | Show side-by-side diff for review (blocking — accept/reject) |
| `showDiff` | View a git diff read-only (non-blocking) |
| `closeAllDiffTabs` | Close all pending diff tabs |

### Workspace & Tab Navigation

| Tool | Description |
|------|-------------|
| `listWorkspaces` | List all workspaces with panes, tabs (IDs, display names, types, active state, notes) |
| `switchTab` | Navigate to a tab by ID (auto-resolves workspace and pane) |
| `getTabContext` | Get recent terminal output or editor content for tab discovery |

### Notes Management

| Tool | Description |
|------|-------------|
| `getTabNotes` | Read notes for a tab (defaults to active tab) |
| `setTabNotes` | Write or clear notes for a tab |
| `listWorkspaceNotes` | List workspace-level notes (IDs, previews, timestamps) |
| `readWorkspaceNote` | Read full content of a workspace note |
| `writeWorkspaceNote` | Create or update a workspace note |
| `deleteWorkspaceNote` | Delete a workspace note |
| `moveNote` | Move notes between tab and workspace (with conflict detection) |
| `openNotesPanel` | Open, close, or toggle the notes panel |
| `setNotesScope` | Switch notes panel between tab and workspace views |

### Tab State & Preferences

| Tool | Description |
|------|-------------|
| `getActiveTab` | Get the currently active workspace, pane, and tab info |
| `setTriggerVariable` | Set or clear a trigger variable for a tab |
| `getTriggerVariables` | Read all trigger variables for a tab |
| `setAutoResume` | Enable/disable auto-resume with optional command/cwd/ssh overrides |
| `getAutoResume` | Get current auto-resume configuration for a tab |
| `getPreferences` | Read maiTerm preferences |
| `setPreference` | Update an maiTerm preference |
| `findNotes` | Search all tabs and workspaces for notes in one call |
| `getDiagnostics` | App diagnostics — version, PTY stats, memory, WebGL state |
| `readLogs` | Tail the log file with level filter and search |
| `getClaudeSessions` | List all active agent sessions across tabs with state, tool, and model info |
| `listWindows` | List all maiTerm windows with workspace summaries |
| `createBackup` | Create a state backup on demand |
| `sendNotification` | Send a toast or OS notification from your agent — from a [muted](/features/workspaces/#muting-a-tab-or-workspace) tab it reports that nothing was shown |
| `setMuted` | Mute or unmute notifications for a tab or a whole workspace — only when you ask it to |

### Agent Bridge

| Tool | Description |
|------|-------------|
| `sendToBridgedAgent` | Send a message to the peer agent this tab is bridged with — async, the reply arrives as a new prompt turn |
| `getBridgedAgent` | Report whether this tab is bridged and, if so, the partner's label and working directory, and its window when that's another one |

An agent can also ask for a bridge itself with `bridgeWith` — a request you approve, like a mesh change — and close its own at once with `disconnectBridge`; see [Organising tabs, meshes and maiTerm](#organising-tabs-meshes-and-maiterm). See [Agent Bridge](/features/agent-bridge/) for the full feature.

### Tasks

| Tool | Description |
|------|-------------|
| `listTasks` | List the project's tasks, grouped by workstream — this tab's or the whole workspace, narrowed to what's *ready to start*, ranked and bounded |
| `createTasks` | Create a batch of tasks, optionally into a named workstream |
| `updateTasks` | Update a batch — status, title, detail, workstream, assignee, dependencies, an appended note, and a [question for you](/features/tasks/#when-an-agent-stops-on-a-question) |
| `deleteTasks` | Remove rows or whole workstreams for good — never another tab's unfinished work, nor a task something unfinished still waits on |

Four batched tools over one list you and your agent both edit. A question put on a task is how an agent asks you for a decision or for something only you can do: agents are told it's the one way to ask, so you aren't notified twice for the same question by an `AskUserQuestion` as well. Work an agent filed by mistake is normally *retracted* to Dropped, which you can reverse; deleting is for rows that should never have existed, and it is [guarded](/features/tasks/#deleting-is-guarded). See [Tasks](/features/tasks/) for the full feature; it can be switched off entirely in **Preferences → AI Agents → Task tracking**, which removes both the tools and the instruction that goes with them.

### Workspace stack

| Tool | Description |
|------|-------------|
| `listStack` | What this project runs and what state each service is in — status, uptime, port or URL and where that address came from, command, last exit code |
| `getServiceOutput` | A service's recent output — its log |
| `startService` / `stopService` / `restartService` | Start, stop or restart one service |
| `startStack` / `stopStack` | Start every auto-start service, or stop everything running |
| `waitForService` | Block until a service announces it's serving, and show its last lines if it doesn't |
| `updateService` | Correct an address maiTerm read wrong or supply one it couldn't read, leave a one-line note, or edit the definition |
| `createService` | Register a service — or, called with no arguments, return what this directory already declares |
| `removeService` | Retract a service definition (never one a human created, never one that's running) |

Every agent session is also told what the workspace runs and what's up right now — including where each service is serving, because maiTerm reads that address out of the service's own output rather than waiting for an agent to notice it — so a session stops starting a dev server that's already up, and knows the URL to call without hunting for it. See [Workspace Stack](/features/stack/); the tools and the briefing are gated on **Preferences → AI Agents → Workspace stack**.

### Send files to your phone

| Tool | Description |
|------|-------------|
| `sendFilesToPhone` | Send files from this machine to your paired [maiLink](/features/mailink/) phone |

Files land in that tab's chat on the phone and in a cross-chat **Files** list. Any file type, up to 1 GB each; each path succeeds or fails on its own, so one bad path doesn't sink the batch. An agent on an SSH tab passes its own remote paths and maiTerm fetches them back over the bridge tunnel. The bytes are copied at the moment of sending, so rewriting the file afterwards can't retroactively change what you were already given.

### Follow-ups

| Tool | Description |
|------|-------------|
| `createFollowUp` | Schedule a prompt back into this tab — at a time, when a stack service comes up or stops, when a task ends, or when a watch script passes |
| `listFollowUps` | This tab's pending follow-ups |
| `cancelFollowUp` | Cancel one of this tab's follow-ups |

An agent's way to pick work back up later without you having to remember it — delivered when it's due, even mid-turn, into its own tab only. A watch script runs only after you approve it. Available while [Overlord](/features/overlord/) and **Preferences → Overlord → Enable follow-ups** are both on. See [Follow-ups](/features/follow-ups/).

### Organising tabs, meshes and maiTerm

| Tool | What happens |
|------|-------------|
| `getMeshLayout` | Every window's workspaces as meshes see them — which are [Mesh Workspaces](/features/mesh-workspace/), which are linked, and the agent tabs in each. Read-only |
| `moveTab` | Move a tab into another workspace, in this window or another — at once, unless it changes the tab's mesh |
| `moveWorkspace` | Move a whole workspace to another window — at once, unless it's a mesh linked with another in its window, which the move would break |
| `setMesh` | Make a workspace a Mesh Workspace, or stop it being one — **asks you** |
| `linkMeshes` / `unlinkMesh` | Link two workspaces directly so their agents can message each other (pairwise: a link doesn't reach a linked workspace's other links), or remove a link — **asks you** |
| `createTab` | Open a new Claude Code, Codex or Antigravity tab in a workspace, in a local folder or in a folder on an SSH host, optionally named — **asks you** |
| `bridgeWith` | Bridge this agent 1:1 with another agent's tab, in this window or another, or fork that agent into a new tab and bridge with the copy — **asks you**, and replaces a bridge either side already has |
| `disconnectBridge` | Close this agent's own [Agent Bridge](/features/agent-bridge/), at once |
| `reloadTab` | Reload a terminal tab as `Cmd+Shift+R` does — its own tab at once (only if it will come back), another agent's tab **asks you** |
| `reloadWindow` | Reload a maiTerm window, as Reload Current Window does — **asks you** |
| `restartMaiterm` | Restart maiTerm, optionally installing the available update first — **asks you** |
| `addMcpServer` | Add a remote MCP server for every agent through [maiTerm](/features/mcp-servers/) — **asks you**; the sign-in is yours to do |
| `getRequestStatus` | What became of a request the agent filed: pending, approved, done, denied or failed (which includes one that ended unanswered) |
| `listMcpServers` | The MCP servers [maiTerm manages](/features/mcp-servers/) for every agent, with their state and tools. Read-only |

Tidying up is the agent's to do: reading the layout and moving tabs and workspaces around happen straight away. The line is **who can message whom**. Anything that changes it — making or unmaking a mesh, linking or unlinking meshes, a move into, out of or between meshes, opening a 1:1 [bridge](/features/agent-bridge/) — and starting a new agent, which could ask for more, reloading another agent's tab or a window, restarting maiTerm, adding an MCP server every agent will load, posting to [Mattermost](/features/comms/#posting-needs-your-approval) outside a thread someone summoned it into or you already let it post in, linking one of your [Chrome tabs](/features/chrome-extension/#an-agent-can-find-the-tab-and-ask), [closing one](/features/chrome-extension/#closing-tabs) it didn't open itself, or [uploading a file](/features/chrome-extension/#uploading-files) from outside its project into a linked page, doesn't act. It files a request, and nothing happens until you approve it.

- **You answer it on a card**, in the [Loom's Decisions](/features/loom/#decisions) or on your phone with [maiLink](/features/mailink/), and a notification takes you there. The card is in maiTerm's own words, built from what maiTerm knows: what will change, which agents gain or lose whom, how many agents a restart would interrupt mid-turn. The agent's only say is a one-line reason, shown as a quote.
- **Only that card counts.** An agent asking you in chat, or Claude Code's permission dialog for the tool call, is not an approval — an allowlist or auto mode passes those without you seeing them.
- **You approve what the card showed.** maiTerm carries the request out from what it stored, and checks first that nothing has changed: a tab that has moved since, a mesh whose workspaces or agents differ from the card, or a different update on offer, and it fails rather than doing something you didn't see.
- **The agent is told how it went** — done, failed or denied — in its own tab. A restart is the exception: the agent is restarted instead.
- **A request waits as long as you take.** There is no deadline, and a waiting card is still there after maiTerm restarts, except one asking for a restart or a reload, which the restart has just done. What the card says is checked again when you approve it, however old it is. It ends unanswered only if the asking agent's tab, or the window the card is in, is closed, or something newer replaces it. A tab can have five waiting at once; asking for the same thing twice doesn't add a second card.

A new tab opens in the background in the workspace's active pane, and the agent that asked is told its id. A named tab in a mesh workspace joins that mesh, and its card says so. Asked for on an SSH host, the agent runs there, in the folder it named on that host, and the card says so and shows the ssh command it will go through. The host is taken as `[user@]host` or an ssh alias with at most a port, user, key file or jump host — nothing after it — so nothing can run anywhere but the place the card names. The tab comes back after a restart the way any SSH tab does: the connection, then maiTerm's bridge, then the agent.

An agent can reload its own tab straight away — it's the one interrupted — but only when the tab's auto-resume will bring it back and you haven't typed anything into its input box. The tab is replaced under a new id, as `Cmd+Shift+R` does, the agent comes back in the same conversation, and any request it has waiting on you comes with it. Reloading another agent's tab is a request, and its card says whether that agent will come back. Reloading a window is always a request: its shells and agents keep running and every tab reattaches, but unsaved editor changes in it are lost, and the card counts them for the agent's own window. If what the card said has changed by the time you approve — the tab's auto-resume, or the unsaved editors it counted — nothing is done.

A bridge follows the [Agent Bridge picker](/features/agent-bridge/#bridging-two-agents)'s rules: only Claude Code and Codex can be forked, and an agent already in a bridge isn't. Connecting to one that is bridged elsewhere replaces that bridge, and so does asking for a bridge while already in one: the card names each bridge that closes, and approving it swaps them. Asking for the partner it already has just reconnects that bridge, with no card. A fork's card says where the copy will run: on this machine, or — when the agent being forked is over SSH — on that host, showing the ssh command it will run through. If that has changed by the time you approve, nothing is done. An agent closes its own bridge without asking, since that only takes away who can message whom.

### Files

| Tool | Description |
|------|-------------|
| `revealInTree` | Point you at a file or folder in the [Files](/features/files/) column of the agent's own window. Never opens a closed column or takes the keyboard |
| `getTreeSelection` | What you've selected in the Files tree: paths only, never contents |
| `getAgentFileActivity` | The files an agent read and changed this turn or session, as maiTerm recorded them from its tool calls — its own tab's, or another agent tab's in its mesh |

Listed while **Preferences → Files → Enable Files** is on. See [Files](/features/files/#agents-can-use-it-too).

### Browser

With **Preferences → Chrome extension** on, an agent gets fifteen `browser…` tools for the Chrome tabs you linked to it: read their console errors and failing requests (with their responses), read the page, click, type, navigate, upload files and take screenshots, signed in as you, and wait for text to appear or go. A Claude Code agent is told which tabs you've linked, and what each is for, with your next message. It can also search your open tabs and ask you to link the ones it needs, but only you link a tab: from the extension, or by approving its request. It can close a tab it opened itself; closing any other is a request too. See [Chrome Extension](/features/chrome-extension/#the-tools).

### Mail (Mac)

With **Preferences → Mail → Let agents read Apple Mail** on, an agent gets six read-only tools over the accounts you ticked: `listMailboxes`, `getRecentMail`, `searchMail`, `readMail`, `readMailThread` and `saveMailAttachment`. Nothing is sent, moved or marked read, and Hive workers never get them. See [Apple Mail](/features/apple-mail/).

### Supervision

If [Overlord](/features/overlord/) is enabled and this window has an Overlord workspace, every supervised agent also gets `replyToOverlord`, and the supervisor agent gets a set of tools of its own — driving another tab, answering a prompt it's stuck at, proposing rule changes, and putting a finished session away. See [Overlord](/features/overlord/).

`getReviewBrief` is how an agent gets its own work reviewed: rules for itself, a brief to hand a fresh reviewer unchanged, and the commits to review — everything since this tab's last review, not only the newest commit. Overlord's **Review after commit** rule points the agent at it.

### Acting as the right tab

Every tool call an agent makes has to be attributed to the tab it's running in — that's what makes `getTabNotes` read *your* notes and `switchTab` mean something. maiTerm establishes that two ways, both automatic:

- **A tab names itself on every request.** maiTerm sets `MAITERM_TAB_ID` in each tab's environment, and the agent's own MCP configuration carries it as a header on every call it makes. Nothing is printed into the model's context and nothing is typed by anyone.
- **A SessionStart hook links the session.** It runs inside the tab's own shell — so it can see which tab it is — and registers the agent's session id the moment the agent process starts, which is what wires up auto-resume and hands the agent its standing instructions.

Between them, a restart, a resume, a fork or a compaction all come back correctly bound with nothing typed. That last part used to be the sharp edge: a resumed agent takes no turn until you type something, so before this there was no moment at which it could announce itself, and every restored tab sat unregistered — no tools, no hooks, invisible to maiLink and the mesh — until you noticed and re-registered it by hand.

The two sources are cross-checked rather than trusted blindly. The session is durable and wins on *which* tab; the header is exact but only as good as the shell that launched the agent, so it raises confidence when the two agree. When they disagree, or when only a deduction is available — an SSH connection re-mints its transport every few seconds, and a shell started inside `tmux` or after `su` inherits somebody else's environment — the identity is treated as **inferred**, and the tools whose effect *leaves* the tab are refused on one: messaging or listing [bridge](/features/agent-bridge/) peers, [mesh](/features/mesh-workspace/) topics, posting to a [Mattermost](/features/comms/) thread, and [sending files to your phone](#send-files-to-your-phone). Those speak under the tab's name into someone else's session, where a wrong guess can't be taken back. The refusal says so and names the fix.

#### `/maiterm init` is a repair tool now

It still exists, and it still works — but it is no longer a startup step, and agents are told not to spend an opening turn on it. Run it when identity is genuinely wrong: a stale `MAITERM_TAB_ID` inherited from another shell, or an inferred-identity refusal like the one above. Everything else takes care of itself.

### Tab Context Discovery

The `getTabContext` tool lets your agent peek at what's happening in your tabs — recent terminal output or editor file content. If you have fewer than 10 tabs, it automatically returns context for all of them, making it easy for the agent to find the right tab without you having to specify. For larger workspaces, you can pass specific tab IDs.

## Agent Hooks

maiTerm integrates with each agent's hook system for real-time session awareness — no regex triggers needed. Claude Code's hooks are registered in `~/.claude/settings.json`; Codex's lifecycle events are registered in `~/.codex/hooks.json`; Antigravity's come from the `hooks.json` in maiTerm's plugin. All of them feed the same pipeline:

- **Session lifecycle** — tracks session start, end, and compaction events
- **Active tool overlay** — see what the agent is doing right now (editing files, running bash, etc.) in the terminal corner
- **Agent state indicators** — per-tab, per-workspace, and a global footer dot show whether each agent is working, waiting for permission, or done — see [Agent State Indicators](#agent-state-indicators) below
- **Auto-resume** — automatically captures session IDs and reconnects on tab restore (see [Auto-resume](#auto-resume) below)
- **Multi-agent awareness** — `getClaudeSessions` lets any session discover other active agent sessions across tabs for coordination, and [Agent Bridge](/features/agent-bridge/) lets two sessions talk to each other directly
- **Compaction notifications** — alerts during and after context compaction
- **Model switches without the extra confirm** — newer Claude Code builds stop a `/model` switch at a "Switch model?" confirmation when the current model's cache is warm, which a switch from your phone or the [Loom](/features/loom/) can't see. maiTerm answers it for sessions running in its own tabs, so the switch you asked for goes through; a Claude session in another terminal keeps its confirm, and a Claude Code too old to know the hook isn't given it

### The maiTerm mod (Claude Code)

Every Claude tab — local, or on a host you've reached over the [SSH bridge](#ssh-mcp-bridge) — also loads a small Claude Code **mod** called `maiterm-tab`. maiTerm points each tab's shell at it, so any `claude` you start there picks it up; over SSH the bridge copies it to the host (into `~/.maiterm/claude-mod/`) and the remote shell is pointed at that copy. It comes with **Enable Hooks Integration**, and only Claude Code versions that support mods load it. An older Claude ignores it and runs on the settings hooks exactly as before. On Windows the mod isn't loaded yet, so Claude tabs there run on the settings hooks too.

The mod works from inside Claude Code rather than by pressing keys in its terminal, which changes a few things you'll notice:

- **Every event names its tab.** The settings hooks are shared by every Claude on the machine and mostly can't say which tab they came from; the mod's copy can, and its duplicate from the settings hooks is dropped.
- **Answers are given by meaning.** A permission answered from your [phone](/features/mailink/), the [Loom](/features/loom/) or the [Overlord](/features/overlord/) is handed to Claude as an allow or a deny, whichever row *Yes* and *No* sit on, and a *No* stops the turn as the dialog's own *No* does. Answers to an agent's `AskUserQuestion` go in as data, so multi-select and **Other** answers work. An answer that doesn't take is withdrawn whole rather than left half-typed. Other rows — *Yes, and don't ask again for…*, say — are still pressed as their key, because only the dialog knows the rule that row saves.
- **Prompts go around your draft, not into it.** A message maiTerm sends the agent — from the phone or the Loom, a [follow-up](/features/follow-ups/), an Overlord directive, a [mesh](/features/mesh-workspace/) or [bridge](/features/agent-bridge/) peer, a [Mattermost](/features/comms/) reply — is handed to the mod while the agent is between turns, and submitted beside whatever you're typing in its input box, which stays where it is. While the agent is mid-turn, a message is typed into the empty box, where Claude queues it or takes it into the running turn as it would your own typing; while you have a draft there, it waits, and goes to the mod once the turn ends. Slash commands and images are still typed, so they still wait for an empty box.
- **Other Claude sessions are off limits.** Claude Code lets sessions on the same machine message each other directly with its `SendMessage` tool. An agent in a maiTerm tab is refused a send to another session, and told to use `sendToBridgedAgent` instead — so a [bridge](/features/agent-bridge/) or a [mesh](/features/mesh-workspace/), which you set up, is the only way one maiTerm agent reaches another. Its own subagents and teammates are unaffected.
- **MCP servers come back after a dropped connection.** When a drop lasts long enough for Claude to give up on its MCP servers, the mod has it reconnect the ones it lost; see [SSH MCP Bridge](#ssh-mcp-bridge).
- **SSH transcripts stream.** For an agent over SSH, the mod tells maiTerm as each part of the conversation is written, so text the agent wrote before a slow tool call reaches the phone and the Loom as the tool starts, not when it finishes.

Codex and Antigravity tabs, and Claude Code versions without mods, keep the keystroke paths described on each feature's page.

## Agent State Indicators

maiTerm surfaces what every agent is doing at three levels, all driven by hooks — no terminal-output guessing:

- **Per tab** — each tab's indicator reflects its agent: a pulse while working, ❗ when it needs permission, and a green dot when it's done and waiting for input. Ordinary terminal output stays a dim dot, so a finished agent is never mistaken for a stray line of output.
- **Per workspace** — the sidebar rolls a workspace's tabs into one dot using batch semantics (`permission > working > done`). It turns green only once *every* agent in the workspace has settled, so green unambiguously means "all done."
- **Global footer dot** — rolls up every agent in the current window: red pulse = needs permission, accent pulse = working, green = finished, dim = no agents. Click it to jump straight to an agent's tab; when several agents share the dominant state, each click cycles to the next.

### Read vs. unread

A finished agent shows a **filled** green dot (unread); once you view its tab it relaxes to a **hollow** green ring (seen). This rolls up too — a workspace dot stays filled until every finished agent inside it has been seen, then goes hollow — so you can tell at a glance which completed agents still need a look.

## Auto-resume

The moment an agent's session starts, maiTerm captures its session ID and arms auto-resume so a restored or relaunched tab reconnects to the same conversation. Auto-resume is **runtime-aware**: the resume modal preselects the right command for whichever agent is running — `claude --resume …` for Claude Code, `codex resume …` for Codex, `agy --conversation …` for Antigravity — and hides itself entirely when a tab has no agent.

## Agent Bridge

Bridge two running agent sessions so they can collaborate directly — one local and one over SSH, two related projects, even a Claude Code and a Codex. Press `Cmd+Shift+L` to pick a peer session; maiTerm forks it into a split pane beside you (when the target supports forking) or links an existing tab, and the two agents talk through `sendToBridgedAgent`. Every message is stamped with the sender's real identity so the recipient knows it's a peer, not you — and the agents stay deferring to you for decisions. Bridges persist across restarts.

See the dedicated [Agent Bridge](/features/agent-bridge/) page for the full walkthrough. To scale past a single pair to a whole roster of agents that can each address any other by role — with topics, loop control, and a cockpit — see [Mesh Workspace](/features/mesh-workspace/), the N:M generalization of a bridge.

## maiLink — answer from your phone

The same hooks that drive the state indicators can ring your phone. [maiLink](/features/mailink/) is a companion app that connects directly to maiTerm over your LAN — encrypted and authenticated, with no cloud in the data path — so you can watch live transcripts, answer `AskUserQuestion` prompts, approve permissions, and interrupt a running agent from anywhere in the house. See the dedicated [maiLink Companion](/features/mailink/) page.

## File Drop & Image Paste

Drag files onto a terminal running an agent over SSH — maiTerm SCP uploads them to a temp directory on the remote and pastes the paths so the agent can read them as file references. On local terminals, file paths are pasted directly. Either way the paths are only typed onto the line, never sent, and nothing is typed while the agent is showing a permission or trust dialog. The same goes for files dragged in from the [Files](/features/files/) tree.

You can also paste images from your clipboard (Cmd+V) into an agent session. maiTerm saves the image to a temp file and pastes the path, so the agent can view it directly — useful for sharing screenshots, diagrams, or error messages without leaving the terminal.

## The `/maiterm` Skill

For Claude Code, maiTerm installs a skill that gives your agent fast slash-command access to the most common tools — `/maiterm notes`, `/maiterm tabs`, `/maiterm diag`, and more — without making it hunt through every MCP tool. It's written on launch and removed on exit, and it works the same way over SSH on bridged remote hosts. Codex gets an equivalent `maiterm` prompt written to `~/.codex/prompts/`, and Antigravity gets the skill inside maiTerm's plugin, beside a short rules file it reads at the start of every session.

It also ships a recommended **status line** for Claude Code and Antigravity. Run `/maiterm-statusline` (not Claude Code's own `/statusline`, which copies your shell prompt) and your agent installs a compact status line showing host · cwd · git branch · model · reasoning effort · context usage. The installer renders a live colored preview first, only writes a `statusline-command.sh` and the `statusLine` setting for each agent it finds on the machine (`~/.claude/` for Claude Code, `~/.gemini/antigravity-cli/` for Antigravity) (it's idempotent — safe to re-run), and tells you if `jq` is missing instead of leaving a broken line. It works on local sessions and on SSH-bridged hosts.

### Codex status line

In Codex, type `$maiterm-statusline` to preview the layout, or select it from
`/skills`. To save it for future sessions, enter `$maiterm-statusline apply`.
The layout shows the current directory, Git branch, model with reasoning effort
and percentage of live context used. It omits the cumulative token total.

To try it for the current session, enter this directly in Codex.

```text
/statusline current-dir git-branch model-with-reasoning context-used
```

maiTerm installs the skill locally and during SSH setup. Installing the skill
leaves your footer alone. Applying the preset requires Python 3 and changes only
`tui.status_line`. You can customize it later with `/statusline`.

## Dev/Production Isolation

Dev builds register as `maiterm-dev` (with display name "maiTermDev"), so development and production instances don't interfere with each other.
