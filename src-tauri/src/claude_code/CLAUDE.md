# Claude Code IDE Integration

maiTerm exposes an MCP server that Claude Code CLI discovers and connects to, providing IDE-like capabilities.

Codex shares this server through `/mcp`. See the [Codex integration review](../../../docs/codex-integration-review.md)
for its current gaps and acceptance criteria (2026-09-07; C7 fixed, C1–C6 outstanding). It
also carries the captured codex-cli 0.153.4 hook trace — the authoritative event order and
payload shapes, including the fact that `PermissionRequest` fires BEFORE the approval flow
decides anything and carries no `tool_use_id`. Read it before changing Codex hook handling.

## Architecture

```
Claude Code CLI ←→ WebSocket/SSE ←→ axum server (Rust) ←→ Tauri events ←→ Frontend (Svelte)
```

**Backend** (`src-tauri/src/claude_code/`):
- `server.rs` — axum router with WebSocket (`/`) and SSE (`/sse` + `/message`) endpoints. Random port (10000–65535), 32-char auth token.
- `protocol.rs` — JSON-RPC request/response types, `tool_list_response(ToolGates)` (`ToolGates::from_prefs`; the 12 browser tools are gated on `browser_link_enabled`; the 3 task tools are gated on the `tasks_enabled` preference, the 11 stack tools on `stack_enabled`, the 3 follow-up tools on `Preferences::follow_ups_live()`; `escalations_to_overlord` only picks `replyToOverlord`'s description — whether a tab escalates and waits, or asks its human, docs/overlord.md §9.1.2), `initialize_response()`
- `lockfile.rs` — writes `~/.claude/ide/{port}.lock` for discovery, registers `mcpServers.maiterm` (or `maiterm-dev`) in `~/.claude.json` (stripping the legacy `aiterm`/`aiterm-dev` key on write — rebrand migration), registers hooks in `~/.claude/settings.json`

**Frontend** (`src/lib/stores/claudeCode.svelte.ts`):
- Listens for `claude-code-tool` Tauri events
- Dispatches to tool handlers (getOpenEditors, openFile, openDiff, etc.)
- Responds via `claude_code_respond` Tauri command

**Enabled by**: `preferences.claude_code_ide` (default true). Server startup is two-phase: `prepare_server()` runs synchronously inside Tauri's `setup()` (binds the TCP port, writes `~/.claude.json`, hooks, skill), then `serve_server()` runs as a background tokio task that adopts the pre-bound listener and runs `axum::serve`. The sync prep is load-bearing — frontend doesn't load (and no PTY can auto-resume `claude --resume …`) until `~/.claude.json` has the current port.

## Tools Exposed

| Tool | Description |
|------|-------------|
| initSession | **Repair, not a startup step** — the `x-maiterm-tab` header and the SessionStart hook already register tab + session (see Connection tab affinity). Call it to re-bind after a stale `$MAITERM_TAB_ID`, an inferred-identity refusal, or `/maiterm init`. Never batch it with other maiterm calls, which would race the registration |
| getOpenEditors | List open editor tabs (path, language, dirty state) |
| getWorkspaceFolders | Workspace root paths |
| getDiagnostics | App version, tab/PTY counts, WebGL status, FPS, memory/CPU, performance metrics |
| checkDocumentDirty | Check if file has unsaved changes |
| saveDocument | Save file to disk |
| getCurrentSelection | Active editor selection + cursor |
| getLatestSelection | Most recent selection in any tab |
| openFile | Open file in editor tab (with optional line/text selection) |
| openDiff | Show side-by-side diff for review (blocking) |
| showDiff | Open read-only diff tab comparing file to a git ref (default HEAD). `ref` `"@turn"` / `"@session"` (exactly; `@~2` stays git) diffs against the caller's turn baseline (docs/file-tree.md §14): judged as own-tab-only (`is_baseline_diff` + `own_tab_refusal`) and handed the STATED caller as `__maitermCallerTab`, so another tab's baselines are never served |
| closeAllDiffTabs | Close all pending diff tabs |
| listWindows | List all maiTerm windows with IDs, labels, and workspace summaries |
| listWorkspaces | List all workspaces with panes, tabs, archived tab count (IDs, display names, types, active state, notes, Claude state) |
| switchTab | Navigate to a tab by ID (auto-resolves workspace/pane) |
| getTabNotes | Read notes for a tab (optional tabId, defaults to active) |
| setTabNotes | Write/clear notes for a tab |
| editTabNotes | Precision edit: find old_string in notes, replace with new_string (must match uniquely) |
| listWorkspaceNotes | List workspace-level notes (IDs, previews, timestamps) |
| readWorkspaceNote | Read full content of a workspace note |
| writeWorkspaceNote | Create or update a workspace note |
| deleteWorkspaceNote | Delete a workspace note |
| moveNote | Move note between tab and workspace (with conflict detection) |
| getTabContext | Get recent terminal output/editor content for tab discovery |
| openNotesPanel | Open/close/toggle the notes panel for the active tab |
| setNotesScope | Switch notes panel between 'tab' and 'workspace' views |
| getActiveTab | Get the currently active workspace, pane, and tab info |
| setTriggerVariable | Set/clear a trigger variable (e.g. claudeSessionId) for the CALLER's own tab. On `OWN_TAB_ONLY_TOOLS` + `PEER_ADDRESSING_TOOLS` (2026-10-23): variables are interpolated unescaped into the tab's auto-resume command, so another tab's would plant a command in its next spawn |
| getTriggerVariables | Read all trigger variables for a tab |
| setAutoResume | Enable/disable auto-resume with optional command/cwd/ssh overrides, for the CALLER's own tab only (same two lists, same reason) |
| getAutoResume | Get current auto-resume configuration for a tab |
| findNotes | Search all tabs and workspaces for notes, returns previews |
| sendNotification | Send in-app toast notification (title, body, type). Answers `sent: false, muted: true` for a muted tab rather than claiming it was shown |
| setMuted | Mute/unmute a tab or workspace (docs/mute.md) on the human's say-so: own tab by default, `scope: 'workspace'`, `target` for another in this window. On `PEER_ADDRESSING_TOOLS` |
| readLogs | Read recent maiTerm log entries (filterable by level, search string) |
| getPreferences | Return current preferences with metadata (filterable by query) |
| setPreference | Update a single preference by key |
| createBackup | Create gzip-compressed backup of entire maiTerm state |
| getClaudeSessions | All active Claude sessions across tabs (state, tool, model, cwd) — multi-agent coordination |
| listArchivedTabs | List archived (suspended) tabs with names, dates, restore context |
| restoreArchivedTab | Restore an archived tab back into the active workspace |
| sendToBridgedAgent | Send a message to a peer agent. 1:1 bridge: omit recipient/topic (or name the partner). Mesh Workspace: recipient (role/handle) + topic required. A tab can have both — routing follows the ARGUMENTS, not membership. Async — reply arrives as a new prompt turn |
| getBridgedAgent | Report whether this tab is bridged and, if so, the partner's label/cwd; in a mesh also the roster (`mesh`), both when the tab has both |
| listBridgedPeers | Mesh only: roster of reachable peers — handle (tabId), role, cwd, purpose, live |
| listTopics | Mesh only: conversation topics — id, label, state, owner, participants, turn count |
| startTopic | Mesh only: start/reuse a topic (caller becomes owner); returns the topic id |
| completeTopic | Mesh only: owner marks a topic complete; signals participants, rejects further sends |
| bindCommsThread | Comms (/maiterm resolve): bind this tab to a Mattermost thread by permalink; returns the thread as a [REPORT]-tagged transcript, the bot's `bot_username`, and records `Tab.comms_binding`. Binds at once (reading and listening), but its first post there is a `comms_post` request (`outbound_needs_approval`). Backend-only, own-tab-only |
| readCommsThread | Comms: re-fetch the full bound thread on demand (only @mentions of the bot are auto-injected; the rest is read-on-demand). Backend-only |
| readCommsChannel | Comms: read a CHANNEL (URL `https://<server>/<team>/channels/<name>`, `<team>/<name>` or id) newest-activity-first, grouped into threads, paginated with `before` = previous `next_before`; or `thread` (id/permalink) for one whole thread. Read-only and unbound: no cursor, no staging, no posting, any channel the bot can read (a write there is a `comms_post` request the human approves). A URL on a host other than the configured server is refused. Pages are raw posts (replies count), so a thread straddling a boundary shows on both pages; an old thread with a new reply gets its root fetched. Result text is flagged as untrusted. Backend-only |
| postCommsReply | Comms: post Mattermost markdown in a thread; `resolve: true` clears the binding after posting. At once only in a thread the tab may post in (summoned, or first post approved); otherwise a `comms_post` request (docs/agent-requests.md): the first post in a thread the agent bound itself, or `thread` naming one it isn't bound to. Backend-only, own-tab-only |
| startCommsThread | Comms: open a NEW thread in any channel the bot can post in, always a `comms_post` request; the approval posts it and, unless `bind: false`, binds the tab with every reply delivered. Backend-only, own-tab-only |
| sendFilesToPhone | Send files from this machine to the human's paired maiLink phone — any type, per-path success/failure, SSH paths fetched over the bridge. Copies into the maiLink asset store; refused on an inferred identity. Backend-only |
| unbindCommsThread | Comms: clear the tab's thread binding without posting (idempotent). Backend-only |
| releaseDirective | Overlord agent only: stop waiting on a tab's answer to a `driveTab` directive, freeing the `outstanding` slot now instead of at the 15-minute timeout. Drops the reply watch and the tab's `directive_unacked` card; refuses `rule_owned` mid-ritual. The deck's Release button calls the same store method. docs/overlord.md §9 |
| getTabPrompt | Overlord agent only: what is blocking a tab — `permission` (tool gate: tool + detail) or `question` (AskUserQuestion: the questions and options), plus the `prompt_id` stale-guard |
| answerTabPrompt | Overlord agent only: answer that prompt with the human's authority, through the SAME responder the phone uses (runtime-specific permission keymap, one-shot selector guard, submit confirmation). Ledgered. Doctrine requires escalating consequential decisions to the human instead |
| archiveTab / closeTab / deleteArchivedTab | Overlord agent only: take a tab out of the window (recoverable / irreversible) and prune the archive. Each takes `tab_id` **or** `tab_ids: string[]` (max 50) — cleanup arrives as a list, and one call per tab cost a model turn per tab. Batching is transport only: every id keeps its own `retireGuard`, its own ledger entry and its own `results[]` row, a refusal stops that tab and not the batch, and the loop is sequential because each retirement persists the pane tree. `recoverTab`/`resumeTab` stay single — they type into a live PTY. docs/overlord.md → Batched retirement |
| listStack | Stack (docs/stack.md §6.1): this project's services, one row per COPY (§14: `on`, `target`, `branch`, `commit`) — status, uptime, port/url with `endpoint_source` (observed/reported/stale), cwd, command, last exit, bound tab, note; a `shared_from` service is one row naming where it runs. Six stack tools take an optional `on` (`main`, a branch, a Hive worker); without it, the one running copy, else the own folder, and several running is refused with their names. Frontend-handled, scoped to the calling tab's workspace, gated on `stack_enabled` |
| getServiceOutput | Stack: recent output of a service's tab (`getTabContext` under the name an agent reaches for) |
| startService / stopService / restartService | Stack: the verbs. PTY writes behind `get_pty_foreground_job` — refused when the shell is busy; only the recorded pid is ever signalled. `restartService` is stop-then-start and returns as soon as the command is running — it does NOT wait for ready, and said it did until `a8c556c`. On the inferred-identity refusal list |
| startStack / stopStack | Stack: every auto-start service / every running one. Refusal list |
| waitForService | Stack: block until `ready` (≤100s — under the server's 120s `RESPONSE_TIMEOUT`, which starts before the webview sees the call); returns the last 20 lines when it is not. The target is **always** `ready`, never `running`: `running` is set at `onCommandBegin`, before the server binds, so settling for it answered "up" to a caller that then got ECONNREFUSED. `ready` comes from the output scan (a `ready_pattern` or a built-in address shape) or `updateService`; a service that announces nothing burns the full timeout and answers `running` |
| updateService | Stack: **the agent as writer** — report an observed `port`/`url`, `ready: true`, a `note`; or edit the definition. Refusal list |
| createService | Stack: register a service (idempotent by name, does NOT start it). With no name and no command returns `suggestions` from the suggester (package.json / Procfile / compose / justfile / Makefile). Refusal list |
| removeService | Stack: refused while running, refused for human-created services. Refusal list |
| getMeshLayout / moveTab / moveWorkspace / setMesh / linkMeshes / unlinkMesh / createTab / restartMaiterm / reloadTab / reloadWindow / getRequestStatus | Organisation, meshes, new agents and restart (docs/agent-requests.md). Reads and moves act at once; anything that changes **which agents can message each other** (a mesh on/off, a link, a move that changes a tab's mesh), every new agent tab (`createTab`: a workspace + local folder, or a folder on an ssh host via `ssh`, + runtime, any caller), any restart, a reload of a window or of another agent's tab (an agent's own tab reloads at once, only with auto-resume) files a request the HUMAN approves on `AgentRequestCard` (`src-tauri/src/agent_requests.rs`) — the tool returns `awaiting_approval`, and only the card's click (`decide_agent_request`) or the phone can approve; no MCP tool reaches it. Routed to the window owning the target (`target_owner_window`). All but the layout on `PEER_ADDRESSING_TOOLS`; the request filers and the status read on `OWN_TAB_ONLY_TOOLS` (the card names the caller) |
| listMcpServers / addMcpServer | MCP servers through maiTerm (docs/mcp-proxy.md §7): the list is a read (no credential in it); `addMcpServer` files an `mcp_add` request and never signs in. Refused at filing: a URL carrying a credential, a service that can't register apps (the human adds those with a client id), a name or URL already served. Frontend-handled (`agentRequests.svelte.ts`); `addMcpServer` is on both refusal lists. The proxied servers themselves are served on `/mcp/x/<id>`, not by this table |
| browserStatus / browserNavigate / browserSnapshot / browserClick / browserType / browserPressKey / browserScreenshot / browserEval / browserConsole / browserNetwork / browserWaitFor / browserUpload | Browser link (docs/browser-link.md): diagnose and drive the Chrome tabs linked to the caller (private handles `b1`… and shared workspace/window handles `s1`… with live membership checks, optional `tab`, default the agent's current tab — set only by its first link or naming one; refs carry their tab, `b1:e42`; changes it didn't make arrive as `linked_tabs_changed` on its next call). Backend-only (`browser_link::handle_tool` relays to the extension over `/browser-link`, 30 s timeout); results may carry `__mcp_content` (the screenshot image, the snapshot as plain text), which the backend-tool wrapper passes through as the MCP content array. `browserUpload` (§4.1) sends a file from the agent's project or scratch folder at once and files a `browser_upload` request for anything else. On both refusal lists, gated on `browser_link_enabled` |
| revealInTree / getTreeSelection / getAgentFileActivity | Files (docs/file-tree.md §9.6), listed while `file_tree_enabled && file_tree_agent_tools` (`ToolGates.file_tree`). The first two are answered by the caller's window (`claudeCode.svelte.ts`) and are on both refusal lists. `getAgentFileActivity` is backend-only, from the `agent_files` ledger (fed in `hooks_handler` by `record_agent_files`, off the RAW event name), with per-tree `coverage`; another tab only in the caller's mesh, judged against the STATED tab `process_message` passes as `__maitermCallerTab` |
| listMailboxes / getRecentMail / searchMail / readMail / readMailThread / saveMailAttachment | Apple Mail, read-only (docs/apple-mail.md, `src-tauri/src/mail/`): Mail's index and `.emlx` files read directly, only the accounts the human ticked (`mail_accounts`). Listed while `mail_enabled` on macOS (`ToolGates.mail`), never to a Hive worker; neither preference is in `preference_meta`. Every list/search answer carries `covered` (accounts, mailboxes, dates, `index_newest`, bodies read) so an empty page is never read as "no such mail"; mail text is flagged as untrusted. Backend-only |
| proposeHive | docs/hive.md §3.7: a local agent outside any Hive offers its human the Hive Create sheet filled in with its plan (goal, brief, plan files, folders, crew). An agent request (`hive_propose`, `lib/hive/proposalRequest.ts`): the desktop's Open makes a workspace and opens the seeded sheet, whose Create is the approval; the phone's Approve IS the Create, made from the plan its card showed (re-built and compared first, a fresh card if it moved). A Done/paused Hive on the primary folder is offered a New goal instead. Answered by the caller's window (`lib/hive/proposeHive.ts`), on both refusal lists, refused to Hive agents (`hive::refuse_agent_tool`), not listed to them or on Windows |
| getReviewBrief | How an agent gets its own work reviewed (docs/overlord.md §9.5): rules for the author, a reviewer brief to hand a subagent unchanged, and the range since this tab's last review (`Tab.last_review`, moved by each call naming a new `head`; `skip` at an already-reviewed head). The Overlord's review rule only points here. Backend-only (`review_brief.rs`), runs no git, on both identity lists, not gated on the Overlord |
| createFollowUp / listFollowUps / cancelFollowUp | Follow-ups (docs/follow-ups.md): a prompt scheduled back into the CALLER'S OWN tab — at a time (`at` / `in_minutes`), on an event (`when_service_ready` / `when_service_stopped` / `when_task_done`; a condition that already holds is refused), or when a watch script passes (`when_script` — the description RECOMMENDS it for any condition; run by `src-tauri/src/watch.rs`, approved by the human per script+folder, §5.1). If the agent has exited when one comes due, maiTerm types its resume command at an empty shell prompt first (§6.2). Frontend-handled, gated on `follow_ups_live`. The priming lists pending ones by time or condition (`follow_up_when`). **`OWN_TAB_ONLY_TOOLS`**: `own_tab_only_refusal` runs before the inferred-identity check and refuses any explicit `tabId` that isn't the connection's STATED binding — elsewhere an explicit `tabId` is itself a statement of identity, but here the question is whether the caller IS that tab (found live: a header-named connection inferred onto another tab, whose `tabId` then matched the guess). All three are also on the refusal list |

## Comms Integration (/maiterm resolve)

Binds a tab to an external chat thread (Mattermost; `provider` field is the Slack seam) so an
agent can pull a bug-report thread as a work item and post a resolution back. Module:
`src-tauri/src/comms/` (thin bot-token REST client + permalink parsing + the reply watcher).

- **Config**: `Preferences.comms_provider` / `comms_server_url` / `comms_bot_token` (single
  account per install; set in Preferences → Integrations, test via the `comms_test_connection`
  command). **Invariant: `comms_bot_token` must never be added to `preference_meta()`** — that
  omission is what keeps the token unreadable via getPreferences/setPreference.
- **Operator instructions**: `Preferences.comms_instructions` — free-text operator guidance for
  how the agent communicates on threads. Delivered as `operator_instructions` in the
  bindCommsThread / readCommsThread results (governs communication only; the authority/safety
  rules are not overridable by it). Also absent from `preference_meta()` so no chat message can
  rewrite the agent's harness.
- **Bindings**: `Tab.comms_bindings: Vec<CommsBinding>` (provider, server_url snapshot,
  channel_id, root_id, permalink, last_seen_create_at cursor, bound_at) — a tab can work several
  threads at once (the skill has the agent fan out subagents and pass `root_id` explicitly on
  every comms tool call when more than one is bound; the tools error on ambiguity). Legacy
  single `comms_binding` is drained into the list by a load migration in persistence.rs.
  Persisted — survives restart, dies with the tab; never cloned by tab/workspace duplication
  (one thread = one tab, or the watcher would double-inject). A thread bound to one tab refuses
  to bind to another.
- **Chat monitoring (summons)**: `Tab.comms_monitor` (`CommsMonitor{channels}`) — operator
  right-clicks a tab → "Enable chat monitoring…" → `CommsMonitorModal` (channels the bot is a
  member of, via `comms_list_bot_channels`; persisted via `set_tab_comms_monitor`, new channels'
  cursors start at now). The watcher's summon phase polls each monitored channel
  (`channel_posts_since`); an @bot mention in an UNBOUND thread by a user on
  `comms_pickup_users` (or an authorized user) auto-binds that thread to the monitor tab and
  injects a `[Mattermost pickup …]` message with the full transcript. Post-by-post cursor walk
  queues naturally: at capacity (`MAX_TAB_BINDINGS` = 3), busy, or offline, the cursor HOLDS at
  the summon (one-time in-thread "at capacity" reply + operator `comms-summon` notification) and
  retries when the tab frees; unauthorized mentions notify the operator only, nothing in-thread.
  Pickup users are summon-only — their messages stay [support]-tier during the work.
  Summon candidates require `create_at` past the cursor: Mattermost's `?since=` is
  **update_at-based**, so an EDIT of an old post is re-served — without the guard, editing the
  root of a just-resolved (unbound) thread re-picked the whole thread up as fresh work.
- **Outbound is the human's call, not monitoring's** (2026-11-09, docs/agent-requests.md
  "Mattermost posts"). Monitoring only says who may summon a tab. A post goes out at once only
  in a thread a person summoned the tab into or whose first post the human approved; a new
  thread, a one-off post in an unbound thread (`postCommsReply` `thread`), and the first post in
  a thread the agent bound itself (`CommsBinding.outbound_needs_approval`, set by
  `bindCommsThread`, kept false by `upsert_comms_binding` once allowed) file a `comms_post`
  request. Its approval posts the STORED message and attachment copies made at filing
  (`carry_out_comms_post`, via the window's `comms_carry_out_request`).
- **Agent-initiated threads**: `startCommsThread` lets the agent OPEN a thread rather than only
  answer one — an incident it found, a heads-up, a question for the channel. Any channel the bot
  can post in, approved per post (above); the approval posts a root post (`create_post` with an
  empty root_id), and binds the tab to it unless `bind: false`.
  Enforces the same `comms::MAX_TAB_BINDINGS` cap as summons, and seeds the binding cursor at the
  new post's `create_at` so the bot's own opener is never injected back into its session. The
  summon walk can't double-pick it either — bot-authored posts are not summon candidates.
  Attachment-only replies (3 screenshots, no caption) are delivered too: the empty-body filter in
  `new_addressed_posts` exists for join/leave noise and was silently eating them — dropped AND
  cursor-advanced, so they never reached the session and only surfaced on a manual
  `readCommsThread`. `post_has_content` now counts files as content, and on a mention-gated thread
  a caption-less upload rides along when the same author @mentioned the bot within 5 minutes
  (Mattermost splits a drag-and-drop upload from its accompanying text).
  Such bindings carry `deliver_all_replies: true`: `new_addressed_posts` drops the @mention gate
  for them, so EVERY human reply is injected (the agent asked the question — nobody should have to
  @mention a bot they didn't summon). Bot-authored/empty/already-delivered posts are still excluded,
  or the agent would answer itself in a loop. Summon- and permalink-bound threads stay mention-gated.
- **Escalation targets**: comms tool results and the summon payload carry `authorized_users` — the
  agent can't ask for sign-off without knowing whom to @mention. Deliberately read-only exposure:
  `comms_authorized_users` remains absent from `preference_meta()`, so the list can be seen but
  never edited by anything the chat can reach. The support-tier rule the agent is given (SKILL.md
  + every injected header) is **read vs. change**: read-only work on a support/pickup user's
  say-so needs no confirmation (investigate, read code, explain, reproduce, confirm a bug, answer);
  anything that changes code/data/config/scope requires an @mentioned authorized user's go-ahead.
- **Attachments (both directions, any file type)**: incoming — `Post.file_ids`/`metadata.files`
  are deserialized; `comms::stage_attachments` downloads **every** attachment under the caps
  (≤20 MB each, ≤8 per call) and stages it where the tab's agent can open it
  (`staging_target_for_tab`: local temp dir, or remote /tmp over the bridge tunnel via
  `mailink::push_bytes_remote` for SSH tabs; SSH-without-tunnel degrades to a "cannot be
  staged" note). `classify_attachment(mime, name)` sorts each file into an `AttachmentKind`
  (Image / Pdf / Text / Office / Binary) — the mime type decides where it's trustworthy, the
  filename extension fills the gaps (Mattermost commonly reports `application/octet-stream` for
  ordinary documents). **The kind never gates the download**; it only picks the extension of
  the staged copy and the guidance line (`kind_noun` + `kind_hint`): Read-it-directly for
  images/PDFs/text, "Read cannot parse the container, extract the OOXML text yourself" for
  Office, "inspect with shell tools" for anything else. Extensions are sanitized by `name_ext`
  (≤8 chars, ASCII alphanumeric) so a filename can never shape the staged path. Notes appear as
  `[attached <noun> "<name>" staged at <path> — <hint>]` lines in bind/read transcripts, watcher
  injections, and summon pickups. Outgoing — `postCommsReply`/`startCommsThread` take
  `attachments: [paths]` (any type, max 5, ≤20 MB): local tabs read the files directly; SSH tabs
  fetch the agent's remote paths back over the tunnel (`mailink::fetch_bytes_remote`), then
  `upload_file` (multipart POST /api/v4/files) → `create_post` with `file_ids`.
- **Thread receipts / cheap re-entry**: post-and-release makes a re-summon the COMMON case, so
  releasing a binding leaves a `CommsThreadReceipt` on the tab (`root_id`, `delivered_through`,
  the agent `session_id`, `released_at`).
  **A binding carries TWO cursors and the receipt must use the second one.**
  `last_seen_create_at` is the SCAN cursor — the watcher jumps it past everything a tick looked
  at, including ambient posts not addressed to the bot, so they are not re-read forever.
  `last_delivered_create_at` moves only for posts actually injected (`advance_cursor`'s
  `delivered` argument is `None` on the ambient-skip path). Trimming against the scan cursor
  would drop every ambient message the agent was never shown WHILE telling it they had been
  delivered — a false claim that also disarms the readCommsThread hatch, since the agent is
  told nothing is missing. Both release paths funnel through
  `remove_comms_binding` (server.rs), which writes it. `summon_pickup` calls `usable_receipt`:
  a receipt counts ONLY when `session_id` matches the tab's currently registered agent session
  (`sole_session_for_tab`) — a restart/resume/fresh agent saw none of the thread. That lookup
  returns None when a tab has MORE THAN ONE session row (a resume mints a new id; a SessionEnd
  that never arrived leaves the old one), because `agent_sessions` is a HashMap and letting
  iteration order decide would fail in the permissive direction. Ambiguity ⇒ full transcript. On a hit the
  pickup carries only posts after the cursor and stages attachments for THOSE POSTS ONLY,
  instead of re-sending the transcript and re-downloading every image in it. Receipts are
  bounded by `prune_receipts` (`MAX_THREAD_RECEIPTS` 20, `RECEIPT_TTL_MS` 7d), replace rather
  than stack per root, and are carried across a reload (`carry_tab_state_on_reload` — same
  session, so what it was shown still holds) but never copied by a duplicate.
  **The session-id check cannot see a compaction or a `/clear`**, which keep the same session
  id — so every pickup, trimmed or not, tells the agent that `readCommsThread { root_id }`
  returns the whole thread, and the tool description and SKILL.md say the same. That escape
  hatch is load-bearing, not decoration.
- **`MAX_TAB_BINDINGS` = 6** (was 3): the cap guarded against finished threads never being
  released; post-and-release removed that, and receipts made coming back cheap. Kept non-zero
  because each binding is a thread fetch per tick and it is the only backpressure that tells a
  channel a tab is full.
- **Watcher** (`comms::watcher_loop`, spawned unconditionally in `lib.rs` setup): every 5s scans
  tabs for bindings, fetches each bound thread, and injects **only posts that @mention the bot's
  own username** (`mentions_username`, cursor-newer, not-the-bot, non-empty) into the tab's PTY
  via `mailink::inject_text` as one bracketed paste per tick. Ambient thread chatter is never
  pushed — it's read-on-demand via `readCommsThread`; the cursor advances past it so it isn't
  re-scanned. Holds (cursor unadvanced) while the tab has no live agent session or PTY — and
  rings the operator: an undeliverable @bot reply emits `comms-reply-pending` (handled in
  `+layout.svelte` → `notificationDispatch`, deep-links to the tab), deduped per newest post so
  a held burst notifies once, re-armed after a successful delivery. Resuming the session
  delivers the held replies on the next tick. Exponential per-binding backoff on errors; auth
  failures logged once per config fingerprint.
- **Authority tiers**: each injected message is stamped `[AUTHORIZED]` or `[support]`. Authorized
  = author's username is in `Preferences.comms_authorized_users` (matched case-insensitively);
  those messages carry full operator authority. Everyone else is scoped by a **read vs. change**
  line: read-only work (investigating, explaining, reproducing, confirming a bug, answering,
  replying) needs no confirmation, while anything that CHANGES things (editing code, committing,
  deploying, migrations, deleting/resetting data, config changes, work beyond the reported issue)
  needs an authorized user's go-ahead — enforced by SKILL.md framing and the injected payload
  text, not a hard sandbox, since the agent runs in a PTY maiTerm can't intercept.
  The rule is stated canonically in SKILL.md step 4 and mirrored in the injected payload
  (`comms/mod.rs`); a delegate (mesh peer / subagent) never receives that payload, so SKILL.md
  requires the dispatcher to relay step 4 **verbatim** rather than paraphrase it. If you change
  the rule, change all three together.
  **`comms_authorized_users` is deliberately absent from `preference_meta()`** so no chat message
  can edit who is trusted — only the human via Preferences → Integrations.
- **Binding-set changes must emit**: the `@` badge and its count read `Tab.comms_bindings`, but the
  Svelte store loads workspaces ONCE at startup and owns its copy — so every binding the backend
  creates (summon pickup, `startCommsThread`, `bindCommsThread`) or clears (`resolve: true`,
  `unbindCommsThread`) was invisible to the operator, who saw a stale count while the tab sat at
  `MAX_TAB_BINDINGS` refusing summons. `comms::emit_bindings_changed` fires `comms-bindings-changed`
  ({tab_id, bindings}) on every set change (not cursor bumps) → `workspacesStore.applyCommsBindings`.
  Same class as the maiLink rule: a backend mutation of tab state needs a frontend event.
  Binding lifecycle is also logged (bind/raise/release + resulting `n/3` occupancy) — previously
  only summon pickups logged, so slots appeared to be taken and never released.
- **One injection per tab per tick**: `inject_text` is paste → settle → CR, so a second payload
  fired straight after the first lands mid-absorb and only the last survives — two summons freed
  together (an agent closing out several threads) produced ONE pickup, the other swallowed. The
  watcher tracks `injected_tabs` across BOTH phases and holds the rest (cursor unadvanced) for
  following ticks, 5s apart. Same serialization the bridge gets from its `injecting` + cooldown.
  Transient holds (this, and prompt-open) never fire the operator toast; only real stalls
  (no session / no PTY) do.
- **Release over camp**: an agent that finishes a thread posts and unbinds (`resolve: true`)
  rather than holding a slot for human confirmation — a confirmation can take hours and there are
  only 3 slots. Safe because an @mention re-summons it with the full thread, but ONLY on a
  monitored channel, so bind/read/start results carry `can_be_resummoned` + `release_guidance`
  (`channel_is_monitored`); on a non-monitored channel (bound by permalink) unbinding is a one-way
  door and the skill tells the agent to stay bound.
- **A session row is not proof an agent is there.** Both watcher phases required
  `agent_sessions` to hold a row for the tab — membership only. Rows are removed by the
  SessionEnd hook, which travels over the same transport whose death is the most common way an
  agent disappears: an SSH drop kills the remote agent AND the route its goodbye would take, so
  the row survives until the app restarts. 2026-09-08: nova's ssh closed at 08:34 ("Shared
  connection to nova closed."), the row from 09-06 stayed, and at 10:45 a summon pickup was
  pasted — trailing CR and all — into the LOCAL `dMac[~]#` prompt the tab had fallen back to,
  where the shell tried to run it. Delivery now also demands positive evidence from the process
  table: `agent_owns_terminal` → `pty::get_agent_liveness` (the mesh readiness predicate, via
  `spawn_blocking` per the pinwheel rule) and holds unless `agent_running || ssh_foreground`.
  The asymmetry is the point — a wrong "no" costs a 5s hold with the cursor unadvanced, a wrong
  "yes" types a bug report into a shell. Residual gap: an agent that exits while its ssh stays
  up still reads as live (the remote tree is invisible locally). Known false negative: an agent
  under a LOCAL tmux is outside the tab shell's descendant tree. New queue reason `no_agent`,
  which — like `at_capacity` and unlike the rest — needs the OPERATOR to act, so its toast says
  it stays queued until an agent is running rather than promising it will free up on its own.
- **Never inject over an open prompt**: `injection_blocked_by_prompt` holds BOTH watcher phases
  (reply delivery and summon pickup) while the tab's session has an open `pending_question`
  (AskUserQuestion) or is `WaitingPermission`. Those are modal selection UIs — an injected paste's
  trailing CR picks an option, so a chat message arriving mid-question answered it on the
  operator's behalf and was swallowed (both lost). Holding leaves the cursor unadvanced, so the
  message lands after the human answers. Same rule the bridge/mesh already enforce via
  `isAwaitingHumanInput` (`agents/adapter.ts`) → `deliverable()` (`agentDelivery.ts`); comms was
  the only automatic injector missing it. Prompt-holds stay quiet (no toast, no in-channel busy
  notice) since they clear in seconds — unlike the capacity/offline holds.
- **Queue reasons are distinct**: a held summon logs and notifies as `at_capacity` /`no_session`
  /`no_pty`, never one merged "busy/offline" — they need different operator actions (close a thread
  vs. resume the session), and the merged wording had operators waiting on a queue that only a
  closed thread could drain.
- **Operator kill switch**: a bound tab shows a green `@` indicator in `TerminalTabs.svelte`; its
  context menu gains "End thread binding" → `clear_tab_comms_binding` command, which clears
  `Tab.comms_binding` directly (no agent involvement, posts nothing). The watcher re-reads
  bindings each tick, so forwarding stops within ~5s. This is the human's override when the agent
  is stuck/misbehaving — severing never depends on the agent cooperating.
- **Async dispatch**: the comms tools made `handle_backend_tool` async (awaited at its single
  call site in `process_message`). New arms must never hold a lock guard across an await.
- **Skill**: the `resolve` section of `resources/maiterm-skill/SKILL.md` is the agent-facing
  orchestration (ack-before-investigating — the summon payload repeats it as `FIRST ACTION` since
  agents act on the injected text, not the skill file; then silent-while-working, one
  `**@Support:**`/`**@Dev:**`-addressed question when blocked, two-part resolution post: plain-language for support staff, `---`, technical bullets
  for devs). Posting the resolution does NOT unbind — the thread stays bound until a human
  confirms it's resolved; only then does the agent close it (`postCommsReply` with `resolve:true`,
  which posts-and-clears). A still-broken reply keeps the binding live so work continues.

## Agent Bridge (agent-to-agent bridge)

Lets two running Claude agents in different panes talk to each other. The human bridges
the active tab to another running Claude session via the **Agent Bridge picker**
(`Cmd+Shift+L`, or terminal context menu → "Connect to Agent…"), or an agent asks for one with
`bridgeWith`, which only files a request the human approves on a card in the Loom or on the phone
(docs/agent-requests.md — maiLink has no picker); `disconnectBridge` closes its own at once. The agents then converse
asynchronously via the `sendToBridgedAgent` tool; each message is injected as a real
terminal turn in the recipient's pane, so the human watches the whole exchange and can
interrupt with Esc.

**Two bridge modes (picker toggle):**
- **Fork into new pane** (default) — `establishBridge()` forks the target session
  (`claude --resume <id> --fork-session`) into a split pane beside the caller: an
  isolated peer with the target's full context that doesn't disturb the original.
- **Connect existing tab** — `bridgeExistingTab()` bridges two already-running Claude tabs
  directly, no fork/new pane (for when the split already exists, e.g. a failed
  auto-reconnect). Idempotent: re-selecting the caller's own partner *repairs* a broken
  bridge in place. A tab bridged to a third agent is taken only with `replace`, passed where the
  human was shown the bridge that closes (the picker's row, the request card).

**Human-guided opener:** the picker has an optional textarea where the human describes
the peer (what it's expert on / how to use it). The opener fed to the calling agent does
NOT fire questions immediately — it tells the agent to check in with the human first
(summarize what the peer offers, propose a few things it could ask) and wait for
direction before using `sendToBridgedAgent`. The description is in-memory (one-time, not
persisted).

**Key files:**
- `src/lib/stores/agentBridge.svelte.ts` — bridge registry (keyed by tab_id, symmetric),
  `establishBridge()` (fork + handshake), `bridgeExistingTab()` (no-fork bridge/repair),
  `primeFork()` (auto-init directive), `rehydrate()` (rebuild from persisted state),
  delivery gating, identity envelopes
- `src/lib/stores/workspaces.svelte.ts` → `forkSessionIntoSplit()` — splits the caller's
  pane and boots the forked partner (reuses the clone/auto-resume spawn path with
  `setSplitContext({ fireAutoResume: true })`)
- `src/lib/components/AgentBridgePicker.svelte` — session picker modal (mode toggle + purpose textarea)
- `claudeCode.svelte.ts` → `handleSendToBridgedAgent` / `handleGetBridgedAgent` dispatch
- `src-tauri/src/agent_bridge.rs` — **the only writer of the pairing** (`Tab.agent_bridge` on both
  tabs, one write under the lock): connect, disconnect, reload remap, release on close or archive, and the
  hand-over of messages between windows. The store's map is a memory of it, changed by what those
  commands answer (`applyChange`) or `agent-bridge-changed`, and re-read with `sync` when the two
  may differ (a refused connect, a reload, a partner in another window)

**A partner may be in another window** (docs/cross-window-bridge.md): the RECIPIENT's window types
the message through its own queue, and a message its window doesn't take within 15 s is withdrawn
and the sender told so. Never give another window's tab a delivery slot here. "Is it live"
(`isBridgedToLivePartner`) and "can this window act on it" (`isBridgedInWindow`) are two questions.

**Design decisions (v1):** async-only (no blocking RPC); fork-only (the fork *is* the
target, isolated); loop control = framing + human Esc (no circuit breaker); identity is
stamped by maiTerm from the registry (tamper-proof — recipient can't mistake a peer for
the human); bridge keyed by tab_id (survives the fork's new session id).

**Handshake (tight, routing-proof):** a forked session resumes the target's transcript,
so it inherits the target's `initSession` and won't re-bind its new MCP connection. After
the fork's Claude boots, `primeFork()` injects a directive forcing it to re-`initSession`
as its OWN tab; that tab's real `claude-init-session` event is the handshake trigger
(proves it's up, on this instance, tool-capable) — not a flaky `SessionStart` hook.

**Delivery readiness model:** per-tab `ready` (caller immediate; fork once its
`initSession` lands), `busy` (set on inject, cleared on that tab's `Stop`),
`hasCompletedTurn` (once true, `claudeState` active/idle is trusted — and a live session
is required, so a dormant/resuming partner queues instead of injecting into a shell).
Messages to a busy/dormant tab queue and flush on its next `Stop`/re-init.

**Persistence & resume (hardening):** the pairing is persisted on both tabs (`Tab.agent_bridge`),
so a bridge survives an app restart. On load, `rehydrate()` rebuilds the in-memory registry
for any pair that references each other, in whatever windows (Rust's `sanitize` has cleared the
orphans at load). `session-end` only **suspends** the in-memory bridge (keeps the durable pairing) —
the agent may auto-resume and re-bind; only an explicit disconnect or a closed tab tears it
down. Because `claude --resume` can mint a new session id, the recorded `partner_session_id`
is refreshed when a partner re-inits (`claude-init-session`), and a send-time id mismatch
**re-binds** rather than breaking. The fork's auto-resume command is *not* `--fork-session`
(that would re-fork on every resume) — once the fork has its own id, `handleEnableAutoResume`
drops the fork flag so it resumes its own conversation like any Claude tab.

**Injection:** bracketed paste (`ESC[200~ … ESC[201~`) + a deferred `\r` so multi-line
messages stay one prompt and submit cleanly into Claude's TUI.

**A bridge and a mesh coexist on one tab.** Either end of a bridge may also be a member of a
mesh workspace; nothing tears a bridge down when a mesh is enabled, and the picker offers
mesh members like any other tab. Three things make it actually work (2026-09-13):
- **One live mailbox** — `agentDeliveryLive.ts` is the single `createDeliveryController`
  both stores drive. Two instances gave such a tab two `injecting` guards, so a bridge paste
  and a mesh paste could overlap on one PTY. Slots are owner-tagged (`claim`/`release` under
  `DELIVERY_OWNER_BRIDGE` / `DELIVERY_OWNER_MESH`): a second claimant never resets the queue,
  and the entry goes away only when the last owner releases it, so a bridge disconnect can't
  drop what the mesh has queued. `+layout` destroys it once; the stores don't.
- **Dispatch by arguments** (`handleSendToBridgedAgent`) — a `recipient` or `topic` goes to
  the mesh; a bare message goes over the bridge when the tab has a LIVE one, else to the
  mesh; `recipient` naming the bridge partner (handle, label, or display name —
  `matchesPartner`) is the bridge with the topic ignored — **unless the mesh can resolve that
  name** (`namesMeshPeer`: a peer's handle, role, or former role). The mesh wins every name
  it knows, because the partner can BE a mesh peer (below) and because `partnerLabel` is a
  snapshot taken at bridge time while mesh roles get renamed and reclaimed; a name the mesh
  resolves must never be silently delivered to the old holder over the bridge. The old rule
  routed by membership alone, which sent every mesh member's bare reply to the mesh — a
  silent misroute in a 2-agent mesh, where the router accepts an omitted recipient.
- **Envelopes say which channel** — a bridge message to a mesh member tells it to reply with
  NO recipient and NO topic (its mesh envelopes say the opposite), and the opener to a mesh
  caller says the same. When sender and recipient are peers on the SAME mesh the wording
  flips: prefer the mesh (it tracks the thread, gates loops, draws the cockpit — the bridge
  does none of that), bare replies still come back over the bridge. `getBridgedAgent`
  returns both views plus a `note` that mirrors the dispatch — including the dead-partner
  case, where `bridged` is still true but a bare send goes to the mesh.

Fork mode beside a caller that sits in a mesh workspace: the fork is custom-named
(`forkSessionIntoSplit`), so it becomes a roster member once its agent registers and is
primed by both — the bridge opener and the mesh opener, in order through the shared FIFO.
That is the roster rule ("a named agent tab in a `bridge_all` workspace"), not an accident;
"Connect existing tab" mode adds no member anywhere. Such a pair is then reachable both
ways; the envelopes steer it onto the mesh, and a bridge send between them has no loop
control — by design, the same as any bridge.

## Mesh Workspace (N:M agent bridging)

A **Mesh Workspace** (`Workspace.bridge_all = true`) generalizes the 1:1 bridge: every agent
tab in it is reachable by every other, over **topic-scoped** threads, with **no broadcast**
(each message is crafted for one recipient). Full design: `docs/mesh-workspace.md`. Phase 1
is headless (agents run in normal splits); the stage/filmstrip view is Phase 2.

**Layered for testability** (each layer unit-tested, no Svelte/Tauri in the cores):
- `src/lib/stores/agentDelivery.ts` — the recipient-keyed FIFO mailbox, **shared** with the
  1:1 bridge: ONE live instance (`agentDeliveryLive.ts`) with owner-tagged slots, so a tab
  that is both a mesh member and a bridge partner has one inject guard and one queue.
- `src/lib/stores/meshRouting.ts` — recipient resolution + the topic registry. Routing keys
  off the **stable tabId handle**, never the editable role name (rename can't misroute);
  ambiguous/unknown recipient → hard error with the roster (never a silent drop). Topics are
  first-class, deduped by a **normalized label** (mirrors Rust `MeshTopic::normalize_label`);
  create-on-first-send (sender owns), owner-or-human completes, completed topics **reject**
  further sends at the tool boundary.
- `src/lib/stores/meshSend.ts` — the send orchestration: build envelope with the next turn,
  deliver, then commit topic state on success; emit a conversation edge **only on delivered**
  (phantom-edge guard). `failed` commits nothing.
- `src/lib/stores/agentMesh.svelte.ts` — the live store: derives the roster from workspace
  membership (a **named** agent tab in a `bridge_all` workspace), wires the cores to live
  state, persists the topic registry, and drives member readiness off the same hook events as
  the 1:1 bridge (`agent-init-session`/`agent-hook-stop`/`agent-hook-session-end`).

**Persistence:** `Workspace.bridge_all` + `Workspace.mesh_topics: Vec<MeshTopic>` (both
`serde(default)`). Commands `set_workspace_bridge_all` and `set_workspace_mesh_topics`
(coarse whole-registry replace — the frontend store is authoritative; the persist command
re-canonicalizes each `normalized_label` server-side as an integrity guard). Roster is
**derived, not persisted** (closing a tab removes it; renaming changes only the display
label). Tests: `meshRouting.test.ts` (18), `meshSend.test.ts` (8), Rust `mesh_topic_tests` (4).

**MCP tools:** `sendToBridgedAgent` gains optional `recipient` + `topic` (required-by-context
at runtime in a mesh, untouched for 1:1 — Codex #1); `listBridgedPeers`, `listTopics`,
`startTopic`, `completeTopic`. Dispatch in `claudeCode.svelte.ts` routes by the ARGUMENTS
(recipient/topic → mesh; bare → the 1:1 bridge if the tab has one, else mesh), because a tab
can be in both — see "A bridge and a mesh coexist on one tab" above.

## Claude Code Hooks Integration

Hooks registered in `~/.claude/settings.json` on MCP server startup, cleaned up on app exit and stale lockfile sweep.

**Local Claude tabs send their events through the `maiterm-tab` mod instead** (2026-10-08,
`claude_mod.rs`, source in `resources/claude-mod/maiterm-tab/`). A mod is a Claude Code plugin of
function hooks (early-access API, 2.1.290+). maiTerm writes it to `<data dir>/claude-mod/` at
startup, and `spawn_pty` names that folder in every tab's `CLAUDE_CODE_PLUGIN_DIRS`, behind the
same `claude_hooks` preference as the settings hooks. The mod relays the same events to `/hooks`
with `via=mod&tab_id=<tab>`, so **every** event names its tab, not only the two command hooks'.
The settings hooks still fire beneath it, and three things keep the two paths from doubling up:
- **The mod sends each event BEFORE `next(e)`.** The settings hooks run inside `next`, so its
  copy always reaches the server first.
- **The server drops the hooks' copy.** `hooks_handler` records `<session>\0<event>` in
  `AppState.mod_agent_sessions` on every `via=mod` post. It drops a Claude event that didn't come
  from the mod if the mod sent the same event for that session in the last 10 s, whether or not
  the copy names its tab (an ssh host's hooks do).
  - It used to drop every untagged event of a session the mod had spoken for in the last hour, so
    a mod that stopped mid-session (a reload that failed to load) left maiTerm deaf to that
    session for up to an hour.
  - Keyed by event and seconds, a stopped mod just lets the hooks' copies through.
- **The SessionStart/SessionEnd command hooks stand down under `$MAITERM_VIA_MOD`.** The mod
  sets that variable with `$.env.set`, and the settings hooks inherit it (verified). Priming
  comes back as the mod's `additionalContext`: with `via=mod`, the `prime=1` reply carries the
  same identity sentence the command hook echoes ahead of it.

PreToolUse comes from the mod's `tool.call` hook, not `classic.PreToolUse`, whose input lacks
the session id and the subagent's `agent_id` (gate.rs keys on both). PreModelSwitch's `allow`
is returned as the mod's own result, and so is PreCompact's block: an `auto` compaction is sent
with `&prepare=1`, and when its window takes it over as Claude's idle compaction (`prepare_before_idle_compaction`,
docs/overlord.md §7) the reply becomes `{ block }`. Anything else lets the compaction go ahead. The mod's Stop also carries `maiterm_context: { model,
window, compact_window }`: `window` from `$.session.usage()`, the only source of a Claude
session's context window since 2.1.311 dropped `[1m]` from model ids
(`transcript::record_claude_window`, read by the phone's and the Overlord's context gauges while
the transcript names that model), and `compact_window` from `$.settings.read()` + the env var,
where Claude compacts on its own (tokens, or `"auto"`: Claude's ~400k), which the Overlord
measures against (docs/overlord.md §4.05). SessionStart carries the same object, so a resumed
idle session is measured right (`transcript::record_mod_context` reads both). A Claude Code too old for mods ignores the variable, so
its tabs run on the settings hooks exactly as before. That fallback is why both paths exist.
Verified end to end against a dev instance: one event per hook, each naming its tab, every
anonymous copy dropped, and the priming delivered once.

**SSH tabs get the mod too** (2026-10-08). The bridge setup (sshMcpBridge.svelte.ts
`buildSetupScript` → `claudeModFiles`) copies it to `~/.maiterm/claude-mod/maiterm-tab` on the host.
The files come from `get_maiterm_skill_scripts().claude_mod`, which is `claude_mod::files()`. Each
file is replaced only when its contents changed (`cmp`, then `mv`), because a running Claude
reloads the mod on every write and the setup runs on every connect. The folder is per account,
and its bytes are the same from every maiTerm of a build.
- **The shell names it** with `REMOTE_CLAUDE_MOD_ENV` (`CLAUDE_CODE_PLUGIN_DIRS=$HOME/.maiterm/…`).
  It rides beside `MAITERM_PORT`/`MAITERM_AUTH` in `buildSshCommand`, the typed export, the manual
  "send env" action and `%maitermExport`. It replaces any value of the user's own in that shell,
  because prepending would add the folder again on each reconnect.
- **The mod reaches maiTerm through the same reverse tunnel** at `127.0.0.1:$MAITERM_PORT`, for
  its events, asks and inbox long-polls.
- **The remote command hooks keep posting**, and the server drops their copies (above). Only
  their SessionStart stands down under `$MAITERM_VIA_MOD`, so the priming isn't sent twice.
- **The transcript copy follows the mod's word, not only hooks.** The mod's `session.append` hook
  reports stored rows to `GET /hooks/appended` (mailink/mirror.rs `on_appended`), and the server
  fetches the delta. A local tab gets 410 and the mod stops. A report is sent ~1 s after a burst
  and again 3 s later, because a stored row reaches the file a beat after it is stored: on nova a
  report sent at once fetched nothing. Before this, a turn's text before a slow tool call waited
  for that call to end; now it arrives as the tool starts.
- **The first `claude` on a host that has never had the mod may start before the files land**:
  auto-resume types it while the setup runs. It runs on the hooks; every later start loads the mod.

**The mod brings MCP servers back after a drop** (2026-12-21). Claude retries a dropped server 5
times over ~30 s, each server on its own schedule, then gives up for the session: a tunnel down for
36 s left 75 agents without maiTerm's tools although it came back on the same port. When the mod's
inbox poll answers again after a failure, it waits 20 s for Claude's own retries, and if a server
this session had tools from before the drop has none in `$.tool.list()` it runs `/mcp reconnect all`
through `$.command.run`, not typed: a draft stays in the box. Connected servers are left
alone. The log says `[mcp-reconnect]`, with a warning when tools are still missing.
- **Connected is not "has its tools"** (2026-12-24). When the link drops again while a server that just
  came back is listing its tools, Claude logs `Failed to fetch tools`, then `reconnection successful`:
  connected, with none, and `reconnect all` passes over it. Three drops in 40 s left 60 agents like
  that. `/mcp reconnect <name>` brings them back (2.1.358), so the mod asks by name for whatever `all`
  left missing. It stops at the first server that hangs. Claude's own account of each server is on
  the agent's machine: `~/.cache/claude-cli-nodejs/<folder>/mcp-logs-<server>/<start time>.jsonl`.
- **What to bring back is what the session HAD** (noted at each healthy poll, and added to while a
  repair is open: a drop seconds after the start finds only some servers listed), never the list of what
  maiTerm serves: a server disabled in the project, added after the session started or left out of a
  Hive worker's config would count as lost on every blip.
- **Claude queues the command until the session is idle, an Esc drops it from the queue, and after an
  Esc Claude refuses it until somebody sends input.** One that didn't run is tried again as a later
  turn ends, so an agent interrupted before the link came back gets its tools after its next turn,
  not during it.
- **One that ran is never repeated for the same drop** (`all`, and each name), whatever is still
  missing; what is, is kept for the next drop. A drop during a round starts it over. While it runs
  Claude draws "Reconnecting N…" over the input box, and keys typed there are lost (a draft already
  in the box is not): a moment when the servers answer, ~30 s when one accepts and hangs, at most
  twice per drop (under `all`, then by name). Known and accepted.
- **Each recent round doubles the wait before the next** (2026-12-30: 20 s, 40, 80… to 5 min; a round
  counts for 10 min), and each tab adds its own fixed delay of up to 20 s. Without that a link that
  kept dropping got a full round per return: 1,730 commands from 61 sessions in 20 minutes.
- **It also re-lists a server whose tools changed**, when the inbox poll answers `{"relist":[…]}`: a
  remote Claude gets no stream per proxied server (docs/mcp-proxy.md §4.4).
- **`$.mcp.call` is not the way**, though its doc says it dials a server that is down: it does so
  only for one configured without headers (2.1.354), and all of maiTerm's have them.
- Not covered: the round by name for a server whose configured name has dots, spaces or colons (the
  mod only sees it rewritten in tool names, and Claude answers "no MCP server named …"; maiTerm's own
  have none); an agent without the mod (another runtime, or a Claude started without
  `CLAUDE_CODE_PLUGIN_DIRS`), a drop in the ~10 s before the session's first poll is answered
  (nothing noted yet), and a mod reloaded between the drop and the repair (another maiTerm build
  connecting to the host just then), whose remedy is the same command typed; and an agent holding a port no tunnel
  serves any more, which must be restarted.

Verified against nova (2.1.295):
- the copy matched byte for byte;
- the shell had the variable;
- the inbox was live through the tunnel, and a prompt sent through it ran;
- every hook copy of PreToolUse, PostToolUse and Stop was dropped as a duplicate;
- the remote agent's MCP calls worked.

**Answers go to the mod, not the keyboard** (`mod_asks.rs`, maiLink protocol 0.22). The mod
registers an **ask** in two places:
- the `PermissionRequest` it sends (`&ask=<id>`);
- an AskUserQuestion's `PreToolUse`, from its `tool.call` hook.

Its hook then long-polls `GET /hooks/ask?id=` in rounds of 10 s or less, because one
`$.http.fetch` dies at about 30 s. A key pressed at the desktop still wins: Claude abandons the
permission hook, and the question hook cancels its ask (`&cancel=1`).

`mailink::respond_to_prompt` (phone, Loom, Overlord) finds the ask behind the open prompt with
`mod_ask_for_prompt`, which uses only the tab's current session. A permission additionally
requires exactly one live ask. Every existing check still runs first: the prompt_id stale guard,
and the chosen row matched against the dialog on screen.

What goes through the mod:
- **"Yes" → allow.**
- **"No" / "No, …" → deny with `interrupt`**, the dialog's own No. A deny fires no hook, so the
  mod then reports `idle_prompt` itself to release the tab.
- **Question answers go in as data** (`question_answers`): a multi-select's labels and Other
  text are joined with ", ".

**Every other permission row is still pressed as its key.** That includes "Yes, and don't ask
again for: python3 *". The event's `permission_suggestions` are NOT what that row saves:
verified on 2.1.295, they hold the exact command, while the row saves `Bash(python3 *)`. Only
the dialog knows the rule.

Delivery is take-or-retract under one lock. `ok` means the hook took the answer (the ask's
`taken` flag). An ask that is untaken after 2 s, or cancelled meanwhile, is withdrawn, so
`inject_failed` with `delivery:"agent"` applied nothing and may be retried. That is why the mod
path takes no `claim_question_inject` slot.

**An ask must end when its prompt does** (review of 4211d2fd). When Claude abandons the hook, the
mod's fetch is cut and axum drops the parked poll mid-await. `PollGuard` decrements `polling` on
drop. Without it the abandoned ask counted as polled forever. The "exactly one permission ask" rule
then failed, and every later permission in that session quietly went back to keystrokes.

`hooks_handler` also settles asks from the events that close a prompt:

| Event | Asks settled |
|---|---|
| `PostToolUse` / `PostToolUseFailure` | the call's own ask, matched by agent, tool and `tool_input_fingerprint`, as `gate.rs` matches |
| `Stop`, `UserPromptSubmit`, `idle_prompt` | the main thread's asks only, because a subagent's dialog outlives the parent's turn |
| `SubagentStop` | that agent's asks |
| `SessionEnd` | all of the session's asks |

Wakeups use `notify_one`, so an answer delivered before the poll parks leaves a permit. The mod's
synthetic `idle_prompt` after a deny is sent only for a main-thread dialog (`!e.agent_id`).

Verified live on dev 2026-10-08 through `answer_tab_prompt_as_human`:
- allow;
- deny with No as row 4 of 4;
- don't-ask-again by key, saving the right rule;
- a two-question form with multiSelect plus Other.

**Prompts maiTerm sends go to the mod too** (`mod_inbox.rs`, 2026-10-08; no wire change). An
interactive session's mod keeps one long-poll open on `GET /hooks/inbox?tab_id=`, started from
`session.start` (only when `isInteractive`: a `claude -p` an agent runs inherits the tab's env). Such
a child doesn't link at all (`load()`: an inherited `MAITERM_MOD_SESSION` naming another session AND
no surface): linked, its SessionStart repointed the tab's `claudeSessionId`, and a restart resumed
the throwaway run instead of the tab's chat (2026-11-22). Its SessionStart alone is sent, renamed
`MaitermChildRun` (`child_of_event: SessionStart`) with no tab: the server records it for the dedup
under `SessionStart` and stops there, so the settings http hook's tab-less copy is dropped rather than
pooled for a sessionId-less `initSession` to claim. The new name is for version skew: an ssh host's
mod folder is shared by every maiTerm build that connects, and an older server ignores an unknown
event where it would have pooled a tab-less SessionStart. It
acks each offer (`&ack=<id>`: 204 go, 410 retracted) and then calls `$.prompt.submit({ text,
asUser: true })`. Delivery is take-or-retract with that ack, so a prompt is submitted exactly when
`deliver` reported the mod has it.

**Whether it RAN is decided by identity, never a clock or a coincidence** (2026-11-15). Claude
drops every submit after an Esc interrupt (2.1.316), so `deliver` answers a `Handover` from the
mod's `&started=<id>` report, read against the runs the mod relayed since the ack:
- `Ran`: one of those runs was this prompt. A `$.prompt.submit` carries no id, and the relayed
  `UserPromptSubmit`'s `prompt` text is the only thing that says which prompt ran, so each run is
  matched to the oldest acked prompt with the same text, whitespace-insensitive (`same_text`).
- `Dropped`: no run at all since the ack (certain, whatever the texts); the caller types it.
- `Unconfirmed`: runs, none its own. It was dropped beside a human's prompt, or it ran under a
  text a plugin rewrote: either could be true, so it is neither retyped nor counted delivered,
  and the human gets an `agent-prompt-unconfirmed` notice. A counter of runs used to read this as
  `Ran`, so the drop was lost.
- `NotTaken` (no ack: retracted), or `Pending` (acked, no report yet).

Between turns it waits up to 3 s for the report, on the report's own wakeup; mid-turn it answers
`Pending` at the ack. **`Pending` and `Unconfirmed` are not delivered and must not be typed**:
the prompt may run, or have run. The inbox settles a `Pending` one when its report comes, matched
by id however late, through its sink (`set_settle`, wired in `lib.rs` setup). A drop goes to the
draft-hold queue to be typed, once (`draft_hold::hand_back`). An unconfirmed one goes to the human. A mod that
goes away before reporting takes the prompt's fate with it: logged, never retyped (at-most-once).
Until 2026-11-15 a report past the 3 s counted as delivered, so a late drop was lost silently.
`submit_prompt` answers `Delivered::AgentPending` for both, `deliver_to_agent` `pending: true`,
and `submit_prompt_to_agent` `true` (so the frontend doesn't type it). The phone's `POST
/message` still answers `delivered` for one (a comment there says why): no wire change.

The one rule is `mod_inbox::takes_now`: a mod is polling AND the agent is between turns. There a
draft no longer holds anything: the mod submits around it.

**Never mid-turn.** A first version also took prompts mid-turn when a draft was in the box. Review
of 1e54a222 found two problems with that:
- **Order.** A prompt the mod submitted mid-turn waits inside Claude for the turn to end, while a
  later prompt typed into an emptied box folds into the running turn and overtakes it.
- **Esc.** Pressing Esc runs queued submits at once (tested), right after the human stopped the
  agent.

So mid-turn the callers' old rules stand: typed into an empty box, held over a draft. A held
prompt goes to the mod once the turn ends.

`has_unstarted` covers the race of a turn starting just as a prompt was handed over. The mod
reports `&started=<id>` once the prompt's turn begins, and until then every later prompt for that
tab follows it through the mod. Image and file sends (typed paths) are held or refused instead.

The record is cleared in two ways:
- **A mod that polls again after a lapse.** Its prompts went with the old process, so a restarted
  agent never inherits them.
- **An expiry of 6 h.** Turns run long, so a 10-minute expiry let a later typed prompt overtake one
  still queued (second review).

`offerable` keeps slash commands and `!` bash-mode commands (submitted, both reach the model as
words and never run) and empty text on the keyboard.

Callers go through one function per side:
- Rust: `mailink::submit_prompt`. Used by the phone's text send, the draft-hold worker, the Loom
  composer, both comms paths, and `deliver_to_agent` (`draft_hold::deliver_or_hold`) — which
  is how board notices and driveTab's `process` directives reach a tab (2026-10-19).
- Frontend: `agentPrompt.ts::deliverPrompt`. Used by `injectPrompt` (mesh, bridge and
  follow-ups), driveTab's `slash` sends, ritual steps and the Overlord's own nudges.

**Mid-turn is not a hold for any caller** (2026-10-19). When the mod doesn't take a prompt (it
never does mid-turn), the prompt is typed into the busy agent's box, which takes it like the
human's own typing. What holds is a dialog, a draft or the human's last 2 s of typing
(`draft_hold.rs`). A slash command still waits for idle.

The draft gates (`draft_blocks_prompt`, follow-ups' `holdReason`, driveTab's `noDraft`) stand down
when the mod takes the prompt. **A prompt the mod didn't take after all is typed under every guard
the gate skipped**: follow-ups' `typeable` (no key since the gate, none in 2 s, still idle), the
caller's draft check, and `submit_prompt`'s refusal to type over a draft in a tab whose mod is live. Recovery commands, `/maiterm init` nudges, resume
commands and images (typed paths) stay keystrokes.

Two traps:
- `$.env.get`/`set` refuse anything but a literal name, at module load. `tsc` doesn't catch it, and
  the whole mod fails to load.
- A deploy rewrites the mod's files, which may reload the module and drop its timers without a new
  `session.start`. `MAITERM_MOD_SESSION`, the interactive session's id, lets any relayed event
  restart the loop in that session only. It is in `AGENT_ENV_MARKERS`.

Verified on dev 2026-10-08 with a real `claude`:
- idle → agent;
- a draft in the box → agent, the draft kept;
- busy with an empty box → typed and folded in;
- a slash command over a draft → refused.

**Messages to other Claude sessions are refused in maiTerm tabs** (2026-10-10, the mod's
`session.send` hook). Claude Code's own `SendMessage`/`ListAgents` reach every other Claude
session on the machine (`uds:/tmp/cc-socks/<pid>.sock`, names like `maistarter-41`), which
bypassed the mesh — the one place the human decides which agents may talk (linked workspaces,
docs/mesh-workspace.md §17). Found live: maiMarketing's backend and maiSoft's maiStarter traded
eight messages over it with no link between their workspaces, invisible to maiTerm. The hook
refuses a send only on POSITIVE evidence that the recipient is another session: a `uds:` or
`bridge:` address (the forms the SendMessage schema documents for one), or a name the session's
own `ListAgents` result filed under a session-type section (`kind: "sessions"` seen live; cloud /
Remote Control kinds matched by keyword), with or without its ` [ref]`. The mod learns those
names from its `tool.call` hook on ListAgents — the only way a model learns a session's name.
Everything else is delivered, and an own agent (`$.agent.list()`, or `main`) always is. The first
version did the opposite, delivering only to listed own agents, and review of 76421ae0 showed it
refusing real own-session sends: a teammate answering its lead as `team-lead` (the lead is the
main loop, never in the list) and a finished subagent SendMessage resumes after the engine has
dropped it from the list. A session this misses still lands on `crossSessionInbound: refuse`.
The refusal is `{ isDelivered: false, reason }`; the model reads the reason, which points it at
`sendToBridgedAgent`. Plugin-composed sends are held to the same rule. Tests: `resources/claude-mod/maiterm-tab/tests/session-send.test.ts`
(`claude plugin test <mod folder>`; not shipped — `claude_mod::files()` embeds three files).
Why not the documented switches: a `SendMessage` permission deny also kills messaging to the
session's OWN subagents (same tool), and no specifier narrows it. INBOUND is the user setting
`crossSessionInbound: refuse` (`~/.claude/settings.json`, which every managed account symlinks),
set by hand on Darryl's machine — maiTerm does not write it: with every maiTerm tab refusing to
send, only sessions outside maiTerm can still send, and the setting also stops those talking to
each other. The mod could drop inbound per tab (`session.receive` → `{ consumed }`), but its
`peer` origin may also cover the session's own agents; unverified, so not done.

**Hooks registered:**
- `SessionStart` (command): the only hook that runs **inside the tab's shell**, so the only one that can see `$MAITERM_TAB_ID`. It captures stdin once, POSTs the event to `/hooks?tab_id=$MAITERM_TAB_ID&prime=1`, and echoes the tab id, the session id, and the server's reply. Gated on `$MAITERM_PORT` matching server port (prevents dev/prod cross-talk). Output appears collapsed in TUI ("Ran 1 start hook") but injected into model context as system-reminder.
- `SessionStart` (HTTP): POST to `/hooks` with `{session_id, cwd, source, model}` — no tab id (settings.json hook URLs are static), which is why the command hook exists.
- `SessionEnd` (command): the mirror of the SessionStart one — POSTs the event with `?tab_id=`, no echo (nothing consumes stdout at session end). It exists so an end can name the tab it happened in.
- `SessionEnd` (HTTP): removes the session from the mapping — **unless the session is contested**, i.e. two tabs have claimed it (`AppState.contested_agent_sessions`, recorded at the SessionStart rebind). A tab reload duplicates the tab and plain-resumes the SAME session id, and the original's agent can outlive its tab entirely — a detached tmux session on a bridged host exits minutes later. Clearing then is not a lost dot: `Stop` and `Notification` resolve their tab THROUGH this map and Claude's http hooks carry no tab id, so every later event for the live clone is dropped and the tab goes dark for the rest of its session with nothing to heal it. So for a contested session only an end that names its own tab (the command hook) may clear it, and only its own mapping; the anonymous twin leaves it alone. Uncontested sessions — every ordinary one — are untouched.
  - **Both command hooks must stay matchable by `is_maiterm_command_hook`.** The SessionEnd one echoes nothing, so it has no phrase to match and no `url` field; `MAITERM_CMD_HOOK_POST_MARKER` (`/hooks?tab_id=$MAITERM_TAB_ID`) is its signature. Without it the merge cannot recognise the previous copy and every 30s re-assert appends another — the duplicate-hook failure that produced phantom tab ids.
- `Notification` (HTTP): Receives Claude Code notification events.
- `Stop` (HTTP): Receives stop events.
- `PermissionRequest`, `PostToolUseFailure`, `SubagentStop` (HTTP): feed only the permission-prompt
  ledger (`gate.rs`), which decides which call a Claude permission prompt is holding up. The
  Notification that says a human is being asked names no agent and arrives 6s after the dialog,
  and every subagent hook carries the parent's `session_id`, so without this a background
  subagent's calls cleared its parent's prompt. Claude's `PermissionRequest` is NOT Codex's: it
  normalizes to its own phase and never files an approval.
- `PreModelSwitch` (HTTP): the one hook whose REPLY is the point. The server answers `allow`
  (`hookSpecificOutput.permissionDecision`), which skips Claude's "Switch model?" cache-miss
  confirm (2.1.283+). The confirm was also invisible to the phone's model picker. It answers
  only for a session this maiTerm knows, because `~/.claude/settings.json` is shared by every
  Claude on the machine.
- **A recent event goes in only where EVERY installed Claude knows it** (`NEWER_HOOK_EVENTS`,
  today `PreModelSwitch` and `StopFailure`, which Claude sends instead of `Stop` when an API
  error ends a turn and `normalize_hook_event` reads as the turn's end). Claude ignores an unknown hook event, but opens a "Settings
  Warning" dialog at startup to say so, and that dialog holds every launch. Verified on 2.1.283;
  the SessionStart hook never ran behind it. The evidence is the event's name in the Claude
  executable, checked in every copy maiTerm can find (`accounts::cli_candidates`), because a tab
  runs whichever `claude` its shell finds and maiTerm can't see which. See
  `events_installed_claude_knows`, cached by path/size/mtime. The remote setup's Python applies
  the same rule on the host. Both REMOVE our entries for an event some Claude doesn't know, and
  no Claude found means none. Keep the list to genuinely new events: gating the year-old
  permission-ledger events on a probe that can fail (an nvm-only Claude, a Finder launch) cost
  the ledger and protected nobody. Adding a brand-new event WITHOUT the gate is the bug.

**Hive tabs are different: every hook is a command hook, from the launch's own `--settings`**
(docs/hive.md §6.8, §11.1; `hive/settings.rs`, `resources/hive/maiterm-hive-hook.sh`). A Hive
worker runs in Claude's sandbox, which breaks every localhost `type:"http"` hook (spike 9), and
it launches with `--setting-sources project` (a reviewer `local`), so none of the hooks above
load there at all.
- **The coordinator is a normal agent tab since 2026-10-26** (docs/hive.md §7.1): every setting
  source, so the hooks above DO load beside its own command hooks. `hooks_handler` drops their
  copies for any Hive tab (`hive::duplicate_hook_copy`: not `via=hive`/`via=mod`, and the tab
  the copy names, or its session's tab, is a `hive_role` tab), after the PreModelSwitch reply.
  Its gate sees `Bash|PowerShell` only and refuses only a push, `send-pack`, `git remote` and
  `gh pr merge`; what the probes below say of the coordinator's git describes its launch before
  that date.
- **One script, two modes.** It lives at `<app data>/hive/bin/maiterm-hive-hook`, is rewritten
  with its `port` file on every server bind (`settings::install_hook`), and reads the port from
  that file on each call (`$MAITERM_PORT` only as the fallback), so a restart on a new port
  strands no tab. The folder is on every Hive agent's `denyWrite`. `gate` handles PreToolUse on
  `Bash|PowerShell|Write|Edit`. `observe <Event>` forwards SessionStart, SessionEnd,
  Notification, Stop, UserPromptSubmit, **PreToolUse (every tool, empty matcher)**, PostToolUse,
  PermissionRequest, PostToolUseFailure, SubagentStop and PreCompact, plus PreModelSwitch and
  StopFailure under the same every-Claude-knows-it rule (`events_every_claude_knows`).
  PreToolUse carries two entries (`settings::hive_hooks`), so **a gated call arrives twice**:
  once on `/hive/gate` to be decided, once on `/hooks?via=hive` to be observed, like any
  other tool's PreToolUse. Anything keyed on PreToolUse from a Hive tab sees the observed copy.
- **The gate fails closed, and has its own route.** `gate` posts to `/hive/gate`, which answers
  with `hive::gate::decide_event`. The script exits 0 only on the exact body `allow`. Anything
  else exits 2 with the reason on stderr, which Claude shows the model as `PreToolUse:Bash hook
  error: … <reason>`: a deny, a non-2xx, a timeout, or maiTerm not listening. The entry sets
  `onFailure:"block"` (needs Claude 2.1.295+, which `hive_launch_command` checks) with a timeout
  of 10 s, and curl's own `--max-time 8` stays under it. **`/hive/gate` is never put through the
  mod dedup in `hooks_handler`**: a dropped duplicate answers an empty 200, which the gate would
  read as a decision.
- **Observing never blocks.** `observe` posts to `/hooks?tab_id=…&via=hive` and always exits 0. It
  prints the reply only for SessionStart (`prime=1`: the identity line plus `brief::invariant_rules`
  first) and PreModelSwitch. A SessionStart from a `hive_role` tab also appends the session to
  `tasks/<task>/sessions.json` (`hive::session_started`). That list is what the launch builder
  resumes, and it sends the coordinator's one-time kickoff.
- **Measured by the 3e probes** (`hive/probe.rs`, `#[ignore]`, `claude -p` on 2.1.310 against a
  scratch Hive):
  - The gate sees every matched call BEFORE Claude's permission check, including Bash that
    dontAsk then denies.
  - With nothing listening, an ordinary allowed `git -C <copy> diff` and a Write in the agent's
    own home are blocked too. Write is on the matcher, so a Hive agent can't write at all while
    maiTerm is down.
  - The `prime=1` reply reaches the model: a coordinator declined `git push` citing the
    invariant rules.
  - **Git is the coordinator's only Bash, and the gate is what keeps it from running a command.**
    A git config value runs one (`core.fsmonitor`, `diff.external`, a textconv), and the `*` in
    `Bash(git -C * diff)` spans `-c core.fsmonitor=<cmd>`. So the gate refuses `-c` and
    `--config-env` outright, git's config and command variables (`GIT_CONFIG_*`,
    `GIT_EXTERNAL_DIFF`, `GIT_DIR`, pagers…), `--ext-diff`/`--textconv`/`--output`/`--no-index`,
    and **any git whose repo isn't a read copy or Hive folder**: from home (or after a `cd`) git
    would find a repo the agent wrote itself. The settings deny the option forms too
    (`GIT_ESCAPE_DENIES`). The repo's placement is the gate's alone: a rule can't say which
    folder `-C` names, and Claude ran a plain `git diff --stat` with no allow rule for it at all
    (its own read-only check). With the gate answering `allow`, a planted `<home>/x/.git` ran its
    fsmonitor through `git -C <home>/x diff`.

**Connection tab affinity:**
- Server stores connection_id → tab_id mapping in `ServerState.connection_tabs`
- All subsequent tool calls on that connection auto-inject `tabId` if missing
- Prevents wrong-tab targeting when user switches tabs while Claude is working
- Connection affinity cleaned up on disconnect (WS close, SSE drop)
- Two ways in: the `x-maiterm-tab` header (below) and `initSession({ tabId, sessionId })`

**The tab id rides the transport (`x-maiterm-tab`).** Our `~/.claude.json` entry registers
`"x-maiterm-tab": "${MAITERM_TAB_ID}"`, which Claude Code expands from the agent process's
own environment and sends on **every** MCP request; Codex's equivalent is
`env_http_headers = { "x-maiterm-tab" = "MAITERM_TAB_ID" }` (a header name → env var NAME
map). Codex sends it too (codex-cli 0.149.0, on initialize/notifications/tools-list).

**Where `${VAR}` expansion works — verified on the wire, do not re-derive it:**

| Where | Expands? | On failure |
|---|---|---|
| MCP entry `headers` | **yes** (from the agent's process env) | var unset → sends the literal `${…}`, server NOT dropped |
| MCP entry `url` | **yes** — so a shared entry can name no port at all (`http://127.0.0.1:${MAITERM_PORT}/mcp`) | as above |
| http **hook** `url` | **no** — passes through literal | request goes to a nonsense URL |
| http **hook** `headers` | **no** — resolves to an EMPTY string | *silent and destructive*: an env-driven auth header becomes `""` and every hook 401s with nothing in the config to explain it |

Both `type: http` and `type: sse` expand (the SSH bridge uses sse), on the SSE GET *and* its
POSTs. Verified again when the remote entry was converted: `claude mcp list` reports **Connected**
through the expanded port and refuses a wrong `${MAITERM_AUTH}`, so the connection really uses the
substitution. Beware the display — `mcp list` prints the raw `${MAITERM_PORT}` template even while
connected, which reads like non-expansion and is not.

The hook rows do NOT mean hooks are stuck with a baked port: only that an *http* hook is. A
**command** hook runs in the tab's shell and reads the environment directly, needing no expansion
at all — which is how the remote hooks file became instance-independent and how `?tab_id=` now
rides on every remote event, not just SessionStart. `pending_agent_sessions` still exists for the
LOCAL side, whose hooks are still http. (Testing note: http hooks DO fire under `claude -p`; an
earlier "they never fire" reading was maiTerm's own 30s reassert sweeping the probe hook, whose
port had no lockfile.) Each transport reads it with `declared_tab_id` and hands
it to `process_message`, which resolves identity in ONE place, so tool calls target the right
tab from the first request with no `initSession`. Why this matters: an MCP request otherwise carries **no identity of
its own**, so the tab id could only reach us via the model reading its SessionStart context
and typing it into a tool call — which is why a maiTerm restart left every resumed tab
uninitialized (new process, new connection, and a resumed agent takes no turn until its
human types). Rules:
- **The session outranks the header** (`resolve_unbound_affinity`, and the only part of this
  worth memorising). The two sources fail in opposite ways: `recover_affinity` reasons about
  counts so it's a guess, but it reads `agent_sessions`, where an `initSession` correction is
  durable; the header names one tab exactly, but is only as good as `$MAITERM_TAB_ID` in the
  shell that launched the agent. So the session wins the *tab* whenever it has an opinion, and
  the header only upgrades *trust* when the two agree: agree → `stated: true`; disagree →
  session's tab, `stated: false` (peer tools stay locked, WARN logged); no session → header,
  `stated: true`; neither → no binding. Wherever recovery decides, it still decides, so a
  correction it can see is safe. **The residual gap is the no-session arm:** recovery returns
  `None` when 2+ tabs have live sessions and not exactly one is unbound — reachable, because
  every tab registers a session at SessionStart while `bound` only counts connections that have
  called a maiterm tool. An agent with a stale env whose named tab has never used a maiterm tool
  can still bind that tab on a reconnect. Such binds are the NORM in a fleet, not an anomaly — with many agents live, `recover_affinity`
  can never single anyone out — so they log at INFO. WARN is reserved for the shape a stolen
  identity actually takes: the header naming a tab another live connection is already bound to.
- **Why precedence is not academic:** a stale-but-live `$MAITERM_TAB_ID` (a tmux pane
  inheriting a sibling tab's env — the case `~/.aiterm` sole-tab gating exists for) names a
  real tab, so the existence check does not catch it. Connection ids are ephemeral and an
  SSE-over-SSH stream re-mints one every few seconds, so a header that pre-empted recovery
  would revert the agent's own correction on the next flap, and revert it to `stated: true` —
  unlocking exactly the tools the correction exists to keep locked. It binds with the entry
  API for the same reason: a concurrent `initSession` on the same connection must not be
  silently replaced.
- **Unexpanded placeholders are rejected** (`declared_tab_id`). A runtime that doesn't expand
  `${...}`, and an env-less shell (tmux/su on a bridged host), both send the literal through
  — verified they do *not* drop the server — so it must never be read as a tab id.
- **SSH remotes get the unexpanded form too.** `~/.claude.json` holds ONE `mcpServers.maiterm`
  per remote account, shared by every tab bridged to that host; a baked-in id would hand one
  tab's identity to its siblings, so each remote agent expands its own.
**The session→tab link and the priming come from the SessionStart hook.** The header names the
tab but not the Claude *session*, so the command hook forwards the event to
`/hooks?tab_id=…&prime=1`. That gives `hooks_handler` both ids, so it registers
`agent_sessions` and emits `agent-init-session` — the `<runtime>SessionId` variable and
auto-resume wiring — for **every** runtime now, not just the non-Claude ones that never had an
initSession carrying a session id. The `prime=1` reply is `session_priming_text()` (Overlord
standing instruction + task-tool instruction, shared verbatim with `initSession`'s response),
which the Claude command hook echoes into the agent's SessionStart context.
**Codex primes through the same text.** Its shim asks for `prime=1&format=codex` on
SessionStart only; `format=codex` makes the server return the priming text already wrapped in
Codex's `hookSpecificOutput.additionalContext` shape, so nothing has to JSON-escape a
multi-line string in bash. Every other Codex event is observational and answers a bare `{}` —
a hook that prints non-JSON is a hook error in the agent's face on every event, so the shim
falls back to `{}` on an unreachable server, an unknown tab, or a timeout.
- **Only our curl may get a response body.** A runtime parses an http hook's response body as
  hook output, and Claude's own http hooks post to the same endpoint — with no query string.
  The `prime=1` gate is what keeps a body away from them.
- **No apostrophes in the hook's echoed text** — it lives inside a single-quoted shell string,
  and one apostrophe closes it. `session_start_command_is_valid_shell` parses the rendered
  command with `sh -n` rather than trusting the format string; it has already caught this.
- **Both SessionStarts arrive** (ours with a tab, Claude's without) in either order, so the
  no-tab branch skips buffering a session already bound, and the tab branch drops the buffered
  twin — otherwise a solved session sits in the pool every other tab's init draws from.
- **`agent-init-session` now has two emitters, and they are not equivalent** — the payload
  carries `source: "tool" | "hook"`. State wiring (session-id variable, auto-resume, mesh
  readiness) takes either. The Agent Bridge fork handshake takes only `"tool"`: it needs proof
  the fork is up, on this instance, AND tool-capable, which a hook cannot give. Accepting the
  hook there would deliver the caller's opener to a still-booting agent and clear
  `pendingOpeners`, so `primeFork` would return before injecting the re-init directive.
- With both halves in place `initSession` is a **repair tool**, not a startup step: it is how an
  agent re-binds after a stale `$MAITERM_TAB_ID`, an inferred-identity refusal, or `/maiterm
  init`. The MCP `instructions` (protocol.rs) say exactly that, so agents stop spending an
  opening turn on it.

**Streamable-HTTP connection identity (the load-bearing part for local agents):** local
Claude connects over `type: http` (`POST /mcp`), which has no persistent socket — so
`connection_id` rides entirely on the `Mcp-Session-Id` header. The server **assigns** a
fresh uuid on the `initialize` handshake and returns it in the response header
(`derive_streamable_connection_id` in `server.rs`); the client echoes it on every later
request, giving each agent a unique `mcp-<uuid>` key. **This is critical for Agent
Bridge:** the old code never assigned an id and fell back to one shared constant
`"streamable-http"` for ALL sessionless requests, so two local agents collapsed onto a
single affinity key. Since `initSession` is the only writer of that key, the last agent
to init silently owned it and the other agent's tool calls resolved to the WRONG tab —
the "bridge dropped" report, "fixed" only by re-running `/maiterm init` (which re-claimed
the shared slot until the peer re-claimed it). Never reintroduce a shared sessionless
key; mint a per-request id instead so distinct agents can't merge.

**SSE reconnect recovery:** SSE connections over SSH tunnels flap frequently (disconnect/reconnect every few seconds). Each reconnect creates a new SSE session ID, clearing the old `connection_tabs` entry. Without recovery, every tool call after a reconnect fails with "Session not initialized." Fix: when a tool call arrives with no connection affinity, `agent_sessions` is checked for active sessions. Recovery only binds when unambiguous — exactly one active session, or (with multiple bridged agents) exactly one of them currently lacks a live connection. With 2+ ambiguous candidates it declines and requires an explicit `initSession`, because guessing could bind one agent's call to another agent's tab (the same class of cross-agent corruption as the shared-key bug above).

**Inferred affinity may act on a tab, never speak as it.** The ambiguity guard above reasons about *counts*, not identity — an MCP tool call carries nothing that identifies its caller, so recovery is structurally a guess and cannot be made correct. `connection_tabs` therefore stores `TabAffinity { tab_id, stated }`: `stated: true` when the agent named its own tab via `initSession`, `false` when a reconnect made us infer it. Tools in `PEER_ADDRESSING_TOOLS` — the bridge/mesh roster and send tools, plus `postCommsReply`/`startCommsThread` — are refused on an inferred binding (`refuse_on_inferred_identity`) with an error telling the agent to run `/maiterm init`. Passing an explicit `tabId` also satisfies it — **except for the Overlord-gated tools** (`OVERLORD_CALLER_TOOLS`): `pin_overlord_caller` always overwrites their `tabId` with the connection's STATED tab, and moves a target passed as `tabId` into `tab_id`. The frontend gates them on `tabId` being in the Overlord workspace, so an honoured `tabId` let any tab claim the Overlord's powers, and an Overlord that put its target there was refused "available only to the Overlord agent tab" (it looked like authority vanishing at random). Everything else keeps the reconnect convenience, since a wrong guess there is a wrong *read*, not this agent's words appearing in a stranger's terminal under that tab's identity. Observed for real: after an app restart a bridged agent's reconnect inferred a tab in an unrelated 16-agent mesh workspace, and `listBridgedPeers` answered for it with no hint the roster wasn't its own; the next step would have been to pick a recipient from that list and send. Recovery decisions log at INFO and refusals at WARN — production runs at INFO, so the previous `log::debug!` lines meant every one of these decisions was invisible in exactly the log you reach for afterwards.

**Dev/prod isolation:**
- PTY env vars: `MAITERM_TAB_ID` (tab ID), `MAITERM_PORT` (server port) — set at spawn in `pty/manager.rs`
- Command hook gates on `$MAITERM_PORT` match
- MCP tool guard in `server.rs` rejects `tabId` that doesn't exist in this instance
- MCP instructions specify server name (`maiterm` vs `maiterm-dev`)

**`/maiterm` skill (auto-installed):**
- Written to `~/.claude/skills/maiterm/SKILL.md` on startup, removed on exit (`write_aiterm_skill` / `remove_aiterm_skill` in `lockfile.rs`)
- Provides fast slash-command access: `/maiterm notes`, `/maiterm diag`, `/maiterm tabs`, etc.
- Reduces LLM inference by giving explicit tool→parameter mappings
- **`init` fast-path** lives at the top of the SKILL.md: it tells the agent the exact deferred-tool lookup (`ToolSearch select:mcp__maiterm__initSession,mcp__maiterm-dev__initSession,mcp__aiterm__initSession,mcp__aiterm-dev__initSession`) instead of a broad keyword search across every connected MCP server — this is what keeps `/maiterm init` cheap. Build-agnostic (covers both dev and prod keys; the `aiterm`/`aiterm-dev` names are legacy fallbacks kept during the rename rollout), so no interpolation.
- **The status line is its own skill, `/maiterm-statusline`** (`~/.claude/skills/maiterm-statusline/` for Claude Code and `~/.gemini/config/plugins/maiterm/skills/maiterm-statusline/` for Antigravity `agy`, installed locally and on SSH remotes beside `/maiterm`). It was only `/maiterm statusline`, and people typed `/statusline`: that is Claude Code's built-in, which copies the shell PS1 and leaves out branch, model, effort and context (seen on nova, 2026-11-06). A skill whose name starts with "maiterm-statusline" is what the slash menu suggests for "statusline". `/maiterm statusline` still works and points the agent at that skill. Its helper scripts live in `skills/maiterm-statusline/bin/` (the old `maiterm/bin/` is removed on write, locally and remotely):
  - `setup-statusline.sh` — renders a colored example, then either installs (exit 0) or reports missing `jq` (exit 3, prints `JQ_MISSING:<cmd>`, writes nothing). Idempotent: configures each detected runtime (Claude Code → `~/.claude/statusline-command.sh` + `~/.claude/settings.json`; Antigravity `agy` → `~/.gemini/antigravity-cli/statusline-command.sh` + `~/.gemini/antigravity-cli/settings.json` with `enabled: true, stack_with_default: false`), preserving symlinks and refusing malformed JSON.
  - `statusline-command.sh` — the status line itself (host · cwd · git branch · model · effort · context %), handling both Claude Code (`.effort.level`) and `agy` (`.model.effort`, string `.effort`, `models/` prefix, `.context_window.current_usage`). Keep it a superset of `~/scripts/install-statusline`'s payload.
  - **Single source:** the SKILL.md and both scripts live in `src-tauri/resources/maiterm-statusline-skill/`, baked into the binary via `include_str!` (`STATUSLINE_SKILL_MD` / `STATUSLINE_SETUP_SCRIPT` / `STATUSLINE_PAYLOAD_SCRIPT`) and reused across Claude Code local/SSH (`get_maiterm_skill_scripts`) and `agy` local/SSH (`agy::install_into` / `render_agy_remote_artifacts`).
- **Single SKILL.md source:** the `/maiterm` skill body lives once at `src-tauri/resources/maiterm-skill/SKILL.md`, baked in via `include_str!` (`MAITERM_SKILL_MD` in `lockfile.rs`) for the local install and shipped to the remote (SSH) install through `get_maiterm_skill_scripts` → `MaitermSkillScripts.skill_md` (consumed by `sshMcpBridge.svelte.ts::buildSetupScript`). Edit the resource file only; both installs track it. The trailing `$ARGUMENTS` is the slash-command placeholder.

**Stale hook cleanup:** On startup, `write_hook_settings()` sweeps hooks whose port has no live lockfile. `cleanup_stale_lockfiles()` also removes hooks for dead servers by auth token. Port extraction handles both URL format (`127.0.0.1:NNNNN`) and the command-hook env-var format (`MAITERM_PORT = "NNNNN"`, whose marker substring also matches legacy `AITERM_PORT` hooks).

**SessionStart command-hook dedup + sweep (`is_maiterm_command_hook` / `command_hook_is_ours_to_sweep`):** the command hook carries no URL, so the URL-matching dedup above can't see it — every re-assert appended another identical copy, unbounded. It's identified instead by a stable content signature (`"initSession tool with this tabId"`, present in every vintage incl. pre-rename `AITERM_` and the SSH remote-setup variant), swept before re-adding our single copy, and `hooks_are_current()` counts "not exactly one" as drift so the self-heal actually cleans duplicates. **The scoping rule is load-bearing: a marker-matching hook is ours to sweep UNLESS its gate port is owned by a live `pid > 0` lockfile** — i.e. a concurrently-running dev/prod sibling. `~/.claude/settings.json` is shared between the two flavors (which run simultaneously by design, each hook gated on its own `$MAITERM_PORT`); an instance-agnostic sweep makes their 30s self-heals fight forever, each removing the other's hook, and the instance whose hook is currently missing boots sessions with **no tab id** — the phantom-id failure this machinery exists to prevent. Tunnel-gated hooks (pid-0 lockfile, or none) stay always-sweepable on purpose: a TCP probe can't tell an active peer tunnel from a zombie listener, which is exactly how a stale pre-rename hook survived every liveness sweep while its dead port still accepted connections. Accepted trade-off: an *active* peer-tunnel command hook gets swept too and is rewritten on the peer's next bridge connect. `hooks_are_current()` must apply the identical predicate — count only what the write path would sweep, or the self-heal loops on a state the write can't change.

**Hook self-heal:** the 30s reassert loop (`reassert_if_drifted`) covers BOTH `~/.claude.json` (`ensure_mcp_settings`) and the hooks in `~/.claude/settings.json` (`ensure_hook_settings`, gated on `claude_hooks` pref). Both files are co-owned: the `claude` CLI rewrites them, and an SSH-bridge setup script that lands in a local shell clobbers them with remote-tunnel ports (dead locally → ECONNREFUSED on every hook). `build_our_hooks()` is the single definition shared by install and drift check. Drift also includes **stale foreign maiTerm entries** (hook or allowlist ports with no live lockfile) — since the sweep lives in `write_hook_settings()`, which only runs on drift, `hooks_are_current()` must return false when a dead foreign port is present, or every session dials it forever (ECONNREFUSED on every hook event). The canonical source of such entries: **this machine was the ssh target of a peer maiTerm's bridge** — the peer's remote setup legitimately writes hooks for its reverse-tunnel port plus a `pid: 0` lockfile here; when the tunnel dies those hooks go dead. Lockfile liveness must go through `lockfile_is_live()`: pid > 0 → process check; pid 0 (tunnel lockfile — the listener is sshd, not a process we can see) → TCP probe of the port. Never call `is_process_alive(0)`: `kill(0, 0)` signals our own process group and always succeeds, which made tunnel lockfiles immortal.

**Auto-open notes panel:** `claudeCode.svelte.ts` auto-opens notes panel when MCP tools write tab notes or workspace notes, switching scope as appropriate.

## SSH MCP Bridge (Remote IDE Tools)

Exposes local MCP tools to Claude Code running on remote servers via SSH reverse tunnels.

**Architecture:**
```
Local maiTerm → SSH reverse tunnel (-R 0:127.0.0.1:{mcp_port}) → Remote :allocated_port
               Background SSH → writes lockfile + ~/.claude.json on remote
Remote Claude Code → discovers ~/.claude/ide/{port}.lock → connects through tunnel → local MCP server
```

**Key files:**
- `src-tauri/src/commands/ssh_tunnel.rs` — tunnel lifecycle (start, detach, kill), port parsing, `ssh_run_setup` for background lockfile writing
- `src/lib/stores/sshMcpBridge.svelte.ts` — bridge orchestration, reactive status tracking, ref counting

**Preference:** `claude_code_ide_ssh` (default true, requires `claude_code_ide`). Controls auto-enable on SSH detection.

**Tunnel sharing:** One tunnel per `host_key` (user@host), ref-counted by tab IDs. Last tab detaches → tunnel killed.

**Auto-enable:** SSH sessions detected reactively via terminal title changes — when a title change fires, `getPtyInfo()` checks for a foreground SSH command and enables/disables the bridge accordingly. For restore/clone SSH: polls `getPtyInfo()` every 500ms until SSH is detected (max 15s). `enableBridge` sets a `'pending'` state immediately to prevent race conditions from concurrent title-change calls.

**Remote setup:** Lockfile, `~/.claude.json`, hooks (`~/.claude/settings.json`), skills (`~/.claude/skills/maiterm/SKILL.md` and `~/.claude/skills/maiterm-statusline/` with its `bin/` helper scripts, fetched via `get_maiterm_skill_scripts`), and `~/.aiterm` env file are written via a separate background SSH connection (`ssh_run_setup`), **not** through the user's interactive PTY. This prevents command injection into running programs (e.g. Claude Code). The setup script uses shell variables for JSON data to avoid nested quoting issues, and pipes JSON to python3/jq via stdin. After setup, `MAITERM_TAB_ID` and `MAITERM_PORT` env vars are injected into the remote shell via PTY write (leading space suppresses shell history).

**Env-var injection into the live PTY is a last resort.** A maiTerm-initiated session carries
`export MAITERM_TAB_ID=` in its ssh command (`buildSshCommand`), so nothing is typed at all. The
PTY write survives only for an ssh the USER typed, and only when the pane OBSERVED the session
start — a non-ssh foreground, then ssh (`sawNonSshForeground` → `enableBridge(..., freshSsh)`).
Re-bridging a long-lived session never types into it. The reason is that the live-agent guard is
negative evidence and is blindest exactly when it matters: a tab whose agent has gone quiet is a
tab whose session mapping is missing, so the guard sees nothing and the export is typed into the
agent's chat — where the trailing newline sends it. Observed in the wild: an injection at
11:28:45 followed by that tab's `initSession` at 11:29:03, i.e. the user pressing Enter on
`/maiterm init` is what triggered the injection that polluted their message.

**Historical failure: remote config is a per-ACCOUNT singleton.** The former remote
`~/.claude.json` and `~/.claude/settings.json` named a specific tunnel port/token.
Every bridge overwrote them, so the last writer won across instances and machines.
The shared command/env configuration below replaced this for Claude; Codex's baked
configuration still has the same contention problem.

Diagnostic signature, distinguishing it from ordinary port churn: **ECONNREFUSED on a port that
appears in NO local log, while this instance's tunnel process is alive and its server is
listening.** Confirm by comparing `authToken` between `~/.claude/ide/*.lock` on the remote —
each instance mints its own 32-char token, so a different token is a different maiTerm. Mind the
timezone when correlating mtimes. Immediate remedy: reload a tab on that host to re-assert.

**The fix: every instance writes IDENTICAL bytes, rather than being isolated from each other.**
A file that names no port cannot be clobbered — overwriting it is a no-op. Both halves got there,
contrary to an earlier reading of the expansion table: the MCP entry via `${MAITERM_PORT}` in the
url (the url expands, not just headers), and the hooks by becoming *command* hooks, which read the
shell environment directly and so never needed expansion at all. What remains per-port on the
remote is only what is genuinely per-port: `~/.claude/ide/<port>.lock`, and `~/.aiterm`.

What unlocked it was the tunnel port. It used to be chosen by the remote sshd (`-R 0:`), so it did
not exist when a tab's ssh command was built and could only be delivered by baking it into the
shared config. maiTerm now asks for its own port (`ssh_tunnel.rs`), drawn once per install below
the Linux ephemeral floor, walking to the next candidate when taken and finally back to `-R 0:` so
port choice can never be why a tunnel fails. That makes the port a property of the INSTALL:
stable across restarts (the config stops being rewritten every launch) and knowable before a tab
connects, so `buildSshCommand` exports it — along with `MAITERM_AUTH` — next to `MAITERM_TAB_ID`.

The accepted cost is that an env-less remote shell (tmux, `su`, the user's own `ssh`) gets the
literal `${MAITERM_PORT}` and therefore no MCP and no hooks, where it used to reach whatever port
was written last — frequently a dead one belonging to another machine. Silently-wrong becomes
visibly-absent: `claude mcp list` names the missing variables. `source ~/.aiterm` remains the
manual fix, and it now carries all three values, so it restores hooks *and* MCP for that shell.

Still baked, and still contended, on a remote that also runs Codex: `render_codex_remote_artifacts`
writes a `config.toml` naming the port and a static auth header. Its `env_http_headers`
already resolves the tab id per process; that does not make its auth or URL dynamic.
Whether its URL can expand environment variables is untested. See review C1.

The fallback if this does not hold up is per-instance `CLAUDE_CONFIG_DIR`, which isolates instead
of converging. It relocates the ENTIRE root including `projects/`, `sessions/` and
`.credentials.json`, so transcripts and credentials must be symlinked back or every existing
remote session is stranded, and the user's own `settings.json` stops applying to maiTerm-launched
agents.

**`~/.aiterm` env file:** Written during bridge setup with `export MAITERM_TAB_ID=... MAITERM_PORT=... MAITERM_AUTH=...` (mode 600 — it carries the token now). Sourced as a fallback by the SessionStart hook (and the Codex `agent-hook.sh` shim) when `$MAITERM_TAB_ID` is empty (e.g. inside tmux where env vars weren't inherited). Users can manually `source ~/.aiterm` in any shell. **Sole-tab gated:** the file is per-ACCOUNT, but all tabs on one host share ONE reverse tunnel/port, so an env-less agent on a shared account can't be disambiguated — a stale file would hand it whichever tab connected most recently, corrupting session/tab identity (the wrong tab gets the session registered + `claudeSessionId` + auto-resume repointed). So `buildSetupScript` writes it only when this maiTerm is the *sole* bridged tab on that host (`isSharedHost(hostKey, tabId)` false); on shared hosts it runs `rm -f ~/.aiterm` (also scrubbing stale pre-fix files) and env-less agents fail closed to a visible "needs init" rather than silently mis-registering. **The gate is per-instance blind:** `isSharedHost` only knows THIS maiTerm's bridges, so a peer instance's tabs on the same account are invisible to it and both will happily write the file. The setup script already enumerates remote lockfiles and could tell.

**Context menu items (SSH tabs with active bridge):**
- "Inject maiTerm Env Vars" — re-writes `export MAITERM_TAB_ID=... MAITERM_PORT=... MAITERM_AUTH=...` to the PTY for the current shell (useful after tmux attach, sudo, su)
- "Install MCP for Current User" — writes the full setup script (lockfile, MCP, hooks, skill) to the PTY, executing as the current user. Needed after `sudo -i` or `su -l otheruser` where `~/` changed but the tunnel is still accessible on localhost.

**Remote Claude hooks:** Every event uses a command hook reading `MAITERM_PORT`,
`MAITERM_AUTH`, and `MAITERM_TAB_ID` from the process environment. There are eleven, plus
`PreModelSwitch` where every Claude on the host knows it (the setup's Python probes each
`claude` it can find). SessionStart also
requests `prime=1` and echoes the tab id and returned instructions into Claude's
context, and PreModelSwitch prints the server's `allow` (`replyCmd`); every other event
discards the reply. Preserve `curl --max-time`: a zombie tunnel can accept a connection and
never answer. **Anyone testing that Python must run it with `HOME` pointed at a scratch
directory.** A review once ran it against the real `~/.claude/settings.json` and left junk
hooks behind. The settings merge uses remote Python 3; nova's documented version
is older than 3.11, so do not require `tomllib`. Codex has its own shim and outstanding
priming/configuration work described in the review.

**Remote cleanup:** Stale lockfile detection on reconnect tests dead ports via `/dev/tcp/localhost/{port}`. No EXIT trap (background SSH has no persistent shell on remote). Stale hooks with dead port URLs are NOT silent — Claude Code prints `hook error / connect ECONNREFUSED` in every session until they're removed. On an ordinary remote they linger until the next bridge setup rewrites them; when the "remote" is itself a maiTerm machine, its own hook self-heal sweeps them (tunnel lockfiles have `pid: 0`, so liveness is the port probe in `lockfile_is_live()`).

**Port allocation:** `ssh -v -R 0:...` lets SSH pick a free remote port. The `-v` flag is required because ControlMaster mux clients print nothing without it. Port parsed from both stdout and stderr (direct connections use stderr, mux clients use stderr with `-v`). Uses `tokio::select!` to read both streams concurrently.

**Tunnel identity** uses `ssh_words::bridge_key` and its frontend twin `sshBridgeKey`.
The cleaned SSH arguments remain available for launching each tab. Compression, X11-off
and tty flags can vary between launch and foreground detection. Other options, argument
values and their order stay in the key. Always use the same key for tunnel start, lookup,
detach, reconnect, setup and socket selection. The destination-only port book predicts a
port for a new connection. A live bridge takes precedence only on a matching route.

**Forward diagnostics** appear in the app log under `SSH forward`. Correlate the app
process ID (`instance`), SSH destination (`target`), route hash and master PID.
`mode=login` starts a new tunnel process. `mode=reuse` joins the live forward.
`mode=mux-old-port` asks that master for an additional listener via `ssh -O forward`.
After an immediate attempt, unanswered old ports retry after 20, 40, 80 and 160 seconds,
then every five minutes while the master lives. A failed start suppresses another full
walk for three seconds. A reconnect round stops at the first failed tunnel setup if
there is no live tunnel. A late process exit can only remove its own entry.

**ControlMaster mux:** The tunnel is the **master of a maiTerm-owned socket** (`~/.maiterm/cm[-dev]/<app-pid>-<route-hash>.sock`, see `cm_socket_path` in `ssh_tunnel.rs`) — never of the user's `~/.ssh/master-*` namespace (a maiTerm connection owning the user's socket once broke their own `ssh <host>` when it died: "Session open refused by peer"). No `ControlPersist`, so the socket lives and dies with the tunnel process we track by pid; ssh unlinks it on master exit and `cleanup_cm_socket` covers kills/crashes, plus a stale-file sweep before each spawn (a leftover file makes `ControlMaster=yes` silently degrade to non-mux). Short-lived maiTerm clients — SSH transcript-mirror fetches (`mailink/mirror.rs`), future scp image sends — mux over it with `ControlMaster=no` for ~tens-of-ms re-auth-free commands, falling back to independent BatchMode connections when the socket is dead. Setup commands (`ssh_run_setup`) stay fully independent (`ControlPath=none`). Windows: no ControlMaster support — the tunnel runs as a plain independent connection.

**Bridge status UI:** Reactive `$state` Map in `sshMcpBridge.svelte.ts` drives a bolt icon in TerminalTabs (green=connected, dim/fg-dim=pending, dim=failed). Failure dispatches an in-app notification via `notificationDispatch`.

## SSH-Specific Pitfalls

- **SSH ControlMaster mux silent output**: When SSH multiplexes through an existing master socket, `ssh -R 0:...` prints nothing to stdout or stderr without `-v`. The "Allocated port" message only appears with verbose mode. Additionally, the mux client exits immediately with code 0 after setting up the forwarding — the master process holds the tunnel. Background tunnel monitors must not clean up state on clean exit.
- **SSH background command quoting**: Shell commands sent via `ssh user@host 'script'` must use newlines (not `;`) as separators — `do;`, `then;`, `else;` are syntax errors. JSON data should be stored in shell variables and passed to python3/jq via stdin to avoid nested quote hell.
