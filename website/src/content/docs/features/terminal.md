---
title: Terminal
description: Full-featured terminal emulator with xterm.js, scrollback persistence, and shell integration.
---

maiTerm's terminal does its heavy lifting in Rust: alacritty_terminal handles VTE parsing, the screen buffer, and the scrollback, while xterm.js is a thin renderer for just the visible viewport. Scrollback is persisted to SQLite for crash-safe storage — the state file stays tiny (~32KB) regardless of how much scrollback you have.

## Core Features

- **alacritty_terminal + xterm.js** — Rust-native VTE parsing, buffering, and scrollback in the backend; xterm.js renders just the visible viewport
- **Split panes** — horizontal and vertical splits, drag to resize, fully recursive binary tree layout
- **Multiple tabs** — per-pane tabs with activity indicators and completion detection; tabs scrolled out of view collapse into a searchable overflow menu that also shows how long each suspended tab has been parked
- **Pinned tabs** — pin the tabs you always want at hand; they cluster at the front of the tab strip and stay put, exempt from the active/suspended regrouping that reorders the rest. A pinned tab always shows its pin alongside whatever activity or file-type indicator it's displaying, and reloading one (`Cmd+Shift+R`) keeps it pinned and in its place. A tab opened from a pinned tab lands just after the pinned tabs rather than at the far end of the strip
- **Reload a tab** (`Cmd+Shift+R`) — restart a tab's terminal in place. A reloaded tab comes back **as itself**: everything it was carrying moves across — notes, tasks, triggers and their variables, composer draft, auto-resume settings (including one you deliberately turned *off*), monitored chat channels and any thread it was working — apart from what is genuinely new about it, its terminal and the buffer just captured from it. Duplicating a tab is deliberately different: a copy does *not* inherit the channels the original monitors or the threads it's working, or two agents would answer every message
- **Composer dock** — a multi-line input docked below the terminal for writing long prompts comfortably (`Cmd+Shift+C`) — see [Composer Dock](#composer-dock)
- **Scrollback persistence** — saves and restores terminal state across restarts, on by default
- **Scrollback limit** — 3,000 lines per terminal by default, under **Preferences → Scrollback → Scrollback Limit** (1,000 to 10,000, or unlimited). The backend stores every row at full width, so a full 10,000-line terminal held about 40 MB and a full 3,000-line one about 13 MB — which adds up across a window of agents. Upgrading moves a setting still at the old 10,000-line default to 3,000, once; any other value is kept, and 10,000 is still there to pick again
- **Full-session restore** — on launch, every tab that was live at last shutdown is respawned and auto-resumed, across all workspaces. Tabs come back one at a time, in the background, so you can start working at once: the workspace on screen comes first, and a line at the foot of the sidebar counts them in (**Restoring tabs 12 / 40**). A tab still waiting its turn shows a clock; open it and it starts straight away. **Stop** leaves the rest until you open them. A window reload reattaches to still-running terminals instead of respawning them. Agents that were working can be [told to carry on](/features/follow-ups/#working-agents-carry-on-after-a-restart)
- **SSH session cloning** — split an SSH session to get a second shell at the same remote CWD
- **SSH drop recovery** — when a connection drops unexpectedly, the tab keeps its title and reconnects by itself once the host answers again, at an empty prompt only (see [below](#reconnect-a-dropped-ssh-session))
- **Multi-window** — open additional windows, duplicate windows with full tab context
- **Default shell on Windows** — **Preferences → Default Shell** picks the shell for new tabs. **Automatic** uses Git Bash when Git for Windows is installed, started as a login shell, and PowerShell when it isn't; see [Claude Code on Windows](/guides/getting-started/#claude-code-on-windows)
- **Per-tab command history** — each tab maintains its own shell history, cloned tabs inherit it
- **File drop** — drag files onto a terminal to paste paths, quoted the way the shell needs (PowerShell and cmd included) and never sent; over SSH, files are SCP'd to the remote CWD automatically, with live upload progress you can cancel
- **Copy in full-screen apps** — while a full-screen app is up (vim, less, Claude Code's fullscreen mode), **Copy** and `Cmd+C` (`Ctrl+C` on Windows and Linux) copy the text you highlighted in it; with nothing highlighted, the key still sends ^C
- **Image paste** — paste clipboard images (Cmd+V) into agent sessions (Claude Code, Codex) as temp file paths

## Composer Dock

A terminal gives you one line to type on — which is miserable for composing a long, careful prompt for a coding agent. The composer dock fixes that: a free-form, auto-growing text area docked below the terminal where Enter inserts newlines and `Cmd+Enter` sends. Press `Esc` to hop back to the terminal, `Cmd+Shift+C` to toggle the dock. The dock takes one line's height under the terminal; as your prompt grows past that, the extra lines and any attachments float up over the terminal instead of shrinking it, so the agent's screen isn't resized and repainted while you write.

Sending is smarter than a paste. The composer checks what the foreground app actually supports: when it speaks bracketed paste (Claude Code, Codex, zsh, modern readline), your multi-line text arrives as a single submission with the line breaks intact; for older shells it falls back to sending line by line. Either way, what you wrote is what gets run.

It handles attachments too. Paste a screenshot or drop files onto the dock and they become **chips** above the input instead of raw paths cluttering your text. On send, the file paths are appended for you — and if the tab is an SSH session, the files are uploaded to the remote host first and referenced by their remote paths, same as dropping files on the terminal itself.

Drafts are per tab and persistent: switch tabs, restart maiTerm, and your half-written prompt is still there. When closed, the dock collapses to a small corner handle; whether new tabs start with it open is a preference under **Tabs**.

With [Overlord](/features/overlord/) switched on, an agent tab's dock also carries a **bolt** — beside the collapsed handle, and in the actions row when open — that fires any Overlord rule at the tab you're looking at, without a trip to the deck. A tab that has never hosted an agent doesn't get one.

## Rendering

Because the screen buffer and scrollback live in the Rust backend, the frontend never holds more than a single screen of content — xterm.js runs with zero scrollback and simply paints the viewport the backend hands it. With nothing to scroll through on the frontend, GPU acceleration buys nothing, so maiTerm defaults to xterm.js's lightweight DOM renderer. That also sidesteps the glyph-ghosting artifacts the GPU renderers showed under maiTerm's streamed frames. A Canvas renderer is still available under **Terminal → Rendering** if you want to compare.

A frame carries only the rows that actually changed, and a tab you can't see isn't drawn at all — so a window of agents streaming in the background costs a fraction of what it used to, and the tab you *are* watching stays responsive while they do it. Scrollback is saved off the main thread, so a window with dozens of agent tabs no longer stutters while it writes.

## Shell Integration

maiTerm supports the FinalTerm protocol (OSC 133) for command start/finish detection:

- **Tab indicators** — completed (checkmark/cross), at-prompt (›), and activity dot
- **OSC 7** — directory tracking, including remote CWD awareness through SSH
- **OSC 8 file hyperlinks** — the `l` command wraps `ls` to emit clickable file links
- **Remote install** — one-liner session setup or permanent `~/.bashrc`/`~/.zshrc` installation

## Program Status (OSC 7501)

Any program can tell maiTerm what it's doing — a build, a deploy script, a CLI tool of your own — with the OSC 7501 program status sequence, and maiTerm shows it the way it shows an agent's state:

- **On the tab**: working (with a percentage, if the program sends one), finished, failed, or waiting on you — for an approval, a question or a sign-in. Hover the indicator for the program's name and message.
- **In the sidebar**: the workspace's dots roll it up with the agents in it, so a script waiting on you there looks like an agent waiting on you.
- **In the Loom**: a program waiting on you is listed in [Decisions](/features/loom/#decisions), with **Open the tab** and **Dismiss**.
- **As a notification**: when a program starts waiting on you, finishes or fails in a tab you can't see (or while maiTerm isn't the focused app). A [muted](/features/workspaces/#muting-a-tab-or-workspace) tab stays quiet.

A program reports with `ESC ] 7501 ; state=<state> [: key=value …] ST`:

| Key | Value |
|-----|-------|
| `state` | `idle`, `working`, `blocked`, `done`, `error` (`failed` is accepted too), or `clear` to remove a status |
| `kind` | With `blocked`: `permission`, `question` or `auth` |
| `progress` | `0`–`100`, with `working` or `blocked` |
| `app` | The program's name, as shown |
| `title`, `msg` | Base64-encoded text, shown on the tab's tooltip, in the Loom and in notifications |
| `id` | Optional, for several jobs in one terminal (`build/test`); the most urgent one shows. `clear` with an `id` removes that job and the ones under it |

`ESC ] 7501 ; ? ST` asks whether the terminal supports it; maiTerm answers with the states and kinds it understands. A status ends when the program clears it, when you type the next command at the prompt (with shell integration on), when the terminal closes, or — for working or waiting — when the command is interrupted.

In an agent tab, the agent's own status still wins: Claude Code, Codex and Antigravity are shown from their hooks, as before.

## Tab Names

Tabs auto-update from terminal titles (OSC 0/2), but you can override with your own name — or combine both. Rename a tab "billing API debug" and it stays that way even as the terminal title changes underneath.

## Deep Clone Everything

Duplicate a tab and get *everything*: scrollback history, CWD, SSH session, the agent's resume command, tab name, notes, trigger variables. Or shallow clone for just the name and CWD. New tabs inherit the previous tab's host and working directory — open a tab from an SSH session and the new one lands on the same remote host, in the same directory.

## Archive and Restore

Done with a session but not ready to lose it? Archive the tab. It disappears from your tab bar but preserves everything — scrollback, notes, trigger state. Restore it later and resume right where you left off. What doesn't come back is an [agent bridge](/features/agent-bridge/): archiving closes it, and the other agent is told.

Agent tabs can be archived, restored, renamed, or closed from your phone too — see [maiLink](/features/mailink/#managing-tabs-and-workspaces-from-the-phone).

## Suspend a Tab

Park a single session without closing it. Suspending a tab kills its PTY to free memory and CPU, but keeps the tab — and its scrollback — visible in the tab bar. A suspended tab still shows its last session's output behind a frosted-glass resume overlay, so you can see exactly what it was doing before you wake it. Click to resume and the shell spins back up. Handy for an idle SSH session or a finished build you want to keep around without it holding resources.

## Workspace Suspend & Resume

Suspend inactive workspaces to free resources — PTYs are killed and memory is released, but scrollback, CWD, SSH info, and all state are preserved. Click a suspended workspace to resume it instantly. Suspend individually, suspend all others, or configure auto-suspend after a timeout (15/30/60 min of inactivity).

## State Backup & Import

Export your entire maiTerm state — workspaces, tabs, scrollback, notes, preferences, triggers — to a backup file. Import it on a new machine or restore after a reset.

- **Manual export/import** from Preferences or the File menu
- **Scheduled backups** — hourly, daily, weekly, or monthly with a directory of your choice
- **Gzip compression** for scheduled backups
- **Auto-trim** old backups by configurable age
- **Selective import** — preview what's in a backup, pick which workspaces to import, choose overwrite or merge mode
- **Exclude scrollback** option to keep exports lightweight

A backup is *your* machine: importing its preferences brings your accounts and chat credentials with it, and every workspace lands in the first window. To hand one workspace to someone else — or set it up on a fresh machine with its repositories cloned for you — use [Workspace Share](/features/workspace-share/) instead.

## Reconnect a Dropped SSH Session

When an SSH session drops because of a network blip — not a clean `exit` — maiTerm notices the difference. Instead of resetting the tab to a bare local shell, it preserves the remote title, shows a **disconnected** badge in the tab bar, and tells you once per host, however many tabs went with it. A clean logout you did on purpose is left alone.

Then it **reconnects the tab by itself**. It doesn't retry on a timer: it checks the host in the background, backing off from a few seconds to a minute, and types nothing into any tab until the host answers — so an outage leaves your tabs at their prompts rather than with a hanging `ssh` in each, and it keeps waiting for as long as it takes. Once the host is back, maiTerm replays the same connection into each tab, a few at a time, and drops you back into the directory you were in. An agent tab whose auto-resume is on that host gets its resume command too, but only once maiTerm's [SSH bridge](/features/agents/#ssh-mcp-bridge) has proved the connection reached the host, never into the local shell behind a connection that's still failing.

The host can take minutes to notice that a connection died, and the tab's old agent keeps running there meanwhile. So before maiTerm types a resume command into an SSH tab, it ends what's left of that tab's old agent, rather than start a second one on the same conversation. It asks you nothing: if the host gives no clear answer, maiTerm checks again in the background for a few minutes, then resumes the tab anyway, unless you've typed in it since. An agent in `tmux`, `screen` or `zellij` is never ended, and the tab is resumed beside it. The check works on Linux hosts that let maiTerm in without a password prompt, and not for a tab you reloaded after the drop: otherwise the tab is resumed without it, and the old agent runs until the host notices. If you restored one computer from another's backup, the two have the same tabs, so don't run the same SSH agent tab on both: resuming it on one ends the agent the other is running.

It never types over you. Right before typing, maiTerm checks again that the shell is at its prompt and that the command line is empty; anything on it and the tab waits, and anything you've run in the tab since the drop — your own `ssh` included — means it's yours again and maiTerm leaves it alone. This covers every SSH tab in the window, including ones in workspaces you haven't opened since launching maiTerm, and holds across **Window › Reload Current Window**, which keeps the window's shells.

The badge stays clickable, and some tabs are left to it: a shell that can't report whether its command line is empty, a host that only lets you in with a password or passphrase prompt (the background check can't answer one), and a host that keeps dropping a reconnect straight away. Click it to reconnect.

## Auto-Resume

Pin auto-resume settings so they survive across restarts. Configure SSH reconnection, remote CWD, and the resume command — maiTerm handles the rest. Edit settings anytime via context menu or replay with `Cmd+Opt+R`.
