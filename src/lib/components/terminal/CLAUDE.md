# Terminal Components

> **Split-pane performance**: why split panes degrade rendering while separate
> windows don't (one JS main thread per webview vs. one process per window), and the
> options to fix it — see [`docs/split-pane-performance.md`](../../../../docs/split-pane-performance.md).

## Architecture: alacritty_terminal + xterm.js

Terminal parsing and buffer management runs in Rust via `alacritty_terminal`. xterm.js serves only as a thin renderer (scrollback=0, ~2KB per terminal).

```
PTY reader thread (Rust)
  → raw bytes to OscInterceptor (extracts OSC 7/133/9/1337, emits Tauri events)
  → raw bytes to alacritty_terminal::Term (VTE parse + buffer management)
  → Term's EventListener emits Event::Title, Event::Bell, Event::ClipboardStore → Tauri events
  → render_viewport() extracts visible cells → ANSI string (throttled ~60fps)
  → emit "term-frame-{ptyId}" to frontend (xterm.js writes ANSI for rendering)
  → emit "pty-raw-{ptyId}" for frontend trigger engine (temporary bridge)

Frontend (xterm.js scrollback=0):
  → receives ANSI frame via term-frame event, writes to terminal for rendering only
  → listens to term-title, term-osc7, term-osc133, term-bell, term-clipboard events
  → routes to existing stores (terminalsStore, activityStore, triggers)
```

**Key Rust files** (`src-tauri/src/terminal/`):
- `handle.rs` — `TerminalHandle` wraps `Term<AitermEventProxy>`, `OscInterceptor`, VTE `Processor`
- `event_proxy.rs` — `AitermEventProxy` implements `EventListener`, routes Title/Bell/Clipboard/PtyWrite events
- `render.rs` — `render_viewport()` iterates grid cells, emits SGR sequences, returns `TerminalFrame`
- `osc.rs` — `OscInterceptor` state machine scans raw bytes for OSC 7/9/133/633/1337/7501 (incl. maiTerm's own `Maiterm*` 1337 keys for the command-line probe and OSC 7501 Program Status Protocol)
- `program_status.rs` — OSC 7501 parser, capability probe reply (`OSC 7501;?` → `states=idle,working,done,blocked,error:kinds=permission,question,auth`, written to the PTY before `alacritty_terminal` runs so it always precedes a trailing DA1 response and without bumping `bytes_written`), and per-terminal `ProgramStatusTracker` (hierarchical `id`, `app` inheritance, `failed` alias → `error`, phantom bash `133;B` guard via `bytes_written`, signal-exit cleanup on `133;D` 129–192). Emits `program-status-changed` to `stores/programStatus.svelte.ts` (native agent hooks stay authoritative on agent tabs)
- `prompt_line.rs` — bash's "is the command line empty?" read off the grid against a PS1 prompt-end mark; its `advance` is what the PTY reader feeds bytes through (see Shell Integration)
- `search.rs` — buffer search using `RegexSearch` (replaces @xterm/addon-search)
- `serialize.rs` — buffer serialization/restore via VTE parser (replaces @xterm/addon-serialize)

**Tauri commands** (6 new):
- `scroll_terminal`, `scroll_terminal_to`, `get_terminal_scrollback_info`
- `search_terminal`, `serialize_terminal`, `restore_terminal_scrollback`

**Frontend event listeners** (TerminalPane.svelte):
- `term-frame-{ptyId}` — rendered ANSI viewport from Rust → `terminal.write(frame.ansi)`
- `pty-raw-{ptyId}` — raw bytes for trigger engine + activity tracking
- `term-title-{ptyId}` — title changes (OSC 0/2)
- `term-osc7-{ptyId}` — CWD reports (OSC 7, iTerm2 1337)
- `term-osc133-{ptyId}` — shell integration (OSC 133/633)
- `term-notification-{ptyId}` — notification requests (OSC 9)
- `term-clipboard-{ptyId}` — clipboard set (OSC 52)
- `term-bell-{ptyId}` — terminal bell

**Resize coalescing (`pty/manager.rs::resize_pty`)**: TUIs (Claude Code/Ink) re-render their retained transcript on every *width* change; mid-stream, the previous rendering has already scrolled into history where it can't be erased, so each SIGWINCH leaves a permanent duplicate block in scrollback (rows-only changes don't re-wrap and are harmless). `resize_pty` therefore: (1) skips resizes that match the current grid; (2) while output is hot (last PTY read < 1s — an active TUI's spinner keeps this true), defers the resize with a 250ms trailing debounce and applies only the final size — an A→B→A flap nets zero SIGWINCHes. Idle resizes apply immediately. PTY and alacritty grid are always resized together.

**Background tab sizing**: hidden tabs can't be measured at mount, so they'd spawn at xterm's 80×24 default and take a width jump on first view (→ TUI re-render → scrollback duplication). `save_terminal_scrollback` records the grid size (cols/rows columns in the SQLite scrollback DB); a hidden fresh spawn applies `getSavedTerminalSize(tabId)` before spawning, so the later fit is a no-op when the restored layout matches.

**Scrollback lifecycle**:
- Serialization: `serializeTerminal(ptyId)` calls Rust to serialize full buffer as ANSI string
- Restore: `restoreTerminalScrollback(ptyId, scrollback)` feeds ANSI through VTE parser into Term
- Auto-save: periodic `serializeTerminal` → `setTabScrollback` (staggered, dirty-tracked)
- Old xterm.js SerializeAddon format is backward compatible (both produce ANSI)
- Rust `serialize_terminal` returns error when alternate screen is active (skips TUI content)
- Orphaned SGR 4 underlines from old OSC 8 links are stripped in Rust's `strip_orphaned_underlines()`

## Portal Pattern (Terminal Persistence)

When the split tree changes (leaf → split node), Svelte destroys and recreates the entire subtree. To prevent terminals from being killed and recreated:

- **TerminalPanes render flat** at the `+page.svelte` level in a keyed `{#each}` block over all tabs
- **SplitPane renders empty slot divs** with `data-terminal-slot={tab.id}`
- **TerminalPane portals** its `containerRef` into the matching slot via `attachToSlot()`
- **SplitPane dispatches** `terminal-slot-ready` CustomEvents on mount so TerminalPanes can re-attach after splits
- Guard `fitWithPadding` with `containerRef.isConnected` to skip when detached between portal moves

**Do not** move TerminalPane rendering into SplitPane — this breaks terminal persistence on split.

**EditorPane and DiffPane use the same portal pattern** — `attachToSlot()` portals into `data-terminal-slot={tabId}`, listens for `terminal-slot-ready`.

## Tab Move Between Workspaces (PTY Preservation)

Dragging a terminal tab to another workspace preserves the running PTY instead of killing and respawning:

- **`terminalsStore.preservePty(ptyId)`** — called before the move, prevents `onDestroy` from killing the PTY
- **`terminalsStore.consumePreserve(ptyId)`** — consumed once at the top of `onDestroy`; when set, skips `killTerminal` **and** skips `disableBridge`. The SSH MCP bridge is keyed by `tabId` (unchanged across a move), so the reattaching pane keeps using it. Tearing it down on move would drop the bridge state, and the new pane's `term-title` handler would then re-run `enableBridge`, re-injecting `export MAITERM_TAB_ID=…` into the live (e.g. compacting) session.
- **Backend `move_tab_to_workspace`** — atomically moves the tab (with `pty_id`) between workspaces
- **`existingPtyId` prop** — `+page.svelte` passes `tab.pty_id` only when `terminalsStore.get(tab.id)` is truthy (avoids reattach on app restart with stale PTY IDs)
- **New TerminalPane reattach** — when `existingPtyId` is set, skips `spawnTerminal`, SSH replay, and auto-resume; sets up fresh event listeners and registers with the store. A tab whose ssh died is NOT this pane's to notice or reconnect — see **SSH drop recovery** below.

**Reattach sizing**: the new xterm instance is synced to the live alacritty grid size (`getTerminalScrollbackInfo().viewport_cols/rows`) before the refit, so the running TUI never sees an 80×24 transient. The post-layout `resizeTerminal` is a no-op in Rust when the fitted size matches the grid — an unchanged layout sends no SIGWINCH at all.

## Tab / Workspace Move Between Windows

Workspace menu "Move to Window ›" and tab menu "Move to › window › workspace" (`stores/windowMove.ts`). Rust moves the record between `WindowData`s (`move_workspace_to_window` / `move_tab_to_window` — never the delete paths, which wipe SQLite scrollback); the PTYs stay up and the TARGET webview reattaches. What each webview holds in memory is handed across in the `window-move-in` event payload (SSH MCP bridge state incl. `injectedEnvPort`, the lost-ssh badge, a workspace's stack runtime), and the source must `terminalsStore.unregister` the moved tabs — its preserved-PTY `onDestroy` skips that, and a stale instance would be killed by `killAllTerminals` when the source window closes.

- **Moved-in PTYs use `markMovedIn`/`canReattach`, not the reload set** (the load-time seed is every live PTY in the app). A lost-ssh badge that moves in is `adopt`ed: the target window's store takes over its reconnect.
- **The target mounts EVERY moved live tab** (`activate-tab`), not just the visible one: an unmounted tab with a `pty_id` and no instance reads as suspended, and resuming it would spawn a second shell beside the live one. `+page`'s suspended test excludes `canReattach` PTYs for the same reason.
- An agent bridge stays connected when only one end moves (docs/cross-window-bridge.md), except a Hive coordinator's and a fork's still being introduced, which close. Diff and board tabs, dirty editors and the Overlord workspace don't move.

## SSH drop recovery

An ssh that dies of a transport failure (exit 255) is reconnected unattended once its host answers. Built 2026-11-11 after a drop took ~75 tabs and one was detected.

- **Rust decides what a drop is** (`src-tauri/src/pty/ssh_watch.rs`), on the PTY reader thread, for every terminal. Never move the judgement back into `TerminalPane`: a pane mounts only once its workspace has been opened, so most ssh tabs have none. Rust finds the ssh itself (a foreground probe 1.2s after each `133;B/C`) and confirms a `D` against the process table 300ms later: ssh still in front means the exit was the REMOTE shell's; the local shell holding the tty after a 255 is the drop. `list_dropped_ssh` + the `ssh-dropped` event serve it; the next command start forgets it.
- **A `133;B` right after the exit is not a command.** Any PROMPT_COMMAND item after maiTerm's hook trips its DEBUG trap at every prompt, and the installed `~/.bashrc` snippet beside the injected hook makes a prompt read `D;255 A B D;0 A`. That phantom `D;0` is what defeated the old detector (the 255 was overwritten before it was read), and the phantom `B` wiped the old Rust record. The confirmation waits the prompt out and then trusts the process table, whatever marks went by.
- **The window's store reconnects** (`stores/sshDisconnect.svelte.ts`), mounted pane or not: `replaySsh` types the ssh, waits for the bridge as proof the host answered, then types the tab's resume command — only when the dropped host is the tab's `auto_resume_ssh_command` host. A mounted pane is asked to do the typing (`ssh-reconnect` event) so its title watcher knows the ssh is maiTerm's.
- **It waits for the host, not a timer.** One `probe_ssh_host` per host (its own BatchMode connection; a host wanting a password is a no), 5s → 60s backoff, never giving up while a tab waits, pulled forward on `online` and displays-back. Nothing is typed into any tab until it succeeds.
- **Before typing, every time:** the drop is still on Rust's record (anything the human ran cleared it), the shell is at its prompt, and `probe_shell_line` says the line is EMPTY — `null` (can't tell) leaves the tab to its badge. Five reconnects in a row that drop within 90s also leave it to the badge.
- **A dead TUI's leftovers beside the prompt are not the command line** (`terminal/prompt_line.rs`, `Leftover`): the bash grid read used to require the row right of the prompt to be blank, which an agent's input box never is after its ssh dies — the tabs this exists for could never be typed into. It may now hold exactly what it held when a fresh (`133;A`) prompt finished drawing.
- **Never a second agent for a tab** (`resumeOverSsh`, `src-tauri/src/commands/stale_agents.rs`): the old agent can outlive its connection by minutes, and `claude --resume` beside it left 61 sessions running two or three times over (2026-12-30). Every path that types a resume into an ssh tab goes through it: Rust ends what still carries THIS tab's id on a terminal of its own (TERM, then KILL) before the resume is typed. **An agent in the tab's current login is never ended**: every ssh maiTerm types exports a `MAITERM_LOGIN` of its own (`newLogin`), so pass it to `buildSshCommand` in any new path; in an ssh without a known one nothing is ended. **It never asks the human anything** (hundreds of tabs, 2026-12-30): a host with no clear answer is asked again in the background for a few minutes, holding no reconnect slot, then the tab is resumed anyway, unless the human has typed in it since. An agent in tmux/screen/zellij is never ended. Linux hosts only; a tab reloaded after the drop has a new id, so its old agent isn't recognised.
- **A tunnel that keeps dying young waits before the next login** (`Flapping`, ssh_tunnel.rs: 3, 8, 20, 40, 60 s), waited out rather than refused, as a refusal would leave the tab without its agent. What ssh said last is in the log ("ended saying").
- Reconnect info comes from the tab's SAVED fields, never live OSC state: once a drop is known the local prompt has drawn, and a "current folder" read then is a local one.
- Without shell integration Rust has no exit code: the pane's stderr and tunnel-down fallbacks still badge the tab, and it waits for a click.

## Tab Move Between Panes (Same Workspace)

Same PTY-preservation machinery as workspace moves (the `+page.svelte` keyed each is **per-pane**, so a pane move also destroys/recreates the component). Three entry points, all in `TerminalTabs.svelte`:

- **Drag onto another pane's tab bar** — inserts at the hovered position; `move_tab_to_pane` takes `insert_before_tab_id` (an ID, not an index, so `groupActiveTabs` display order can't skew it)
- **Drag onto a pane's body** — edge zones (outer 30%) create a new split on that side via `move_tab_to_split` (the tab *moves* — unlike Cmd+D's `splitPaneWithContext` clone); center zone moves the tab into that pane. Preview overlay is a body-appended `.split-drop-overlay`. Edge zones are gated on the `drag_to_split` preference, **off by default** — a pane's top edge zone sits directly under its own tab bar, so with them on a few pixels of downward drift while clicking a tab splits the pane. With the pref off the whole body reads as `center`, so the edge branch is unreachable from a drag; splitting stays on the tab context menu and Cmd+D.
- **A drag that resolves to no drop target selects the tab it started from.** `justDragged` suppresses the click that follows any drag, so a drag landing nowhere (drift out of the tab bar onto its own pane) would otherwise eat the press entirely and leave the tab unselected.
- **Tab right-click menu** — "Move to New Split Right/Down" + per-pane move items (uses `ContextMenu.svelte`)

Both backend commands remove the source pane and collapse the split tree when the move empties it. `SplitNode::split_pane` takes a `before` flag (left/top edge drops put the new pane first). Guards: dropping a pane's only tab on its own edge, or any tab on its own pane center, is a no-op.

- Terminal created with `new Terminal({ scrollback: 0, ... })` — Rust manages all scrollback
- Required addons: FitAddon (resize), WebLinksAddon (clickable links), CanvasAddon (renderer)
- **No SerializeAddon or SearchAddon** — these are replaced by Rust commands
- **Renderer (default: DOM)**: xterm's built-in DOM renderer is the default and is correct here — no GPU/canvas backbuffer, so it can't ghost. Controlled by the `terminal_renderer` preference (`"dom"` | `"canvas"`, Preferences → Terminal → Rendering). **Both** `@xterm/addon-webgl` and `@xterm/addon-canvas` ghost under our workload: Rust streams a full-viewport repaint (`\x1b[H\x1b[2J` + content) ~60fps, and their alpha-blended / partial-clear backbuffers don't fully overwrite the previous frame, so diff backgrounds and rapid input redraws smear across rows until enough repaints accumulate (the red-stripe artifact and staircased-input artifact). WebGL was dropped first; Canvas was the next attempt and ghosts too — so DOM became the default. Canvas stays available as an opt-in for side-by-side comparison: loaded only on the visible tab, disposed when hidden or when the pref is `"dom"` (disposal reverts to the DOM renderer + a `terminal.refresh()`). maiTerm renders only one bounded viewport (`scrollback:0`), so the canvas/webgl throughput advantage never applied anyway.
- Call `fitAddon.fit()` after container resize or font changes
- Options can be updated at runtime via `terminal.options.propertyName`

## OSC 8 File Hyperlinks (`l` Command)

The `l` shell function wraps `ls -la` and emits OSC 8 hyperlinks (`file://hostname/path`) for each file, making filenames clickable in the terminal.

**Injection**: Always injected via `PROMPT_COMMAND` (bash) or ZDOTDIR shim (zsh) in `pty/manager.rs`, regardless of shell integration preference. Also available in remote shells via `shellIntegration.ts`.

**Link handling**: `TerminalPane.svelte` registers a `linkHandler` for `file://` URIs. On activate, calls `openFile()` from `openFile.ts`. Context menu adds "Copy Full Path" for hovered file links.

**Underline behavior**: xterm.js hardcodes `UnderlineStyle.DASHED` for any cell with a `urlId`. We override with `.xterm-underline-5 { text-decoration: none; }`.

**Scrollback cleanup**: Orphaned SGR 4 underlines from old OSC 8 links are stripped in Rust's `strip_orphaned_underlines()` during scrollback restore.

**File path detection**: `filePathDetector.ts` implements xterm's `ILinkProvider`. Only active when Cmd/Ctrl is held.

## OSC State

`terminals.svelte.ts` manages per-terminal OSC state (title, cwd, cwdHost). OSC events are now emitted from Rust:

- **OSC 0/2** (title): Emitted via `AitermEventProxy` → `term-title-{ptyId}`
- **OSC 7** (cwd): Parsed by `OscInterceptor` → `term-osc7-{ptyId}`
- **OSC 133/633** (shell integration): Parsed by `OscInterceptor` → `term-osc133-{ptyId}`
- **OSC 9** (notification): Parsed by `OscInterceptor` → `term-notification-{ptyId}`
- **OSC 52** (clipboard): Handled by `AitermEventProxy` → `term-clipboard-{ptyId}`
- **Listener API**: `onOscChange(fn)` for reactive subscriptions (used by TerminalTabs)

## Shell Integration

OSC 133 (FinalTerm protocol) detects command start/finish for tab indicators. Controlled by `shell_integration` preference.

**Protocol**: `A` = prompt start, `B` = command start, `D;exitcode` = command finished

**Local hooks** (Rust `pty/manager.rs`): Injected via env vars / ZDOTDIR shim before the shell starts.

**Is the command line empty? (`probe_shell_line`, docs/follow-ups.md §6.2).** Follow-ups' resume-then-deliver types an agent's resume command into the SHELL, and only on a provably empty line — a non-empty one means the resume is glued onto a human's command and run. Seven review rounds shaped this; don't loosen any part without an adversarial test on a real shell.
- **zsh is asked.** `ZSH_LINE_PROBE` (in the ZDOTDIR shim) wraps whatever `bracketed-paste` widget is bound; an EMPTY bracketed paste (`ESC[200~ESC[201~`) makes it print `OSC 1337;MaitermLine=<pid>;<len>` (`$PREBUFFER` + `$BUFFER`, +1 in vicmd). The shell announces `MaitermLineProbe=<pid>` at startup.
- **bash is read off the grid** (`terminal/prompt_line.rs`) — macOS `/bin/bash` 3.2 has no `READLINE_LINE`. PROMPT_COMMAND appends an invisible `\[OSC 1337;MaitermPromptEnd\]` to PS1, announces `MaitermPromptMarks=<pid>`, and reports `MaitermPromptUnsafe` before a prompt with echo off or in vi mode. The PTY reader no longer calls `processor.advance` once per read: `prompt_line::advance` splits each read at those marks and at 133 B/C (complete OSC sequences only — alacritty sees identical bytes). The line is empty only while nothing has been DRAWN after the mark and nothing WRITTEN to the PTY (`PtyStats.bytes_written`) since it. The resume goes behind Ctrl-G Ctrl-U, which neutralises a typed-ahead prefix key (Esc, Ctrl-X, quoted-insert) the grid can't see.
- Rust probes only the PTY's own child shell, only if it announced, and only while a fresh foreground read says it holds the tty. Anything else — fish, a nested shell, a shell spawned before this existed — answers `None` ("can't tell"), never empty.

**Remote hooks** (`src/lib/utils/shellIntegration.ts`): Two context menu modes:
- **Setup Shell Integration** — sends a one-liner to the current session (temporary). Uses `buildShellIntegrationSnippet()`.
- **Install Shell Integration** — writes to `~/.bashrc` or `~/.zshrc` via heredoc (permanent). Uses `buildInstallSnippet()`.

**Tab indicators** (`activity.svelte.ts` + `claudeState.svelte.ts`): Priority: alert (❗) > question > Claude state (pulsing accent = active, green dot = idle, lock = permission) > shell state (completed/prompt/activity dot). Shell state only shown on inactive tabs. Claude state indicators rendered in `TerminalTabs.svelte`.

**OSC 133 A + SSH MCP bridge**: The prompt-start handler (`cmd === 'A'`) checks `getPtyInfo()` before tearing down the SSH MCP bridge. Remote shells emit OSC 133 A on every prompt, which would falsely disable the bridge. The guard ensures the bridge is only torn down when the local shell is at a prompt (no foreground SSH command).

## Split Cloning (Pane Duplication)

`splitPaneWithContext()` in `workspaces.svelte.ts` handles pane duplication:

1. Serializes scrollback via `serializeTerminal()` (Rust command)
2. Gets PTY info via `getPtyInfo()` — returns local cwd (`proc_pidinfo` on macOS, `/proc` on Linux, sysinfo on Windows) and foreground SSH command
3. Creates new pane with scrollback pre-populated
4. Copies shell history (`copyTabHistory`)
5. Stores split context for the new TerminalPane to consume on mount

### SSH Session Cloning

When source has active SSH, `buildSshCommand()` constructs:
```
ssh -t user@host 'export MAITERM_TAB_ID=<tab>; cd ~/path && exec $SHELL -l'
```

**Why the export is baked in.** It is how a maiTerm-initiated remote session gets a PER-TAB
identity on a host where several tabs share one account — the case the SSH bridge is most used
for. The alternatives cannot serve it: `~/.aiterm` is per-ACCOUNT and is deliberately deleted on
shared hosts (it would hand an agent a sibling's tab id), and typing the export into the live
PTY lands in the agent's chat whenever the remote shell is already running one. Baking it into a
command we are already sending cannot be mistyped into anything.

`MAITERM_PORT` and `MAITERM_AUTH` ride along too — *which* maiTerm this tab's agent should talk
to, and with what. They used not to: the tunnel port was chosen by the remote sshd, so it did not
exist when this command was built, which is why it had to be written into the remote's per-ACCOUNT
config instead. That config is shared by every maiTerm bridging to the account, so whoever wrote
last owned it and the others' tabs went dead. maiTerm now picks its own remote port
(`ssh_tunnel.rs`), which makes the port a property of the *install* — knowable here, and per-tab
in the environment where nothing can overwrite it. The baked port is a PREDICTION (this install's
usual port on that host); it is wrong only if a collision has moved us since, and the bridge's own
env injection corrects the shell when that happens.

**`cleanSshCommand()` must strip the export form FIRST.** It recovers the bare `user@host` for
storage; if it does not recognise the export, the plain pattern matches from ` cd …` onward and
leaves a dangling `'export MAITERM_TAB_ID=…;`, which is stored and baked into the next build —
accumulating on every clone/restore. `sshCommand.test.ts` covers the round-trip and its
idempotence.

**ssh by another name keeps its program.** maiTerm types `ssh …`, but an alias or wrapper can run
it as `/opt/homebrew/bin/ssh` or `autossh`, which is what `ps` reports. `cleanSshCommand` cleans
those too and keeps the program in front of the stored form (`autossh -M 0 ews@nova`), and
`buildSshCommand` reuses it; plain `ssh` is still stored bare. Anything that reads a HOST out of a
stored command, or hands it to maiTerm's own `ssh` (the MCP bridge tunnel, remote files, a share
file), goes through `sshArgsOf`, which drops the program and autossh's `-M`/`-f` — ssh reads `-M`
as master mode, so `-M 0` would make `0` the host.

**An ssh command is shell words, never whitespace-split.** Rust reads the foreground ssh's argv
(`KERN_PROCARGS2` / `/proc/<pid>/cmdline`, `util/proc_argv.rs`) and joins it with
`util/ssh_words.rs`, which quotes only a word that needs it; `ps` is the fallback, flagged
`foreground_lossy`. So `ssh -i "/Users/me/My Keys/id" ews@nova` arrives as
`-i '/Users/me/My Keys/id' ews@nova`. Read one through `splitWords` (`utils/shellWords.ts`) in
TS and `ssh_words::split` in Rust, and build keys with `joinWords`/`ssh_words::join`: the two
sides must spell a key alike. Compare two hosts with `sameSshHost` / `watch::same_host`, never
`==` against a stored string: a `due.host` or Files root persisted before quoting may be spelled
the old way (`-o SendEnv=LC_*`, now `-o 'SendEnv=LC_*'`), and approvals accept that spelling
too (`watch::follow_up_approved`). `cleanSshCommand` finds maiTerm's remote command by word
value, so it is stripped however ssh received it (one word, re-split by a wrapper's `$@`, or
cmd.exe's literal quotes), and never keeps a word naming `MAITERM_` in the remote command —
found as `watch::parse_ssh` finds it (`remoteCommandIndex`), so the user's own options before
or after the host (`ews@nova -o SendEnv=MAITERM_*`) are kept. Every word with a backslash is
quoted, a Windows path too: bare, Git Bash and WSL eat it. Split on whitespace, that command connected every maiTerm-made ssh to the host `Keys/id`.

### Remote CWD Detection

Priority: OSC 7 (if not stale) → prompt pattern heuristic.

**Stale OSC 7 detection**: Compare OSC 7 cwd with OS-reported local cwd. If equal, OSC 7 is stale.

**Prompt patterns**: User-configurable in Preferences → Terminal. See `src/lib/utils/promptPattern.ts`.

### Shell Escaping

`shellEscapePath()` handles quoting for remote shells:
- `~` left unquoted for expansion, rest single-quoted: `~/path` → `~/'path'`
- Single quotes in paths escaped as `'\''`

## New Tab Context Inheritance

When creating a new tab (Cmd+T / + button), the workspace's dominant CWD or SSH setup is inherited:

1. Queries live PTY info for all terminal tabs in the active pane
2. Counts occurrences — the most common setup wins
3. SSH setups inherit both the SSH command and remote CWD; local setups inherit just the CWD

## Terminal-Specific Pitfalls

- **TUI redraws cause false triggers and activity**: Detect redraws via `\e[A`, `\e[H`, `\e[J` in raw PTY data. In triggers: replace buffer instead of appending. In activity: skip `markActive()`.
- **OSC 133 replayed from scrollback**: Gate the OSC 133 handler on `trackActivity` flag (delayed 2s after mount) to ignore stale sequences.
- **A terminal takes focus only when it is one the human is looking at.** `TerminalPane` focuses at the end of mount and on every false→true `visible`; both are gated on `visible && !isServiceTab()`. A background mount (session restore, the `activate-tab` event) must not pull the cursor out of the tab being typed in, and a stack service's terminal (docs/stack.md §7) must never take it at all — it becomes visible only inside the console drawer, and a drawer holding focus has no keyboard dismiss, because Escape then belongs to the shell. Anything else that wants focus goes through `terminalsStore.focusTerminal`, explicitly.
- **No terminal does not always mean suspended.** Tabs come back one at a time, in the background, through `stores/restoreQueue.svelte.ts` (launch restore, workspace resume, Move project's wake), which can take a minute and a half with hundreds of tabs while the human works. Code that reads "no `terminalsStore.get(tabId)`" as suspended (resume gates, strip grouping, dimming) must also ask `restoreQueue.isQueued(tabId)`, and anything that suspends or moves tabs must `drop` the queued ones. Stop drops only `launch` tabs: a `wake` is owed back. **Known gaps, accepted as too rare to fix (2026-12-21)**, all only while a restore is running: (1) moving a tab or workspace waits for the one tab starting at that moment, but another of the moved tabs can start mid-move, and may then be killed or come up in both windows; (2) quitting before Move project's tabs have come back leaves them suspended at the next launch; (3) switching tabs in the instant after "Suspend Other Tabs" can suspend the one you switched to; (4) the Overlord board omits a resumed workspace's tabs until each shell is up. If one turns up in practice, pause the whole queue around the operation rather than adding more per-tab waits.
- **A tab with `service_id` is not in the strip and is never `pane.active_tab_id`** (docs/stack.md §7). `SplitPane` renders no slot for one — the portal matches the first `data-terminal-slot` in the DOM, so a pane slot would beat the drawer's and leave it empty — and every count or "pick a tab" here has to mean visible tabs.
- **The raw OSC 133 feed bypasses that gate on purpose** (`activityStore.noteShellPrompt` / `noteCommandBegin` / `noteCommandExit`, called BEFORE the `trackActivity` return, with the PTY id). The stack store (docs/stack.md §4) needs the fresh shell's first prompt, the B/C for the line it typed, and a D that lands inside the 2s window — everything the gate and `MIN_COMPLETION_MS` exist to hide from the indicators. It sequences them against its own write and ignores the rest; never route the raw feed into anything that treats a D as "worth telling the human about".
- **Renderer ghosting (why DOM is default)**: GPU-backed renderers leave stale cells under our full-frame streaming. `@xterm/addon-webgl`'s alpha-blended backbuffer ghosts glyphs on redrawn styled/animated cells; `@xterm/addon-canvas` ghosts too — it leaves diff-line red backgrounds smeared across unrelated rows and staircases in-progress input while typing during heavy output (clears only after sustained repaints). The grid in Rust is correct in all these cases (`render.rs` emits `\x1b[H\x1b[2J` + full content every frame) — the artifact is renderer-only. Default to the DOM renderer (`terminal_renderer` pref); only load the Canvas addon when explicitly selected, and only on the visible tab.
- **Hover state cleared before context menu interaction**: Use a plain (non-reactive) variable for the snapshot, set it at open time.
- **Single quotes prevent ~ expansion**: `cd '~/path'` fails on remote. Use `cd ~/'path'` instead.
- **Shell escaping layers**: JS → local shell → SSH → remote shell. `$SHELL` must not be escaped.
- **PROMPT_COMMAND guard flag must be last**: `__aiterm_at_prompt=1` MUST be the final item in PROMPT_COMMAND.
- **SSH ControlMaster on restore**: `buildSshCommand()` injects `-o ControlMaster=no`, and `cleanSshCommand()` strips it to prevent flag accumulation.
