# Agent requests the human approves

2026-10-10. Darryl: "mcp needs ability to manage mesh/mesh groups, but explicitly only permitted
with direct user auth; likewise ability to run update & restart with explicit auth from human",
and "for organization and read operations it doesn't require the prompt".

## 1. What agents can do

| Tool | Acts at once? |
|---|---|
| `getMeshLayout` | yes: read-only |
| `moveTab` | yes, unless it changes the tab's mesh |
| `moveWorkspace` | yes, unless the workspace is a mesh carrying a link |
| `setMesh` | never: a request |
| `linkMeshes` | never: a request |
| `unlinkMesh` | never: a request |
| `createTab` (a new agent tab in a workspace, in a local folder or over ssh on a host) | never: a request |
| `bridgeWith` (a 1:1 Agent Bridge with another tab, in any window; `fork: true` bridges with a copy of its conversation in a new tab) | never: a request, except naming its current partner, which reconnects that bridge at once |
| `disconnectBridge` | yes: the caller's own bridge only |
| `restartMaiterm` (`update: true` installs the update first) | never: a request |
| `reloadTab` (a terminal tab restarted as Cmd+Shift+R does, under a new tab id) | the caller's OWN tab at once (refused without auto-resume); another tab never: a request |
| `reloadWindow` (a window's webview reloaded, as Reload Current Window does) | never: a request |
| `addMcpServer` (a remote MCP server maiTerm signs in to and serves to every agent, docs/mcp-proxy.md §7) | never: a request |
| `listMcpServers` | yes: read-only |
| `proposeHive` (a Hive made from the agent's plan, or a Done Hive's new goal, docs/hive.md §3.7; kind `hive_propose`) | never: a request. The desktop's button opens the filled-in sheet, whose Create is the approval; the phone's Approve is that Create, made from what its card shows |
| `hiveRequestCapability` (a Hive coordinator's ask for a media capability its Hive lacks, docs/hive-media.md §8; kind `tool_setup`) | never: a request. Rust files it and carries it out: approval opens the setup sheet in the Hive's window, and the capability joins the Hive once it works |
| `startCommsThread` (a new Mattermost thread in any channel the bot can post in; `bind` links the tab to it so replies come back; kind `comms_post`) | never: a request. Chat monitoring no longer allows it: monitoring only says who may summon a tab (2026-11-09) |
| `postCommsReply` | at once in a thread the tab is bound to and allowed to post in: one a person summoned it into, or one whose first post the human approved. A request (`comms_post`) for the first post in a thread the agent bound itself (`bindCommsThread`), whose approval allows the rest, and for `thread` naming a thread the tab isn't bound to (a one-off post) |
| `bindCommsThread` | yes: binding is reading and listening; posting there is gated as above (`CommsBinding.outbound_needs_approval`) |
| `browserRequestTabs` (link Chrome tabs the agent found with `browserFindTabs`, and/or a new tab at an address, docs/browser-link.md §4.2; kind `browser_link`) | never: a request. The card is built from what the extension says about each tab at filing; approval has the extension link them (`browser_link_carry_out`), each checked again |
| `browserCloseTabs` (close Chrome tabs, docs/browser-link.md §4.4; kind `browser_close`) | at once for a tab the agent opened itself with no unsaved changes; otherwise a request, one card for all of them. The card is built from what the extension says about each tab, and says when unsaved changes are lost |
| `browserUpload` (files into a linked Chrome tab's page, docs/browser-link.md §4.1; kind `browser_upload`) | at once for files in the agent's project or scratch folder or a folder already granted for that site; otherwise a request listing every file, which may also grant a folder for that site until maiTerm quits. Copies made at filing are what the approval uploads (`browser_upload_carry_out`) |
| `getRequestStatus` | yes: read-only, the caller's own requests only |

**The line is "who can message whom".** The mesh is the one place the human decides which agents
may talk (docs/mesh-workspace.md §17; the maiterm-tab mod refuses Claude's own cross-session
messages for the same reason). Any move that changes a tab's mesh is a mesh change:
- **A tab moved within a window:** it needs approval when the source and destination resolve to
  different reachable workspace sets (`meshOf`: empty for a plain workspace, or the workspace
  plus its directly linked mesh peers).
- **A tab moved across windows:** it needs approval when either side is a mesh, because a mesh
  never spans windows.
- **A workspace moved:** it needs approval when it is a mesh with active direct `mesh_links` in
  this window (which the move breaks) or matching saved `mesh_links` in the target window (which
  the move would rejoin).

**A 1:1 Agent Bridge is asked like a mesh change** (`bridgeWith`, added
2026-10-12 on Darryl's ask). A bridge is the other way two agents come to message each other, and
maiLink has no bridge picker: on the phone the human tells an agent to bridge itself and approves
the card. The rules:
- **The caller is always one end.** Its own tab, a STATED identity (both tools are on
  `OWN_TAB_ONLY_TOOLS`), so the card's "asked by" is a side of the bridge.
- **Any window** (docs/cross-window-bridge.md). The other tab may be in another window; the card then
  names that window. A Hive's coordinator is the exception: its partner must be in its own.
- **The picker's rules, enforced when filed.** The other tab needs a running agent session. A tab
  in a live bridge is not forked. Only a runtime that can
  fork (`supportsFork`: Claude, Codex) is forked.
- **The card names what closes.** A bridge either side already has is closed by the new one, and
  the card says so for each (2026-12-23, Darryl: a tab bridged elsewhere used to be refused, and
  had to disconnect first; the picker offers such a tab too, its row saying what closes) — and
  that the other agent is told if it is running. That notice goes through the bridge's queue
  (`agentDelivery.retire`), after messages still waiting for that agent and never into a dialog or
  over a draft. Known and rare: a message still queued when the bridge closes may be dropped, or
  on a tab that is also on a mesh arrive late; the notice says it may not have arrived. The notice
  used to be typed straight in, which an agent closing its own bridge could aim at a permission
  dialog (reviews of 0c3f7de7 and 057f6b80). A fork is "a new agent" too, so its card asks *Allow
  this new agent and bridge?* and says WHERE the copy runs: forking an agent that is over ssh
  starts the copy on that host, so the card names the ssh command, and approval refuses if the
  target has since moved to another host or to local (review of c9d2419c). Two refusals keep that
  card true and clean (review of 3302b9e9): a target tab not loaded in the window has no terminal
  to read where it runs, so it is not forked by request; and a target ssh line that still holds
  maiTerm's export (`MAITERM_AUTH`) is refused rather than shown on a card the phone also gets.
  Since `cleanSshCommand` also cleans a full-path ssh and autossh (keeping the program, so the
  card shows `autossh -M 0 host`), that refusal is a backstop for a form the cleaner does not
  know.
- **No agent-written opener text.** The picker's purpose box is the human's words, and the
  bridge's opener presents it as theirs; an agent's would have been shown to it as the human's
  and never on the card, so the tools take none. The agent's `reason` is on the card, quoted.
- **A fork that fails after closing the caller's old bridge says so**, rather than "nothing was
  done".
- **Re-checked when carried out.** Each side's live partner must still be the one the card named
  (or none); otherwise "the bridges changed… ask again".
  A fork reads its target (`agentBridgeStore.forkTarget`, the picker's reading, ssh command and
  remote folder included) at that moment.
- **An agent closes its own bridge at once** (`disconnectBridge`, 2026-12-23, Darryl): it only takes
  away who can message whom, and opening one again is asked.
- **Naming the current partner reconnects the bridge at once**: it lets nobody message anybody new.

Verified on dev 2026-10-12 over the real MCP path (an HTTP client sending the tab's
`x-maiterm-tab`): connect, disconnect and fork each filed, drew the right card, and on approval
did what the card said; bridging with a tab that has no agent was refused at filing.

**A new agent is always asked** (`createTab`, added 2026-10-10 on Darryl's ask; any agent may
call it, not only the Overlord). The card is needed in a plain workspace too, not just a mesh.
The new tab is another agent session that can itself ask for more, so the card is where the
human sees agents being started. How it works:
- It opens in the workspace's active pane, in the background, and starts the agent through the
  same launch as the phone's "new conversation" (`workspacesStore.openAgentTab`). The launch
  rides the auto-resume replay.
- A local folder must exist when the agent files the request and again when the request is
  carried out.
- **Over ssh** (`ssh`, added 2026-10-16 on Darryl's ask; agents used to fake it by setting the new
  tab's auto-resume by hand): `cwd` is then the folder on the host, which can't be checked from
  here. The new tab's auto-resume gets the ssh command, the remote folder and the launch, so it
  starts exactly as an ssh tab is brought back: ssh hop, bridge, then the agent. The target is
  parsed, not cleaned (`utils/sshTarget.ts`): `[ssh] [-p|-l|-i|-J value] [user@]host` and nothing
  after the host. A trailing word would be a remote command and `-o` can run a LOCAL one
  (ProxyCommand), either of which would make the card's "runs on that host" untrue.
- A `name` makes it a custom-named tab, which is what makes an agent tab a mesh member. So a
  named tab in a mesh workspace has the joining mesh's snapshot on its card, checked like a
  move's.
- The asking agent is told the new tab's id.

**Reloads** (`reloadTab` / `reloadWindow`, added 2026-10-16 on Darryl's ask, beside the restart):
- **An agent reloads its own tab at once.** It is the one interrupted, so nobody else's work is at
  stake. The reload runs 1.5 s after the tool answers (it kills the shell the call came from), and
  is refused when the tab has no auto-resume: the replacement would come up at a shell prompt and
  the agent's session would end for good. Also refused while the human has a draft in its input box (read again when it fires).
- **The replacement of a live tab is mounted** (`activate-tab`, without focus), in a workspace
  nobody is looking at too: otherwise its shell and auto-resume waited until someone viewed it.
- **Approved requests run one at a time** in a window (`onApproved` chains them). A tab reload and
  a new tab approved together in one pane each rewrote the pane's order from their own read of
  it, and the new tab was deleted (2026-10-16; `reorder_tabs` now keeps unlisted tabs too).
- **Another tab is asked.** Whatever runs there is interrupted. The card says whether its agent
  comes back (the tab's auto-resume), and that is checked again before it runs. A service tab is
  refused (that is `restartService`), and so is a tab with no live terminal (nothing to restart).
  Once a reload is done, every other reload of that tab still waiting fails at once ("another
  request already reloaded that tab"): the tab has a new id, so none of them could run.
- **A window reload is always asked.** Its PTYs live on and every tab reattaches, but what only the
  webview holds does not: unsaved editor buffers (counted on the card for the asker's own window),
  open panels and dialogs. Reloading the asker's own window settles first and tells the agent
  nothing, as a restart does; getRequestStatus has it.

**Mattermost posts** (`comms_post`, 2026-11-09, Darryl: chat monitoring "doubles as
authentication for outbound … that second part is not good"). Monitoring a channel is now only
how people summon a tab with @bot. What an agent may post is decided per thread:
- **At once**: a thread a person summoned the tab into (they asked for an answer), or one whose
  first post the human approved.
- **Asked**: a new thread (`startCommsThread`, any channel the bot can post in), a post in a
  thread the tab isn't bound to (`postCommsReply` with `thread`, a one-off), and the first post in
  a thread the agent bound itself (`bindCommsThread` binds at once, to read and listen, and sets
  `CommsBinding.outbound_needs_approval`; approving that post clears it).
- **Two shapes for the agent**: a one-off (`bind: false`, or `thread`) passes information on and
  nothing comes back; a link (`bind: true`, the default) binds the tab to the new thread with
  every reply delivered, for when it needs an answer.
- **The card shows exactly what goes out.** The message is stored in the request and shown as the
  agent's words; attachments are copied when it is filed, with a SHA-256 of each, into
  `<app data>/comms-out/` (0700: never a shared temp dir, where another Linux user could swap a
  copy), so a file the agent changes afterwards is not what is posted, and a copy that no longer
  matches its hash posts nothing. A copy is removed once its request is carried out, and any
  copy no open request points at (denied or ended) on the next filing or
  carry-out. The files are read first, then that clean-up, the copying and the filing run under
  one lock (`OUTBOUND_STAGING`), so one agent's post never clears another's copies.
  The card names the channel and the thread's permalink, the bot it posts as, each file and its
  size, and whether the tab is linked afterwards. It reaches the phone like any card, so whatever
  the agent wrote is on the phone too.
- **Carried out in Rust** from the stored arguments (`claude_code::server::carry_out_comms_post`,
  called by the filing window through `comms_carry_out_request`); the outcome the agent is told
  carries the post's root_id and permalink. The binding cap is checked again then: a thread
  opened when the tab is full is posted unbound and the agent is told.
- `bindCommsThread`, `postCommsReply` and `startCommsThread` are own-tab-only: a card names its
  caller, and a post goes out as the tab's.

## 2. Where the approval lives

`src-tauri/src/agent_requests.rs` keeps the requests, process-wide. A request moves through these states:

| Status | How it gets there |
|---|---|
| `pending` | filed |
| `approved` | the human approves |
| `done` / `failed` | the window carrying it out reports back |
| `denied` | the human denies |

**A pending request has no deadline** (2026-12-24, Darryl: the 30-minute limit, a day for Hive
cards, only lost track of work). It ends unanswered, as `failed` with the reason, in three cases:
- the asking tab is gone (closed, or deleted from the archive; an archived tab still counts);
- the window that filed it was closed, since only that window draws and carries out its card;
- something replaced it (a newer proposal, a newer land of the same work, a reload already done).

`end_orphaned` finds the first two on the windows' own reads of the list, never when the state file
failed to load. Moving a tab or workspace to another window doesn't move a card.

**A waiting request survives a restart** (2026-12-24). The pending ones are saved in
`<app data>/agent-requests.json` (0600), under the same ids, on every change. What isn't saved:
- **Anything answered.** An approval is taken off the disk before it runs, so maiTerm stopping
  halfway never brings back a card whose approval would post or open it twice (when that write
  fails, nothing runs and the request fails). The agent isn't told
  how that one ended, and an outcome not yet delivered is lost.
- **`restart`, `tab_reload`, `window_reload`:** the restart has done what they asked for.
- **`hive_land`, `hive_undo`:** the Hive files its own again at startup (`refile_pending`).

A kind this build doesn't know is left out on load, and an unreadable file is moved aside. A window
renamed `main` at startup keeps its requests (`remap_id`). The staged attachment copies stay as long
as their request does. An approval given (from the phone) before the window has loaded reaches
nobody and fails after 5 minutes: rare, and nothing is done.

**A reload's new tab id is carried into its requests** (`remap_id`): the asker, and every mention
of that tab in the stored arguments. So an agent may reload its own tab with a request waiting.

An approval nobody reports back on within 5 min (30 min for a restart, which may install an update first — `RESTART_APPROVED_TTL_MS`) becomes `failed`.

**Only `decide` moves a request out of pending.** Two things call it:
- the Tauri command behind the card's button (`decide_agent_request`);
- in protocol 0.23, the phone's authenticated endpoint.

No MCP tool reaches either. Two things were considered and rejected as the approval:
- **The agent's AskUserQuestion.** Its answer is whatever the agent says it was.
- **Claude's tool-permission dialog.** An allowlist (`mcp__maiterm__*`) or auto mode passes it
  without the human seeing it.

**The card's words are maiTerm's.** The handler builds the summary and the effects from maiTerm's
own state when the request is filed. The agent supplies only `reason`, and the card shows it as a
quote. The window carries out the request from the arguments stored in Rust, and first re-checks
that the world still matches the card:
- a tab that has moved since, fails;
- a move into another window's mesh fails if the workspaces of that mesh changed (`meshElsewhere`);
- an MCP server's card is built again (`mcpCard`) and fails if it would read differently: who gets
  it, who you sign in with, a name now taken;
- a Mattermost post fails if another server or another bot is connected (`comms_card_holds`);
- a Hive's settings change fails if any of its lines would read differently (`apply_shown`);
- for an update, a different version on offer than the one approved, fails.

Right after a restart a bridge waits up to 90 s for the other agent to come back (`agentUp`). The
browser kinds don't wait: until the Chrome extension reconnects (within 30 s) an approval fails and
the agent asks again.

**A mesh request stores what its card named.** It records the workspaces of each mesh involved
and the agent tabs in them. The executor refuses ("the meshes changed… ask again") if those
differ at approval. Moves that don't touch a mesh are ungated, so without this check an agent
could fill a plain workspace with agents between the card and the click. The approval would then
link agents the card never mentioned (review of ffb76a7f). `mesh_enable` is the one exception:
its card says agents added later join too.

**The phone approves with a paired device's token only** (`authorize_human`). The dev bearer
token is in plain text in the maiLink data dir, and the API listens on every interface, so any
local agent could otherwise `curl` its own approval (review of c11db1f3). The watch-script
approve and reject routes got the same gate, and so did `/respond` (permission and question
answers) and task answers and dismissals: Darryl's call, 2026-10-10, since with the dev token a
local agent could answer another tab's permission prompt.

**Identity.** Every tool that changes something is on `PEER_ADDRESSING_TOOLS`, so it is refused on
an inferred identity. The ones that file requests, and `getRequestStatus`, are also on
`OWN_TAB_ONLY_TOOLS`, because the card names the caller as the agent asking.

**Limits.**
- A tab may hold at most 5 pending requests.
- Filing an identical pending request returns the first one instead of adding a second card.

## 3. The path

1. The tool routes to the window that owns its target (`target_owner_window` in server.rs: by
   `tab_id` or `workspace_id`). Only that window holds the target in its stores.
2. That window's handler (`agentRequests.svelte.ts`) acts at once, or calls `file_agent_request`.
   Filing raises a request notice that opens the Loom's Decisions when clicked.
3. The human answers on `AgentRequestCard` (the Decisions queue of the window that filed it —
   windows are isolated, so another window's Decisions doesn't show it; the phone shows them
   all). That window is the TARGET's, which need not be the asker's: the Overlord in one window
   asking to reload a tab in another. Its card then goes on the tab it acts on, its notice names
   that tab, and the Decisions queue lists it whatever the asker's state (`requestShownOn` /
   `askerInWindow`). Until 2026-12-17 such a card was drawn by no window and could only be
   answered from the phone. The card has the same click
   guards as `ScriptApprovalCard`:
   - nothing is decided in a card's first 1.5 s after it appears or its list moves;
   - the second click of a double-click is ignored.
4. Rust emits `agent-request-approved` to the filing window, which reads the request again (a tab
   may have been reloaded while it queued behind another), carries it out and calls
   `settle_agent_request`.
5. `agent-request-settled` reaches every window. The one holding the requesting tab's terminal
   tells its agent through `overlordStore.tellTab`, the board-notice path: idle, or typed into a
   busy Claude tab's empty box, never over a draft.
   - An agent that isn't up yet (a card answered right after a restart) is tried again for 10 min.
     Up means it announced itself in this run (`agent_announced`: a session, or its mod polling): over ssh the connection alone counts as an agent, and
     the text would go to a login prompt or the remote shell.
   - A restart is not reported this way: the agent is restarted instead.

**A Hive's settings change** (`hive_settings`, docs/hive.md §3.4) is Rust-filed the same way from
the coordinator's `hiveChangeSettings` and carried out by `hive::change` on approval; a newer one
stands alone, limited to five waiting like any tab's.

**A Hive's media ask** (`tool_setup`, docs/hive-media.md §8) is Rust-filed from the coordinator's
`hiveRequestCapability`, limited to five waiting like `hive_settings`. Its approval is carried out
by `hive::tool_setup`: it emits `hive-tool-setup-approved` to the Hive's window, which opens the
setup sheet, and settles at once with what happens next. `decide` routes each Hive kind by name
(`hive_route`), and a Hive kind it doesn't know is settled failed rather than run as a land. An
`mcp_add` from a Hive agent for a media provider's URL is refused, pointing at the ask.

**A Hive's land** (`hive_land`; `hive_undo` reserved) takes a different path (docs/hive.md §8.1,
§8.3, `hive/land/approval.rs`). Rust files it itself (`file_hive`) from the coordinator's tab, and
`file_agent_request` refuses both kinds, so no window or agent tool files one. One card per land,
exempt from the five-per-tab limit, filed again at startup under its own id.
`decide` hands an approval to Rust, not to a window; Rust settles it and tells the coordinator as
`⟦HIVE LAND⟧`, so the windows skip Hive kinds in steps 4 and 5. A denial puts the land's
worker back in Reported.

## 4. The phone

maiLink protocol 0.23, §4.4: `GET /requests`, `POST /requests/{id}/approve|deny` (`decide` with
`by: "phone"`), the WS `requests` frame, `Chat.requestsWaiting`, and the doorbell kind `request`,
pushed into the doorbell's ring queue when a request is filed. An approval reply waits up to 15 s
for the outcome, except for a restart.

## 5. Not done yet

- **Codex tabs** hear the outcome only when idle (the busy-tab path is Claude-only), and otherwise
  through `getRequestStatus`.
