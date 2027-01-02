# maiTerm

A Tauri-based terminal emulator with workspace organization, built with Svelte 5 and Rust.

## Tech Stack

- **Frontend**: Svelte 5 (runes), SvelteKit, TypeScript, Vite
- **Backend**: Rust, Tauri 2
- **Terminal**: alacritty_terminal (Rust VTE parser + buffer) with xterm.js as thin renderer (scrollback=0; DOM renderer by default — canvas/webgl ghost under full-frame streaming; fit, web-links addons)
- **Editor**: CodeMirror 6 (+ MergeView for diffs)
- **PTY**: portable-pty for cross-platform pseudo-terminal support
- **State**: parking_lot RwLock for thread-safe Rust state

## Project Structure

```
src/                          # Frontend (Svelte/TypeScript)
├── routes/                   # SvelteKit routes
│   ├── +layout.svelte        # App shell, keyboard shortcuts, modals
│   └── +page.svelte          # Main terminal view, portal rendering
├── lib/
│   ├── components/           # Svelte components
│   │   ├── editor/           # EditorPane (CodeMirror 6), DiffPane (MergeView)
│   │   ├── terminal/         # TerminalPane, TerminalTabs
│   │   ├── workspace/        # WorkspaceSidebar
│   │   └── pane/             # SplitPane
│   ├── stores/               # Svelte 5 stores (.svelte.ts)
│   │   ├── workspaces.svelte.ts   # Workspace/pane/tab CRUD, navigateToTab()
│   │   ├── terminals.svelte.ts    # Terminal instances, OSC state
│   │   ├── preferences.svelte.ts  # User preferences
│   │   ├── activity.svelte.ts     # Tab activity indicators (OSC 133)
│   │   ├── triggers.svelte.ts     # Trigger engine (pattern matching, variables)
│   │   ├── claudeCode.svelte.ts   # Claude Code IDE tool request handler
│   │   ├── claudeState.svelte.ts  # Claude session state from hooks (active/idle/permission)
│   │   ├── sshMcpBridge.svelte.ts # SSH MCP bridge orchestration, reactive status
│   │   ├── overlord.svelte.ts     # Overlord engine: per-window supervisor rules/rituals/board (docs/overlord.md)
│   │   ├── tasks.svelte.ts        # maiTerm task store: per-workspace task lists (docs/tasks.md)
│   │   ├── stack.svelte.ts        # Workspace stack: services as tabs, start/stop behind the foreground guard (docs/stack.md)
│   │   ├── fileTree.svelte.ts     # Files column: root follow/pin, the Channel subscription, view state, preview tabs (docs/file-tree.md)
│   │   ├── editorRegistry.svelte.ts # Editor state tracking (dirty, view refs)
│   │   ├── notifications.svelte.ts  # Command completion notification logic
│   │   ├── toasts.svelte.ts       # In-app toast notification store
│   │   └── notificationDispatch.ts # Routes to toast or OS notification
│   ├── preferences/          # Preferences: the pages (pages.ts), every setting (catalog.ts), search over them
│   ├── triggers/             # Trigger definitions and parsing
│   ├── themes/               # Theme system
│   ├── utils/                # Pure utility modules
│   └── tauri/                # Tauri IPC layer (commands.ts, types.ts)

src-tauri/src/                # Backend (Rust)
├── lib.rs                    # Tauri app setup, command registration
├── commands/                 # Tauri command handlers
├── accounts/                 # Managed agent logins (docs/login.md): per-account config roots
│   ├── mod.rs                # Runtime registry, the symlink farm + merged .claude.json, spawn env
│   ├── vault.rs              # OS keychain, maiTerm's ONLY secret (the §6 remote setup-token)
│   ├── remote.rs             # §6 handoff: the staging script and the shell fragment that reads it
│   ├── tab_record.rs         # Which account each tab SPAWNED under + how far its ssh handoff got (maiLink §14)
│   └── browser.rs            # Private-window opening, and the shim that shadows the runtime's
├── claude_code/              # Claude Code IDE integration (MCP server)
├── comms/                    # Comms integration (/maiterm resolve): Mattermost client + thread-reply watcher
├── mailink/                  # maiLink phone companion: LAN API + WS (docs/mailink-protocol.md)
│   ├── mod.rs                # axum router, chat/task/Overlord routes, WS ticker, doorbell loop
│   ├── board.rs              # maiTerm tasks as the phone sees them (reads + phone writes)
│   ├── overlord.rs           # Overlord engine MIRROR — the frontend publishes, this serves
│   ├── rpc.rs                # Ask a window's webview to act ({accepted, confirmed})
│   ├── accounts.rs           # §14: a chat's account on the wire, /accounts, the phone switch, the `account` ring
│   ├── transcript.rs         # Claude JSONL / Codex rollout tail → turns + meta
│   └── mirror.rs             # SSH transcript + task-board shadow for remote sessions
├── terminal/                 # Terminal backend (alacritty_terminal)
│   ├── handle.rs             # TerminalHandle, TermDimensions, create_terminal()
│   ├── event_proxy.rs        # AitermEventProxy (EventListener → Tauri events)
│   ├── render.rs             # Grid → ANSI viewport renderer (~60fps)
│   ├── osc.rs                # OscInterceptor (OSC 7/9/133/633/1337)
│   ├── search.rs             # Buffer search via RegexSearch
│   └── serialize.rs          # Buffer serialization/restore via VTE parser
├── state/                    # Application state + persistence
└── pty/                      # PTY management
```

**Module-specific docs**: Detailed documentation for individual subsystems lives in CLAUDE.md files within their directories:
- `src/lib/components/terminal/CLAUDE.md` — Portal pattern, terminal architecture (alacritty_terminal + xterm.js), OSC, shell integration, split cloning
- `src/lib/components/editor/CLAUDE.md` — CodeMirror, diff tabs, editor registry
- `src-tauri/src/claude_code/CLAUDE.md` — Claude Code IDE integration, SSH MCP bridge
- `docs/codex-integration-review.md` — Codex integration findings, project constraints, and verification gaps (2026-09-07; C7 fixed, C1–C6 outstanding). Holds the captured codex-cli 0.153.4 hook trace — read it before touching Codex hook handling
- `docs/agy-integration-review.md` — Antigravity CLI (`agy`, mapped to `AgentRuntime::Gemini`) live probe traces (`agy 1.5.13`), `--mcp-stdio` bridge rationale, `PreToolUse` empty-stdout pass-through rule, and Phase 1–3 status — read it before touching Antigravity hooks or MCP registration
- `src/lib/triggers/CLAUDE.md` — Trigger engine, defaults, variables, dedup
- `docs/tasks.md` — maiTerm Tasks: maiTerm owns agent task state for every runtime; `Workspace.tasks`, workstreams, the seven lanes (`backlog` is a parking lot, `todo` is where work starts, `dropped` is retracted work that does NOT satisfy dependents), the append-only `notes` log, the MCP tools (`assign_to`, `block_on`/`unblock_from`, `ready`/`status`/`limit`, a guarded `deleteTasks` that refuses another tab's in-flight work and live prerequisites), the side panel, the phone, and the Claude-store importer
- `docs/mailink-protocol.md` — the maiLink wire contract, shared with the phone app's own repo. §4 REST/WS, §5 replies and prompts, §6 the doorbell relay, §13 Overlord + task writes. **Read §13.1 before touching the mirror**: the Overlord engine is a frontend store, so the phone is served a published snapshot rather than a webview round trip. Every wire change bumps `protocolVersion` (§13.5), additive ones included. Currently **0.40** (0.13: task `blocker`, `Chat.asks`, `POST /tasks/{id}/answer`; 0.14: `Turn.typedBy` on user turns maiTerm typed; 0.15: watch-script approval cards, `Chat.scriptsWaiting` + `ChatDetail.scriptApprovals` + `POST /chats/{tabId}/scripts/{id}/approve|reject`; 0.16: doorbell kinds `ask` and `script`; 0.17: `POST /tasks/{id}/dismiss`; 0.18: `POST /chats/{tabId}/image`, an image the agent showed by path, only one in its own messages — `mailink/inline_image.rs`; 0.19: `POST /message` answers `status:"held"` while the human has a draft in the agent's input box — `mailink/draft_hold.rs`; **nothing maiTerm types may submit a human's draft**: phone messages, peer/mesh messages, Mattermost pickups and board notices all read the box first — and **a busy agent is never a reason to hold** (2026-10-19): board notices, driveTab `process` directives, follow-ups and rules type into a mid-turn agent, held only for a dialog, a draft or the human's last 2 s of typing, through one gate (`deliver_to_agent`, `mailink/draft_hold.rs`); a slash command still waits for idle; 0.20: `ScriptApproval.folder` is `user@host:folder` for a script that runs on an ssh host, plus `host`; 0.21: a Claude `permission` card is `respondable:false`/`options:[]` unless a permission dialog is on screen — Claude raises the same Notification for its own dialogs (Mods hot-reload), which no hook closes, so `watch_unattributed_prompt` (claude_code/server.rs) reads the screen to release it; 0.22: `pendingPrompt.delivery` `agent`|`keys` — on `agent` the maiterm-tab mod takes Yes/No by meaning and question answers as data, a failed attempt is withdrawn whole (claude_code/mod_asks.rs); 0.23: agent requests (§4.4) — `GET /requests`, `POST /requests/{id}/approve|deny`, WS `requests`, `Chat.requestsWaiting`, doorbell `request` — the phone is the second place a human approves a mesh change or restart (docs/agent-requests.md); 0.24: a Hive worker's prompt the coordinator holds is `pendingPrompt.owner` + `respondable:false` until its timeout or the human's take-over (docs/hive.md §4.7); 0.25: `Chat.hive` (role, badge, phase, status, Done report — `hive/phone.rs`), a paired phone's `POST /message` to a Done Hive's coordinator wakes it (`held`/`hive_wake`, `403` for the dev token), and a Hive agent whose agent is gone is `unreachable` `hive`/`hive_done`, never a generic resume; 0.26: pick-several decisions — `blocker.pick`/`picks`/`pickContext`, served to the phone with `options:[]` and the choices in `context` so an older phone answers in words, never one tap; `/answer` takes `options:[i…]`, docs/tasks.md §3.1.1; 0.27: an action card's Run — `blocker.run` `agent`|`tab`|null and `POST /tasks/{id}/run`: a one-line `! …` goes into the agent's Claude tab (refused, never held, over a dialog/draft; a busy agent queues it, 2026-11-15), anything else into a new tab beside the agent, never in a Hive or a suspended workspace, docs/tasks.md §3.1.2; 0.28: `blocker.runIn` — the command is for another agent's tab (a mesh peer or bridge partner the agent named), Run runs it there, docs/tasks.md §3.1.3; 0.29: one phone, several desktops — every push carries `serverFp`, `/push-register` takes the phone's `alert_name` for the alert subtitle, `POST /unpair`, and a desktop names itself by the computer's name, §6.3; 0.30: `.log`/`.txt`/`.csv`/`.md` files in a phone message's `images`, other non-images refused as `unsupported_attachment`; 0.31: `muted` on the `attention` frame and `Chat`, the desktop's tab/workspace mute, so the phone skips its in-app banner too; 0.32: run order and auto-continue, §13.6 — `MaitermTask.reviewer`, a tab's rows in run order, `Chat.autoContinue`/`stopAfter`/`queueNote` (the note is the window's in-memory reason, PUBLISHED to Rust — `mailink/queue.rs`, `stores/queueNotes.svelte.ts`), `POST /chats/{tabId}/auto-continue|stop-after` through the owning window, doorbell kind `queue`; 0.33: `parentWorkspaceId`/`parentWorkspace` — the workspace a chat's is shown under in the sidebar (`Workspace.parent_id`, only while that parent is in the same window, `mailink::shown_under`) — on Chat/ChatDetail, archived chats, task-board workspaces and a request's `asker`; 0.34: a Hive coordinator's `ChatHive.progress` `{percent, note, at}`, the queen's estimate, absent until set and after New goal; 0.35: "Check it" — review is only the agent's, work for the human's look is Done + `MaitermTask.awaitingCheck`, answered by `POST /tasks/{id}/check`, docs/tasks-run-order.md §6.5; 0.36: audio and video from the phone — `POST /chats/{tabId}/uploads` streams the raw bytes to disk (`mailink/uploads.rs`, ≤2 GiB `maxUploadBytes`, the extension only from a frozen list, the name never shapes the path), `/message` names them in `uploads`, an id is used up only when typed or held, an ssh copy fails only on 60 s without progress; `Message.attachments`; 0.37: compare and pick files — a decision option's `file` (+ `start_at`) is copied into the asset store in Rust BEFORE the window sees createTasks/updateTasks (`mailink/decision_files.rs`; a file that can't be copied refuses the ask, an agent-written `asset_id` is stripped), served as `asset` (`decision: true`) + `startAt` on `blocker.options`/`picks`, pinned against eviction while its question is open, and named in the answer typed back, docs/tasks.md §3.1.4; 0.38: a paired phone's `device_model`/`os_version` on `/pair` and `/push-register`, which also refreshes its `device_name` unless the human renamed it in Preferences — `MailinkDevice.name_set_on_desktop`, §6.3; 0.39: `/wake` no longer types `/maiterm init` (`already-running`); 0.40: `AgentRequest.noDeadline`, requests never lapse, `expiresAt` served as the year 2100 because an older phone drops a request without it); §14 is which account a chat runs as, §6.2 per-phone push mutes. **A screen-read prompt (Claude's workspace-trust dialog, `mailink/trust.rs`) makes an UNREGISTERED tab a `permission`**, and every automated path that types into a tab must ask `trust_dialog_open` first: an Enter there confirms "No, exit"
- `docs/loom.md` — Workstream Loom (Cmd+Shift+J): **the Overlord deck's home view** (it absorbed the Fleet), window-wide. Focus (talk to agents: condensed chat, in-place permission/question/task answers, a composer), Weave (agents strung to their tasks), Decisions (`Task.blocker`, docs/tasks.md §3.1, plus watch scripts waiting to be allowed — `ScriptApprovalCard`, docs/follow-ups.md §5.1; the place for anything new that waits on the human, rather than a new prompt surface). Never an overlay on the terminal area: that was tried and is why it moved. The one exception is deliberate and small: each tab's own waiting items as a corner pill/card on its terminal (`WaitingCorner`, "On the terminal"), which opens only on a click and hands the keyboard back. **Every surface that answers a blocker goes through `components/tasks/BlockerCard.svelte`**: its two guards (a draft belongs to its question; nothing untyped is accepted in a question's first 1.5 s) took four review rounds to get right
- `docs/overlord.md` — Overlord per-window supervisor: engine/agent split, rule schema, checkpoint ritual, MCP tools (replyToOverlord/driveTab/listEscalations/proposeRuleChanges)
- `website/CLAUDE.md` — maiterm.dev: the Starlight-docs / hand-authored-landing split, the shared theme contract, the gutter rule, and the copy that has to stay true (licence is source-available, the updater does count users). **Pushing `website/**` to main publishes the site**
- `docs/login.md` — **Managed agent accounts.** maiTerm holds N Claude logins and hands each tab
  the right one. §5 (local, per-tab `CLAUDE_CONFIG_DIR`) works; §6 (remote `setup-token`
  propagation) **works — proven on a real host 2026-09-21**, the proof being
  `Auth token: CLAUDE_CODE_OAUTH_TOKEN` in the remote's `/status`. Read §6.1 before touching
  anything here: **credential precedence is a fall-through,
  so a missing or wrong credential does not error — the tab silently comes up as a different
  account and the work is billed there.** That one fact shapes every design decision in the
  feature, and it is why a §6 test that only checks the tab works proves nothing. The remote
  token never touches argv, the terminal or the frontend: it goes over the stdin of its own ssh
  connection into a per-handoff file the shell reads once (`accounts/remote.rs`) — the ssh command
  maiTerm builds is typed into the user's local shell, so argv means scrollback and history too.
  The handoff file also carries `CLAUDE_CODE_SUBSCRIPTION_TYPE`: a token tells the runtime nothing
  about the plan, and that null changes **which model actually serves the request** (§8.1).
  §2.2 is the precedence list, §5.4 the directory contract, §9 the security posture. The phone
  sees which account a chat runs as through `docs/mailink-protocol.md` §14 — **recorded at spawn,
  never inferred from the active account**, and an SSH chat's account is served only while the one
  ssh process that received that handoff runs
- `docs/stack.md` — Workspace Stack (v1 2026-09-11, console drawer 2026-09-15): a workspace's services (dev server, api, db…) as maiTerm-owned tabs that are **not in the tab strip** (§7 — they open in a drawer over the terminal area, and `pane.active_tab_id` is never one of them); a service is a tab whose shell stays up, the binding lives on `Tab.service_id` (never a `tab_id` on the service), status is never persisted (a Rust mirror serves the priming), every PTY write is behind `get_pty_foreground_job` (shell at prompt / recorded pid), agents are writers over MCP (`updateService` reports ports — no socket sniffing), `createService` with no args returns the suggester's list. Read §5 before adding lifecycle paths that copy a `Tab`
- `docs/follow-ups.md` — Follow-ups (steps 1–5 built 2026-09-30, watch scripts 2026-10-01): an agent schedules a prompt back into **its own tab** (`createFollowUp`/`listFollowUps`/`cancelFollowUp`) — at a time, when a stack service next comes up/stops or a task ends, or when a **watch script** it wrote passes — delivered between turns framed as ⟦FOLLOW-UP⟧. Watch scripts (§5.1, `src-tauri/src/watch.rs`) are the RECOMMENDED way to wait on a condition (no turn spent per check); Rust runs them in their own process group, kills the whole group after every run, and runs nothing the human hasn't approved — approval is decided in Rust, keyed by script + PLACE (`watch::place`: the folder, or `user@host:folder` for an ssh tab, whose script — kind `remote_script`, never `script` + a host, which an older build would run HERE — runs ON that host over the bridge tunnel's ControlMaster socket — `watch/remote.rs`, a stdin-fed wrapper that kills the group there itself; no connection is `Unreachable`, never a broken run), and its waiver preference is deliberately NOT in `preference_meta`. A waiting script is asked as a DECISION in the Loom (one `ScriptApprovalCard` on every surface, one request toast), never a bespoke prompt. Service triggers fire on a status EDGE (`stackStore.onTransition`), never the level; a met condition is persisted once (`meet_tab_follow_up`). An exited agent is relaunched with its runtime's own resume command only at an EMPTY shell prompt (OSC 133 A, nothing typed since — §6.2). Gated under the Overlord (`follow_ups_live()` = Overlord AND the toggle). Lives on `Tab.follow_ups`, **Rust-authoritative**: every change is one atomic command (`add_tab_follow_up`/`take_tab_follow_up`), never a list written back from the mirror; delivery **takes before it types** (at-most-once). A reload MOVES them (`release_moved_claims`), duplicates start empty, imports settle "no follow-up held twice" by tab POSITION. **Never paste over a human's draft: the agent's input box is READ OFF THE SCREEN** (`mailink/input_box.rs`, `agent_input_box` — Claude's `❯` + rules at column 0) as the primary evidence; keystroke timestamps ALONE were tried twice and failed both ways, and remain load-bearing only as the 2 s typing guard, the fallback when the box reads `unknown`, and the after-the-gate abort — don't prune them. Own-tab-only is enforced in Rust (`own_tab_only_refusal`): an explicit `tabId` counts only against a STATED identity. §6.1 is the delivery gate
- `docs/agent-requests.md` — Agent requests the human approves (2026-10-10): agents may read the mesh layout and move tabs/workspaces at once, but anything that changes **which agents can message each other** (`setMesh`, `linkMeshes`, `unlinkMesh`, a move that changes a tab's mesh, a 1:1 bridge via `bridgeWith` — maiLink has no bridge picker; closing its own is at once), a new agent tab (`createTab`), `restartMaiterm`, and a Mattermost post outside a thread the tab may already post in (`comms_post`: a new thread, a one-off, the first post in a thread the agent bound itself — chat monitoring only governs summons, 2026-11-09) only FILE a request (`src-tauri/src/agent_requests.rs`; no deadline, the waiting ones saved across a restart, it ends unanswered only with its tab or window). **Only the human's click on `AgentRequestCard` (Loom Decisions) or the phone approves**: an agent's AskUserQuestion and Claude's tool-permission dialog are not approval. The card's words are maiTerm's (the agent's only as a quoted `reason` — no other agent text reaches what the human or another agent reads as the human's), they must be TRUE about what runs and where (a fork of an ssh agent runs on that host), they must never carry a secret (cards reach the phone), and the filing window carries it out from the stored arguments after re-checking them
- `docs/cross-window-bridge.md` — 1:1 bridges between agents in different windows (built 2026-12-29): Rust owns the pairing (`src-tauri/src/agent_bridge.rs`, both ends in one write; the store's map is only a memory of it), the RECIPIENT's window types the message through its own queue after claiming it (unclaimed in 15 s = withdrawn, never typed late), and meshes, tasks, `run_in` and a Hive coordinator's bridge stay per window
- `docs/mcp-proxy.md` — MCP servers through maiTerm (2026-10-13, `src-tauri/src/mcp_proxy/`): maiTerm signs in to a remote MCP server ONCE and serves it to every agent as its own entry (`/mcp/x/<id>`, written into `~/.claude.json` + every managed account root and `~/.codex/config.toml` by `entries.rs`). **maiTerm is the only OAuth client**, because refresh tokens rotate (two holders kill each other). §4 is the rule set: tools pass through verbatim, the last good list is persisted, **a failure never removes a tool** (a call answers `isError` with a sentence instead), only the upstream changes the list, and changes go out as `list_changed` (Claude and Gemini re-list; Codex 0.157 ignores it). An entry is ours only by its `x-maiterm-proxy: <data slug>/<id>` header: native entries and the OTHER flavor's are never touched. Protected-resource metadata naming another service is refused (it would hand that service's token here). Agents get `listMcpServers` and `addMcpServer` (a request kind `mcp_add`, never a sign-in)
- `docs/relocate.md` — Move project (2026-10-04): a project folder moves and every saved path follows — tabs, services, follow-ups and their approvals, and each agent's per-project state (Claude slug dirs + its own `relocated` record, per-account `.claude.json`; Codex trust/threads/rollouts; Gemini registry). **Agents in the folder are suspended BEFORE the rename, and nothing moves unless every window confirmed** — a live Claude would recreate the old project dir. A tab whose saved folder is gone opens in home with its resume HELD and its cwd not saved over (§4)
- `docs/workspace-share.md` — Workspace Share (2026-09-22): a workspace exported as a `.maiterm-workspace` for ANOTHER user/computer — the sister of backup, carrying structure and never identity. The file is built from an **allowlist** of `Shared*` types (`src-tauri/src/share/`), so a new `Tab` field never reaches it by default — the opposite of reload's whole-record rule, deliberately. Tabs point into repo **roots** (git top level + subpath); import applies one rule to every candidate directory (absent/empty → clone, matching checkout → use, else reject), probes with `git ls-remote`, clones in visible tabs, re-mints every id. Agent tabs start through a one-shot `SplitContext.launchCommand` (never persisted). **An ssh command must be `cleanSshCommand`ed before it reaches the file** — the raw one carries the sender's `MAITERM_AUTH`
- `docs/browser-link.md` — Browser link (2026-10-20, `src-tauri/src/browser_link/`, extension in `chrome-extension/`): an agent tab **diagnoses and drives the tabs its human linked in their own Chrome** (private handles `b1`… and shared handles `s1`… with one destination per Chrome tab, either an agent, workspace or window. Shared access follows eligible agents in the live tree and popups inherit the destination) (console errors, network + response bodies, accessibility snapshot, click/type/keys/navigate, screenshot) through the maiTerm Chrome extension and `chrome.debugger`. **Only the human links** (the extension popup, or approving an agent's `browserRequestTabs` card for tabs it found with `browserFindTabs`, §4.2 — never one another destination holds). An agent closes only tabs it opened itself; any other, or one with unsaved changes, needs the human's card (`browserCloseTabs`, §4.4), and **no agent action may leave Chrome's "Leave site?" dialog up**: it freezes the browser; every browser tool acts on the CALLER's links (`OWN_TAB_ONLY_TOOLS` + `PEER_ADDRESSING_TOOLS`). The extension finds maiTerm over **native messaging — the host is the maiTerm binary itself** (`main()` checks for a `chrome-extension://` arg first) reading `browser-link.json`; the WebSocket `/browser-link` checks the Origin AND that launch's token. Links are in memory in maiTerm; the extension keeps them (`chrome.storage.local`) and re-announces them on reconnect, and after a browser restart (new tab ids) matches each to the tab Chrome restored at exactly its address, group title breaking ties (§1.5). Carried across a tab reload. Focus emulation is ON at attach: without it a background tab silently ignores every click and key. Tools listed only while `browser_link_enabled`
- `docs/file-tree.md` — Files (phase 1 built 2026-10-22: local, read-only): a window-level project tree between the sidebar and the terminals, following the active tab's folder (`src-tauri/src/filetree/`, `src/lib/filetree/`, `components/filetree/`, `stores/fileTree.svelte.ts`). **The human owns the view**: nothing but their toggle opens or closes the column, its resize is a ghost line committed once on pointerup (a width change at a streaming agent duplicates its scrollback), and following a tab reveals its folder without selecting it. Every path on the wire is ROOT-RELATIVE POSIX; abs → rel is Rust's (`ftLocate`), never a JS prefix strip. Listings are sorted only in Rust (a delta carries `at`), applied by generation (a mismatch refreshes the folder), and the rows are spliced, never re-flattened except on a filter flip. While focus is in `[data-filetree]` only `isAppShortcut` keys reach the app (+layout). Preview tabs are in memory only, never a Tab field
- `docs/secrets-vault.md` — Secrets Vault (DESIGN ONLY, 2026-10-22, nothing built): **an agent handles a secret's NAME, never its value** — no MCP tool returns or accepts one; values enter only by the human's entry sheet, Rust generation, capture of an approved command's output, or adoption of a file Rust reads. **Providers first (2026-10-28)**: values live in 1Password when connected (Doppler/Infisical deferred until asked, decision 14), through maiTerm's OWN narrow, read-only credentials (a 1Password service account that can't see prod, `dp.st.` tokens — never a stored human login), with the provider CLIs denied to agents as a speed bump; prod values need a provider. **1Password authorization stays alive while it's used, so a prod read is ONE authorization per HUMAN ACTION, in a fresh `maiterm-1p` helper process that exits afterwards** — nothing an agent does (a prod service restart included) may start a prod read; every key gets the same protection whatever its tier (`risk: live` by default); the local vault (one keychain data key, values in an XChaCha20 file, §5.2) is a labelled fallback for non-prod keys, dev/staging/prod environments with policy by TIER, approved targets bound to ONE environment, delivery over stdin/API (never argv, never typed into a PTY — so stack services start through the `maiterm-run` shim with a peer-verified ticket), a ledger of every delivery that drives rotation runs (pending/current/previous labels, human mint + revoke), leak detection that treats a value in a transcript as already leaked. **Read §1's second paragraph first**: it stops accidental and injected exposure, NOT a determined agent running as the same OS user (a provider doesn't change that — a signed-in `doppler`/`op` hands values to any same-user process; the real boundary is a sandbox). No tool ever hands an agent a run ticket, and adapters pin every destination flag and binary path, since an agent can edit a CLI's config and PATH
- `docs/mute.md` — Mute (2026-10-14): `Tab.muted` / `Workspace.muted` silence every notification from a tab — toast, OS, sound, bell, phone push — but never what waits on the human (Loom, corner card, indicators). Read `AppData::tab_muted` / `workspacesStore.isTabMuted`, never one flag. Gates: `dispatch()` (callers must pass `source.tabId`), the bell, `ring_devices`. Agents flip it with `setMuted`, on the human's say-so
- `docs/file-tree.md` — Files (design 2026-10-22, built in phases §20): a window-level project explorer column (Cmd/Ctrl+Shift+B) that follows the active tab's project. **Idle costs nothing** (native watchers, no local timers), **only the human changes the column's width or open state** (a width change on a streaming PTY duplicates Claude's scrollback), and **agent activity is evidence, labelled** (exact tool events from hooks; a Bash write is "changed while Bash ran", never "claude edited"). Paths on the wire are root-relative POSIX; only Rust maps to native paths. Updates go over a per-subscription `tauri::ipc::Channel` with per-folder generations, never a broadcast emit. Every file op is contained to the root in Rust, trash first, permanent delete only with a single-use ticket, and a folder a tab or agent works in is refused with Move project
- `docs/hive.md` — Hive (build order §16; all nine steps built 2026-10-23–25, not yet tried live, `src-tauri/src/hive/`, `src/lib/hive/`, `components/hive/`): a workspace made into a coordinator agent that spawns sandboxed workers on a goal, with its own folder under `<app data>/hive/<id>` (memory, gallery, `wt.noindex/` read copies). **Its agents are hidden `Tab.hive_role` tabs**: never in the tab strip, never `pane.active_tab_id`, seen only in `HiveView`; anything that counts or picks "a tab" asks `isStripHidden` (TS) / `Tab::is_strip_hidden` (Rust), and they can't be moved, archived, duplicated or driven by the Overlord. **Every launch and relaunch of a `hive_role` tab goes through the launch builder** (`hive_launch_command` → `prepare_launch`, §11.1), never `claude --resume %claudeSessionId`: a generic resume drops the sandbox, the add-dirs, the effort and the memory folder, and no launch record means no launch. **Every hook in a Hive tab is a `type:"command"` hook** (the sandbox breaks localhost http hooks). The PreToolUse gate (`/hive/gate`) **fails closed**: maiTerm down blocks every worker Bash and Write, and its route is never deduplicated. **The coordinator is a normal agent tab** (the human's decision, 2026-10-26, §7.1): unsandboxed, the human's own settings, MCP servers and permission prompts, every tool a normal tab has (a linked browser included); its gate refuses only a push, a remote or a PR merge, and its human's global hooks' copies of its events are dropped (`hive::duplicate_hook_copy`). So worker text it reads is untrusted input to an agent with the human's access: always framed (`deliver::frame_escape`). Workers can't install packages in their own shell (Claude's sandbox denies `**/.vscode/**` under the cwd): setup comes from the lockfile (`hive/deps.rs`) and a reinstall is a `hiveRun` job reaching the registries through `hive/registry_proxy.rs`. §13.1 holds the measured spike and probe results that override older text, and `src-tauri/src/hive/probe.rs` re-runs them (`cargo test --lib hive::probe -- --ignored`). Every persisted Hive field is a String kind with `serde(default)`, never a new enum variant
- `docs/apple-mail.md` — Apple Mail for agents (built 2026-11-23, `src-tauri/src/mail/`): six READ-ONLY MCP tools over Mail's own `Envelope Index` + `.emlx` files (never Mail.app, never a write, so nothing is marked read). Human-only switch `mail_enabled` + ticked `mail_accounts`, neither in `preference_meta`; SSH tabs yes, Hive workers never. Gmail labels live in the `labels` table, not `messages.mailbox`; dedupe by `global_message_id`; Spotlight doesn't index mail, so body search is a bounded scan that reports what it read. Check per-row `messages` queries with `EXPLAIN QUERY PLAN` (the `deleted` index trap, §2)
- `docs/agent-defaults.md` — Agent Defaults (built 2026-11-22, `src-tauri/src/agent_defaults.rs`): a Preferences section that sets each agent's own user-level defaults (Claude advisor/model/effort/transcript retention, Codex model/effort/reviewer/screen — `[tui] fullscreen_transcript`, Scrollback vs its default Fullscreen, Antigravity mode/display) in that agent's settings file. Deshittify's mechanics (disk is the state, "Agent's default" = key absent, only our keys touched), but VALUES, not rules; no preference, no MCP tool. **maiTerm changes only the settings the human TICKED** (an unticked one is never touched, here or on a host; a section switch turns it all off), and a ticked one is MIRRORED to every bridged SSH host, removals included — from the RECORDED value (`~/.maiterm/agent-defaults.json`), never from whatever the local file holds at connect time (§2.1). Re-verify every key against the installed CLI when it updates (a wrong key is silently ignored). The advisor is written WITH `CLAUDE_CODE_ENABLE_EXPERIMENTAL_ADVISOR_TOOL`: telemetry off (Deshittify) stops Claude fetching the feature flag the advisor sits behind
- `docs/timing-audit.md` — Timing audit (PLAN ONLY, 2026-11-15, nothing fixed): every sleep, timeout, interval and clock threshold in `src-tauri/src` outside `filetree/`, 300 sites classed A (wait on an event instead), B (test sleep to remove), C (time is the behaviour: inject the clock) or D (a hang-to-failure net), with the goal, waves and traps for the Hive that fixes them. **Waiting a fixed time and hoping is a defect, and so is a "timing flake"** (Darryl, 2026-11-15, §1): wait on an event, ack or condition, never prove a non-event by sleeping, and a deadline may only turn a hang into a failure. Note that ast-grep patterns miss code inside macros such as `assert!` and `select!` (§3.1)

## Commands

```bash
npm run dev          # Start Vite dev server (frontend only)
npm run check        # TypeScript + Svelte type checking
npm run tauri:dev    # Full app development (frontend + backend + MCP bridge)
npm run tauri:build  # Production build
cargo check          # Check Rust compilation (in src-tauri/)
```

**Note**: `npm run tauri:dev` passes `--features mcp-bridge --config src-tauri/tauri.dev.conf.json` to enable the Claude Code MCP bridge and apply dev-specific CSP overrides.

## Key Patterns

### Svelte 5 Stores

Stores use the runes API with a factory function pattern:

```typescript
function createMyStore() {
  let value = $state<Type>(initial);

  return {
    get value() { return value; },  // Getter for reactivity

    async setValue(newValue: Type) {
      await commands.setValue(newValue);  // Persist to backend
      value = newValue;                   // Update local state
    }
  };
}

export const myStore = createMyStore();
```

### Tauri Commands

1. Define Rust struct in `state/workspace.rs` with serde derives
2. Add command in `commands/workspace.rs`
3. Register in `lib.rs` invoke_handler
4. Add TypeScript type in `tauri/types.ts`
5. Add wrapper function in `tauri/commands.ts`

### Component Patterns

- **Modals**: Follow `HelpModal.svelte` pattern (backdrop, escape key, close button)
- **Reactive effects**: Use `$effect()` for side effects, return cleanup function if needed
- **Props**: Use `$props()` with TypeScript interface

### Rust State

- All state wrapped in `Arc<AppState>` and managed by Tauri
- Use `state.app_data.read()` for queries, `state.app_data.write()` for mutations
- Always call `save_state(&app_data)` after mutations

## Styling

**Theme system**: 15 built-in themes + custom theme support. Default is Tokyo Night.

```css
--bg-dark: #1a1b26;     /* Main background */
--bg-medium: #24283b;   /* Elevated surfaces */
--bg-light: #414868;    /* Borders, hover states */
--fg: #c0caf5;          /* Primary text */
--fg-dim: #565f89;      /* Secondary text */
--accent: #7aa2f7;      /* Interactive elements */
```

Themes defined in `src/lib/themes/index.ts`. Applied via `applyUiTheme()` which sets CSS variables on `document.documentElement`. Use CSS variables from `app.css`. Component styles are scoped.

## Data Model

```
Workspace
├── id, name
├── panes: Pane[]
├── active_pane_id
├── split_root: SplitNode (binary tree of pane layout)
├── overlord (bool — hosts the Overlord board + agent; one per window, own sidebar accessor row)
├── overlord_exempt (bool — every tab in it is invisible to the Overlord engine and refused by its tools)
├── bridge_all (bool — Mesh Workspace) + mesh_topics; mesh_links (explicit symmetric non-transitive pairwise linked workspace IDs within one window; legacy mesh_group migrated on load; topics persist on their owner's workspace — docs/mesh-workspace.md §17)
├── stack: Service[] (docs/stack.md — definitions only; which tab runs one is `Tab.service_id`, status is never persisted)
├── parent_id (the workspace it's shown under in the sidebar — a Hive under its project; one level, same window, set only by the human's "Show under ▸"; a dangling id = top level; remapped on window duplicate)
└── notes: WorkspaceNote[] (workspace-level notes)

Pane
├── id, name
├── tabs: Tab[]
└── active_tab_id

Tab
├── id, name, custom_name (bool — true if user explicitly renamed)
├── tab_type: 'terminal' | 'editor' | 'diff' | 'board'
├── pty_id (terminal tabs — see the pitfall below: NOT "has a live PTY")
├── suspended_at (PTY killed by suspend; cleared when it goes live again)
├── archived_tasks (task rows parked with the tab while ARCHIVED; empty on a live tab)
├── editor_file (editor tabs — EditorFileInfo)
├── diff_context (diff tabs — DiffContext)
├── scrollback (serialized terminal state)
├── notes, notes_open, notes_mode (per-tab markdown notes)
├── tasks_open (per-tab task panel visibility)
├── overlord_exempt (per-tab Overlord exemption; the workspace flag covers all its tabs)
├── service_id (the stack service this tab runs — carried on reload, never on duplicate; `clone_workspace_with_id_mapping` sets None). **A tab with one is NOT in the tab strip** and is never `pane.active_tab_id`: it is seen in the console drawer (docs/stack.md §7). Anything counting or picking "a tab" must filter it out
├── follow_ups (docs/follow-ups.md — prompts scheduled back into this tab's agent; MOVED on reload, cleared on duplicate/clone, never in a share file; the frontend changes it only via `add_tab_follow_up`/`take_tab_follow_up` — Rust lifecycle paths (reload, import, clone) handle the rest)
├── auto_continue, stop_after (docs/tasks-run-order.md — hand the agent its next task on each turn end, down to the stop line under task `stop_after`; carried on reload and cleared on the original, cleared on duplicate/clone; the engine is `stores/autoContinue.svelte.ts`, fired by the Stop hook EDGE, never the idle level)
└── trigger_variables (persisted variable map from triggers)

SplitNode = SplitLeaf { pane_id } | SplitBranch { id, direction, ratio, children }

Preferences
├── theme, custom_themes, font_size, font_family
├── cursor_style, cursor_blink
├── auto_save_interval, scrollback_limit
├── prompt_patterns, notification_mode, notification_sound
├── clone_cwd, clone_scrollback, clone_ssh, clone_history, clone_notes
├── claude_code_ide, claude_code_ide_ssh
├── triggers, hidden_default_triggers
├── tasks_enabled (gates the task MCP tools AND the initSession priming), tasks_width
├── stack_enabled (gates the eleven stack MCP tools AND the live priming line), stack_console_height
├── overlord_enabled, overlord_propose_mode, overlord_rules, hidden_default_overlord_rules
├── overlord_answers_escalations (default off — the Overlord AGENT answers tabs' escalations; read `escalations_to_overlord()` / `preferencesStore.escalationsToOverlord`), overlord_playbook (its standing answers; agent proposes, human approves). Neither in `preference_meta` — docs/overlord.md §9.1.2
├── follow_ups_enabled (default on, only counts while overlord_enabled — read `Preferences::follow_ups_live()` / `preferencesStore.followUpsLive`, never the raw flag), follow_ups_resume_agent (a due follow-up relaunches an exited agent, docs/follow-ups.md §6.2), restart_resume_agents (default on; agents working when maiTerm quits, updates or is deployed are told to carry on after it, docs/follow-ups.md §6.4 — read `restart_resume_live()` / `restartResumeLive`) + restart_resume_ask (default off, the menu Quit asks first), follow_ups_scripts_unattended (watch scripts run without approval, §5.1 — NOT in `preference_meta`; the approvals themselves are `AppData.approved_watch_scripts`, not a preference)
├── comms_provider, comms_server_url, comms_bot_token, comms_authorized_users, comms_pickup_users, comms_instructions (Mattermost bot; token + user lists + instructions never in preference_meta)
├── accounts_enabled, accounts_setup_complete, active_account_ids, managed_accounts (docs/login.md; **none of the four are in `preference_meta`, so no MCP tool can read them** — §9.3 makes that surface status-only. `managed_accounts` holds label/email/org/plan and `token_minted_at`, NEVER a credential: the remote token lives in the OS keychain via `accounts::vault`)
└── (see state/workspace.rs for full list)
```

## Notifications

Three-mode notification system controlled by `notification_mode` preference:

- **auto** (default): In-app toasts when window is focused, OS notifications when unfocused
- **in_app**: Always show in-app toasts
- **native**: Always use OS notifications
- **disabled**: No notifications

Architecture: `notificationDispatch.ts` routes `dispatch(title, body, type, source?)` calls based on mode + focus state. Toast UI in `Toast.svelte` (rendered in `+layout.svelte`), store in `toasts.svelte.ts` (max 3 visible, configurable auto-dismiss).

**Deep-linking**: Both toasts and OS notifications carry `source.tabId`. Clicking a toast calls `navigateToTab(tabId)`. **Note**: `onAction` only fires on mobile (iOS/Android) — desktop `notify_rust` is fire-and-forget.

**Command completion** (`notifications.svelte.ts`): Only notifies if tab is not visible and command duration exceeds `notify_min_duration` (default 30s).

## Dev/Production Isolation

Dev and production builds use **separate data directories** so they can run simultaneously without state corruption:

- **Dev** (`tauri:dev`): `~/Library/Application Support/com.aiterm.dev/`
- **Production** (`tauri:build`): `~/Library/Application Support/com.aiterm.app/`

Controlled by `cfg!(debug_assertions)` in `state/persistence.rs` → `app_data_slug()`. **Do not** hardcode `com.aiterm.app` anywhere — always use `app_data_slug()` in Rust.

## Keyboard Shortcuts

| Shortcut | Action |
|----------|--------|
| Cmd+T | New tab |
| Cmd+W | Close tab (or pane if last tab) — requires two presses within 2s |
| Cmd+1-9 | Switch to tab |
| Cmd+Shift+[ / ] | Previous / next tab |
| Cmd+Shift+T | Duplicate tab |
| Cmd+Shift+R | Reload tab (duplicate + close original) |
| Cmd+D | Split pane (duplicate current tab) |
| Cmd+N | New window |
| Cmd+Shift+N | Duplicate window |
| Cmd+O | Open file in editor tab |
| Cmd+S | Save file (editor tabs only) |
| Cmd+F | Find/replace (editor tabs) / terminal search |
| Cmd+G | Goto line (editor tabs; find-next while search panel is open) |
| Cmd+E | Toggle notes panel |
| Cmd+Shift+E | Toggle tasks panel |
| Cmd+Shift+C | Toggle composer dock |
| Cmd+Shift+J | Workstream Loom |
| Cmd+Shift+B | Files column: open and focus / focus / close (docs/file-tree.md §11) |
| Cmd+, | Preferences |
| Cmd+/ | Help |

Defined in `+layout.svelte` handleKeydown. Cmd+F/K/S/D intercepted in capture phase — returns early for editor tabs to let CodeMirror handle them.

## Type Safety

- Rust structs and TypeScript interfaces must stay in sync
- Use `snake_case` for Rust/serde, same in TypeScript (not camelCase)
- Tauri commands return `Result<T, String>` for error handling

## Adding a New Feature Checklist

### New Tauri Command
1. [ ] Add/modify struct in `src-tauri/src/state/workspace.rs`
2. [ ] Add command function in `src-tauri/src/commands/workspace.rs`
3. [ ] Register command in `src-tauri/src/lib.rs` generate_handler!
4. [ ] Export types from `src-tauri/src/state/mod.rs` if new
5. [ ] Add TypeScript interface in `src/lib/tauri/types.ts`
6. [ ] Add invoke wrapper in `src/lib/tauri/commands.ts`
7. [ ] Run `cargo check` and `npm run check`

### New Preference
1. [ ] Field with a serde default in `state/workspace.rs`, in `tauri/types.ts`, and a getter + setter in `stores/preferences.svelte.ts`
2. [ ] An entry in `src/lib/preferences/catalog.ts`: its label, hint and search words live there and nowhere else
3. [ ] A row with that id on its page in `src/lib/components/preferences/` (`PrefToggle`, `PrefSelect`, `PrefNumber`, or `PrefRow` around anything else), inside a `PrefSection`. `catalog.test.ts` fails if the two disagree
4. [ ] Link to it with `openPreferencesWindow('<page or setting id>')` rather than only naming where it is

### New Store
1. [ ] Create `src/lib/stores/mystore.svelte.ts`
2. [ ] Use factory function pattern with `$state` runes
3. [ ] Export getters for reactive access
4. [ ] Call Tauri commands in async methods

### New Modal
1. [ ] Create component following `HelpModal.svelte` pattern
2. [ ] Add state variable in `+layout.svelte`
3. [ ] Add keyboard shortcut in handleKeydown
4. [ ] Render modal at bottom of `+layout.svelte`

## Debugging

### Logging

Uses `tauri-plugin-log` — all logs go to a log file, stdout, and (in dev) browser devtools via `attachConsole()`. Rust and frontend share the same log file.

**Rust** — use `log` crate macros (`log::info!`, `log::warn!`, `log::error!`, `log::debug!`).
**Frontend** — import from `@tauri-apps/plugin-log` (`error`, `info`, `warn`, `debug`).
Do **not** use `eprintln!()` or `console.error()` — they bypass the log file.

Uncaught webview errors and unhandled promise rejections are captured in `+layout.svelte` and forwarded to the log tagged `[WEBVIEW_ERROR]` — `grep "\[WEBVIEW_ERROR\]" aiterm.log` to find renderer-side exceptions that may precede a WebContent crash.

### Log file locations

| OS | Dev | Prod |
|----|-----|------|
| **macOS** | `~/Library/Logs/com.aiterm.app/aiterm-dev.log` | `~/Library/Logs/com.aiterm.app/aiterm.log` |
| **Linux** | `~/.config/aiterm/logs/aiterm-dev.log` | `~/.config/aiterm/logs/aiterm.log` |
| **Windows** | `%APPDATA%\aiterm\logs\aiterm-dev.log` | `%APPDATA%\aiterm\logs\aiterm.log` |

### State file

Check `~/Library/Application Support/com.aiterm.dev/aiterm-state.json` (dev) or `com.aiterm.app/` (prod)

### Post-crash forensics

The same data dir holds `aiterm-running.marker`, refreshed each minute by the memory sampler and deleted by `exit_app`. If it survives to the next launch, the previous run died uncleanly — surfaced as `previous_run.crashed` + `previous_run.marker_mtime_secs` (upper bound on time-of-death) in `getDiagnostics`.

Also in `getDiagnostics`: `crash_reports` — newest 20 entries from `~/Library/Logs/DiagnosticReports/` (and `Retired/`) within the last 30 days, filtered to `maiTerm*` and `com.apple.WebKit.WebContent*` `.ips`/`.crash` files. Each entry has `mtime_secs`, `process`, `exception_type`, `termination_reason`. May require Full Disk Access on macOS to read; silently empty on permission failure (`check_full_disk_access` is wired into the UI).

Memory trend (`aiterm-memory-trend.json`) is reseeded into the in-memory ring buffer at startup so RSS history survives a restart — see the Logging note about `[WEBVIEW_ERROR]` for the JS-side complement.

## Common Pitfalls

- **Async in onMount**: Don't make onMount async, use IIFE or fire-and-forget instead
- **Effect cleanup**: Return cleanup function from `$effect()` when setting up intervals/listeners
- **Map reactivity**: When mutating Maps in stores, create new Map: `instances = new Map(instances)`
- **PTY lifecycle**: Kill PTY in onDestroy, save scrollback before disposal
- **`\u` in Svelte templates**: Interpreted as unicode escape. Use expression syntax: `{'\\u'}`
- **Svelte $effect reactive loops with stores**: `clearFoo()` that reads `$state` inside `$effect` subscribes the effect to that state. Wrap in `untrack()` to prevent re-triggering.
- **`confirm()` doesn't work in Tauri webviews**: Use inline confirmation UI instead of `window.confirm()`.
- **The app is unselectable by default (`app.css`), so new UI showing text a human may copy must opt in**: anything an agent wrote, an address, a path, an error. Use the `.selectable` class, or render agent text with `TaskText` / `TaskMarkdown` / `LinkedText` (which also turns web addresses into links). Text inside a `<button>` can never be selected and a link can't sit in one: don't put copyable text in a button. Every `http(s)`/`mailto` link opens in the browser through the one app-wide handler (`utils/externalLinks.ts`); never let an `<a href>` navigate the webview.
- **Svelte's `autofocus` is not focus.** It compiles to a microtask that focuses only if `document.activeElement === body` — true when a mouse opened the thing (WebKit doesn't mouse-focus `<button>`), false when a keyboard did, where the opener keeps focus. If that opener sits OUTSIDE a modal's backdrop, a backdrop-bound Escape handler never fires either: no typing, no Escape, mouse-only exit. Focus explicitly on `requestAnimationFrame`, as `QuickOpen.svelte` and `AgentBridgePicker.svelte` do.
- **`white-space: nowrap` in the side docks is usually a regression.** They're 200–320px, and real workstream/tab/workspace names overflow that — two sharing a prefix then clip to the same visible string. Let it wrap (`overflow-wrap: anywhere`) unless there's a tooltip carrying the full text.
- **Tauri PluginListener cleanup**: `onAction()` and similar return `PluginListener` objects, not functions. Clean up with `.unregister()`.
- **Serde round-trip pitfall**: Rust `skip_serializing_if = "Option::is_none"` omits null fields → loaded JS objects have `undefined` instead of `null`. Use field-by-field comparison with `?? null` normalization, NOT `JSON.stringify`.
- **Reload replaces a tab under a NEW id**: `reloadTab` = `duplicateTab` + `deleteTab(original)`. State transfer goes through `carry_tab_state_on_reload` (`commands/workspace.rs`), which copies the WHOLE `Tab` record and names its exceptions — never re-introduce an allowlist here, that is what made every new `Tab` field a silent regression. Anything a genuine *duplicate* must not inherit (bound comms threads, monitored channels) is MOVED — cleared on the original in the same write — so the comms watcher can't catch both tabs holding one claim. Non-`Tab` state keyed by tab id (agent bridge, mesh, tasks) has its own `remapTab` calls at the end of `reloadTab`.
- **New workspace insert order**: New workspaces insert after the currently active workspace (not appended to end), persisted via `reorderWorkspaces`.
- **`tab.pty_id` is NOT "has a live PTY"** — in the frontend mirror it means "has had one". `suspendTab` clears `pty_id` and stamps `suspended_at` in both Rust and the mirror, whereas `suspendWorkspace` clears it in Rust and writes only `suspended = true` back to the mirror; a cancelled session restore leaves `pty_id` set deliberately. The app's own test for whether a tab must stay behind the resume gate is `isSuspendedForActivationGate` (`src/lib/workspace/nextActiveTab.ts`, used in `+page.svelte`), which checks `!!tab.pty_id || !!tab.suspended_at` without a live, spawning, activated, reattachable, or restore-queued instance. For "can anything reach this tab", ask `terminalsStore.get(tabId)`.
- **Four tab states get confused, and they are separate**: a SUSPENDED TAB (PTY killed, still in the pane tree, inside a possibly-active workspace — `resumeTab`); a SUSPENDED WORKSPACE (all its tabs parked at once — `resumeWorkspace`); an ARCHIVED tab (lifted out of the pane tree into `archived_tabs` — `restoreArchivedTab`); and NOT LOADED (`TerminalPane` unmounted, PTY may be alive). `docs/overlord.md` has the table.
- **`cargo check` does not compile tests.** Adding a field to a struct with exhaustive literals in `#[cfg(test)]` code passes `cargo check` and fails `cargo test`. Run `cargo check --tests` after a schema change.
- **Start programs through `util::proc` (`proc::command("git")`, or `proc::program("ssh")` inside a `Command::new`), never by bare name.** macOS spawns a process for every PATH folder it tries: 19 process ids and 1.2 ms per `ssh`, against 1 and 0.3 ms by full path.
- **macOS's `ssh` ends itself at about 1,000 connections** (`poll: Invalid argument`: no descriptor numbered 1,024 or above, whatever the open-file limit). All agents of one `user@host` share ONE tunnel, so anything that holds a connection open per agent counts against it: don't add one for a remote agent without reading docs/mcp-proxy.md §4.4.
- **Restart maiTerm only through `restart_app` (`src-tauri/src/reopen.rs`), never tauri's `process::restart`/`relaunch()`.** On macOS those spawn the new app from the old one, so macOS never registers it as an opened app and, after an update, charges its tabs' network access to a build that no longer exists: every LAN device answered "No route to host" (2026-12-21). `restart_app` has macOS open the bundle once the old process is gone; its steps are in `reopen.log` beside `aiterm.log`.
- **A port or lock isn't free the instant it is dropped.** A program being started holds a copy of every open file until its exec (up to 5 ms), so a test that asserts "released" at once fails when a parallel test spawns something. Wait for the release, with a deadline.
- **Width resizes mid-stream duplicate TUI scrollback**: Claude Code re-renders its retained transcript on every cols change; the old rendering stays in history → permanent duplicate blocks. `resize_pty` coalesces resizes (250ms trailing debounce while output is hot, no-ops skipped), and background tabs spawn at their saved size instead of 80×24 to avoid a width jump on first view. Never add code paths that fire gratuitous width changes at a streaming PTY.
- **Agent hook events arrive twice per tool call, from every working agent — anything that reacts to agent state runs at that rate.** A window has hundreds of tabs, so a reader that walks all of them on each change is n × events. Two traps made the MAIN window sluggish (2026-11-05): (1) a component that stays MOUNTED while unseen (a modal rendered `{#if open}` inside but with script-level `$effect`s, a board/portal tab hidden by opacity) still runs its deriveds if anything live reads them — gate tab-walking work on `open`/`visible`; (2) a whole-collection `$state` replaced on every change re-runs every reader of every key — `agentStateStore`'s `SessionTable` is per-tab and holds a key for every tab, so look a tab up with `getState(tabId)` rather than iterating, and keep it that way.
